//! What a device does when an arming ends (SRV-122), through the async server's event loop.

use crate::device::{Device, HOST_A, HOST_B, Host, SEND_MS, VIEWER};
use crate::machine::Machine as _;
use crate::requests::*;
use wire_weaver::Priority;
use wire_weaver::lifecycle::Place;
use wire_weaver::shrink_wrap::UNib32;
use ww_arming::{ArmState, End, EndRecord, Ended, Granted, Steps};
use ww_client_server::builder::PlainKind;
use ww_client_server::hold::WithoutHost;
use ww_client_server::{Request, err_seq};
use ww_device::arming::LATE_MESSAGES_MAX;
use ww_si::Millis;

impl Device {
    #[track_caller]
    fn arm(&mut self, host: Host, level: &[u32], id: u64, who: &str) -> u32 {
        self.ask(host, |seq| arm_for(seq, level, id, who, None))
            .granted()
    }

    #[track_caller]
    fn arm_for(&mut self, host: Host, level: &[u32], id: u64, ms: u32) -> u32 {
        self.ask(host, |seq| arm_for(seq, level, id, "bench", Some(ms)))
            .granted()
    }

    #[track_caller]
    fn ping(&mut self, host: Host, level: &[u32], id: u64) -> Answer {
        self.ask(host, |seq| ping(seq, level, id))
    }

    #[track_caller]
    fn disarm(&mut self, host: Host, level: &[u32], id: u64, how: End) -> Answer {
        self.ask(host, |seq| disarm(seq, level, id, how))
    }

    #[track_caller]
    fn state(&mut self, level: &[u32]) -> ArmState {
        let path = [level, &[3]].concat();
        self.ask(HOST_B, |seq| read(seq, &path)).state()
    }

    /// The host of A no longer reads. An answer to it is on its way.
    fn lose_link_a(&mut self) {
        self.wires[HOST_A.0].borrow_mut().stuck = true;
        self.queue(HOST_A, |seq| {
            plain(seq, LASER_POWER, PlainKind::Read, Priority::URGENT)
        });
    }

    fn sorted(&mut self) -> Vec<String> {
        let mut ran = self.ran();
        ran.sort();
        ran
    }
}

#[test]
fn a_killed_program_leaves_its_level_safe() {
    let mut device = Device::connected();
    assert_eq!(device.arm(HOST_A, AXIS_0, A, "bench"), 1000);
    device.ask(HOST_A, |seq| call(seq, AXIS_0_JOG)).ran();
    assert_eq!(device.ran(), ["axis[0].jog"]);
    device.advance(999);
    assert!(device.ran().is_empty());
    device.advance(1);
    assert_eq!(
        device.ran(),
        ["axis[0].speed 0"],
        "the viewer is still there"
    );
    device.advance(5000);
    assert!(device.ran().is_empty(), "once");

    // back too late: nothing goes on by itself
    let end = device.ping(HOST_A, AXIS_0, A).ended(Ended::TimeOver);
    assert!(end.done);
    assert_eq!(end.failed.get().0, 0);
    device
        .ask(HOST_A, |seq| call(seq, AXIS_0_JOG))
        .refused(err_seq::HOLD_REQUIRED);
    assert!(device.ran().is_empty());
    device.arm(HOST_A, AXIS_0, A, "bench");
    device.ask(HOST_A, |seq| call(seq, AXIS_0_JOG)).ran();
}

#[test]
fn a_ping_in_the_queue_at_the_deadline_counts() {
    let mut device = Device::connected();
    device.arm(HOST_A, AXIS_0, A, "bench");
    // the server was away for longer than the time, a request and the ping behind it arrived meanwhile
    device.queue(HOST_A, |seq| call(seq, AXIS_0_JOG));
    device.queue(HOST_A, |seq| ping(seq, AXIS_0, A));
    device.advance(1500);
    assert_eq!(device.ran(), ["axis[0].jog"]);
    device.advance(999);
    assert!(device.ran().is_empty());
    device.advance(1);
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
}

#[test]
fn a_busy_host_does_not_put_off_the_end() {
    let mut device = Device::connected();
    device.arm(HOST_A, LASER, A, "bench");
    for _ in 0..u32::from(LATE_MESSAGES_MAX) + 10 {
        device.queue(VIEWER, |seq| read(seq, AXIS_0_SPEED));
    }
    let late = device.queue(HOST_A, |seq| ping(seq, LASER, A));
    device.advance(1000);
    assert_eq!(device.ran(), ["laser.power 0"]);
    device.answer(HOST_A, late).ended(Ended::TimeOver);
}

#[test]
fn a_host_that_sends_slowly_does_not_put_off_the_end() {
    let mut device = Device::connected();
    device.arm(HOST_A, LASER, A, "bench");
    device.clock.advance(1000);
    // one more message waits at each look of the server at its queue
    let mut took = 0;
    while device.ran().is_empty() {
        device.queue(VIEWER, |seq| read(seq, AXIS_0_SPEED));
        device.queue(VIEWER, |seq| read(seq, AXIS_0_SPEED));
        device.step(HOST_A.0);
        device.clock.advance(10);
        took += 10;
        assert!(took <= 200, "{took} ms");
    }
}

#[test]
fn what_waits_is_dropped_before_the_safe_values() {
    let mut device = Device::connected();
    device.arm(HOST_A, AXIS_0, A, "bench");
    device.arm(HOST_B, AXIS_1, B, "other");
    let at = device.clock.ms() + 1500;
    // on this server, on the other one, and for another level there
    let own = device.queue(HOST_A, |seq| call_at(seq, at, AXIS_0_JOG));
    let other = device.queue(HOST_B, |seq| call_at(seq, at, AXIS_0_JOG));
    let kept = device.queue(HOST_B, |seq| call_at(seq, at, AXIS_1_JOG));
    device.ask(HOST_A, |seq| write(seq, AXIS_0_SPEED, 80)).ran();
    device.advance(900);
    assert!(device.ran().is_empty(), "staged and timed");
    device.ping(HOST_B, AXIS_1, B).done().unwrap();
    device.advance(100);
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
    // the commit finds nothing staged, also for a program that arms the axis again
    device.arm(HOST_A, AXIS_0, A, "bench");
    let commit = |seq| plain(seq, AXIS_0_COMMIT, PlainKind::Commit, Priority::NORMAL);
    device.ask(HOST_A, commit).ran();
    device.advance(500);
    assert_eq!(device.ran(), ["axis[1].jog"], "only what was not under it");
    for (host, seq) in [(HOST_A, own), (HOST_B, other)] {
        device.answer(host, seq).refused(err_seq::HOLD_IN_USE);
    }
    device.answer(HOST_B, kept).ran();
}

/// SRV-129: the level is the device's own, so no slot compares the API that the ping names. It is refused as any other
/// request that names one outside a slot, and it is no sign of life.
#[test]
fn a_ping_that_names_a_mounted_api_is_refused() {
    let mut device = Device::connected();
    device.arm(HOST_A, AXIS_0, A, "bench");
    device.advance(900);
    let seq = device.queue(HOST_A, |seq| in_slot(&ping(seq, AXIS_0, A)));
    device.run();
    device
        .answer(HOST_A, seq)
        .refused(err_seq::REQUEST_KIND_UNKNOWN);
    device.advance(900);
    assert_eq!(device.ran(), ["axis[0].speed 0"], "the ping did not count");
}

/// SRV-129: a read into a slot changes nothing, so it waits for its time over an end. A call there is dropped.
#[test]
fn a_waiting_read_that_names_a_mounted_api_is_kept() {
    let mut device = Device::connected();
    device.arm(HOST_A, AXIS_0, A, "bench");
    let at = device.clock.ms() + 1500;
    let read = device.queue(HOST_A, |seq| {
        at_time(at, &in_slot(&read(seq, AXIS_0_SPEED)))
    });
    let call = device.queue(HOST_A, |seq| at_time(at, &in_slot(&call(seq, AXIS_0_JOG))));
    device.advance(1000);
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
    device.answer(HOST_A, call).refused(err_seq::HOLD_IN_USE);
    device.advance(500);
    // it ran: the dispatcher of an API without a slot there takes no tag
    device
        .answer(HOST_A, read)
        .refused(err_seq::REQUEST_KIND_UNKNOWN);
}

#[test]
fn a_write_by_priority_that_waits_past_the_end_is_dropped() {
    let mut device = Device::connected();
    device.arm(HOST_A, AXIS_0, A, "bench");
    device.queue(HOST_A, |seq| disarm(seq, AXIS_0, A, End::Lost));
    let late = device.queue(HOST_A, |seq| call(seq, AXIS_0_JOG));
    device.run();
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
    device.answer(HOST_A, late).refused(err_seq::HOLD_REQUIRED);
}

#[test]
fn an_end_waits_for_what_its_program_sent_before() {
    let mut device = Device::connected();
    device.arm(HOST_A, AXIS_0, A, "bench");
    device.queue(HOST_A, |seq| {
        plain(seq, AXIS_0_JOG, PlainKind::Call(&[]), Priority::LOWEST)
    });
    device.queue(HOST_A, |seq| disarm(seq, AXIS_0, A, End::Closed));
    device.run();
    assert_eq!(device.ran(), ["axis[0].jog", "axis[0].speed 0"]);
}

#[test]
fn a_host_that_no_longer_reads_costs_the_time_of_a_send() {
    let mut device = Device::connected();
    device.arm(HOST_A, LASER, A, "bench");
    let start = device.clock.ms();
    // an answer waits for the host from just before the end on
    device.lose_link_a();
    device.advance(999);
    device.advance(1);
    assert_eq!(device.ran(), ["laser.power 0"]);
    let took = device.clock.ms() - start;
    assert!(took <= 1000 + SEND_MS, "{took} ms");
}

#[test]
fn a_level_is_safe_without_a_medium() {
    let mut device = Device::connected();
    device.arm(HOST_A, LASER, A, "bench");
    device.lose_link_a();
    // the write fails long before the end
    device.advance(100);
    device.advance(1000 - 100 - SEND_MS - 1);
    assert!(device.ran().is_empty());
    device.advance(1);
    assert_eq!(device.ran(), ["laser.power 0"]);
}

#[test]
fn two_programs_have_levels_of_their_own() {
    let mut device = Device::connected();
    device.arm(HOST_A, AXIS_0, A, "bench");
    device.arm(HOST_B, AXIS_1, B, "other");
    for _ in 0..3 {
        device.advance(400);
        device.ping(HOST_B, AXIS_1, B).done().unwrap();
    }
    assert_eq!(
        device.ran(),
        ["axis[0].speed 0"],
        "the pings of B hide no end"
    );
    device.ask(HOST_B, |seq| call(seq, AXIS_1_JOG)).ran();
    device
        .disarm(HOST_B, AXIS_1, B, End::Closed)
        .done()
        .unwrap();
    device.ping(HOST_B, AXIS_1, B).ended(Ended::Closed);
    assert_eq!(device.ran(), ["axis[1].jog", "axis[1].speed 0"]);
}

#[test]
fn a_level_another_program_has_is_refused_with_its_name() {
    let mut device = Device::connected();
    device.arm(HOST_A, AXIS_0, A, "a bench with a long name");
    let arm_b = |seq| arm_for(seq, AXIS_0, B, "other", None);
    let refusal = device.ask(HOST_B, arm_b).refused(err_seq::HOLD_IN_USE);
    assert!(refusal.contains("\"a bench with a l\""), "{refusal}");
    device.ping(HOST_B, AXIS_0, B).not_known();
    device.disarm(HOST_B, AXIS_0, B, End::Lost).not_known();
    device.ping(HOST_A, AXIS_0, A).done().unwrap();
    assert!(device.ran().is_empty());
    // on its way to the safe values it is nobody's
    device.arm(HOST_A, MOTOR, A, "bench");
    device.disarm(HOST_A, MOTOR, A, End::Lost).done().unwrap();
    let arm_b = |seq| arm_for(seq, MOTOR, B, "other", None);
    device.ask(HOST_B, arm_b).refused(err_seq::HOLD_IN_USE);
    device.advance(800);
    device.arm(HOST_B, MOTOR, B, "other");
    device.ping(HOST_A, MOTOR, A).not_known();
}

#[test]
fn a_ping_from_before_a_reset_keeps_nothing_on() {
    let mut device = Device::before_start();
    device.start();
    let start = [
        "axis[0].speed 0",
        "axis[1].speed 0",
        "fan.on false",
        "motor.enabled false",
    ];
    assert_eq!(device.sorted(), start);
    // the device had armed axis 0 for A before it restarted
    let mut device = Device::connected();
    device.ping(HOST_A, AXIS_0, A).not_known();
    device.arm(HOST_B, AXIS_0, B, "new");
    device.advance(900);
    device.ping(HOST_A, AXIS_0, A).not_known();
    device.disarm(HOST_A, AXIS_0, A, End::Closed).not_known();
    device.advance(100);
    assert_eq!(device.ran(), ["axis[0].speed 0"], "A's ping is not B's");
}

#[test]
fn an_arm_sent_twice_is_one_arming() {
    let mut device = Device::connected();
    // the answer to the first was lost, the program comes back over the other medium
    device.arm(HOST_A, AXIS_0, A, "bench");
    device.advance(600);
    device.arm(HOST_B, AXIS_0, A, "bench");
    device.advance(999);
    assert!(device.ran().is_empty());
    device.advance(1);
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
}

#[test]
fn a_program_adds_a_level_and_changes_its_time() {
    let mut device = Device::connected();
    device.arm(HOST_A, AXIS_0, A, "bench");
    device.advance(500);
    device.arm(HOST_A, LASER, A, "bench");
    assert_eq!(device.arm_for(HOST_A, LASER, A, 300), 300);
    assert_eq!(device.arm_for(HOST_A, AXIS_1, A, 60_000), 1000);
    assert_eq!(device.arm_for(HOST_A, AXIS_1, A, 1), 10);
    // each level at its own time
    device.advance(10);
    assert_eq!(device.ran(), ["axis[1].speed 0"]);
    device.advance(290);
    assert_eq!(device.ran(), ["laser.power 0"]);
    device.advance(200);
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
}

#[test]
fn a_required_level_can_not_be_left() {
    let mut device = Device::connected();
    let laser = Place::new(3).unwrap();
    device.arm(HOST_A, LASER, A, "bench");
    // the author didn't write `keep_going`, so the choice of a person counts for nothing
    device.arms.set_without_host(laser, WithoutHost::KeepGoing);
    device
        .disarm(HOST_A, LASER, A, End::Leave)
        .refused(err_seq::HOLD_LEAVE);
    device.ping(HOST_A, LASER, A).done().unwrap();
    device.disarm(HOST_A, LASER, A, End::Closed).done().unwrap();
    assert_eq!(
        device.ran(),
        ["laser.power 10"],
        "its own value when closed"
    );
    device.disarm(HOST_A, LASER, A, End::Closed).done().unwrap();
    assert!(device.ran().is_empty(), "sent twice");
    // it did not end this way
    device
        .disarm(HOST_A, LASER, A, End::Lost)
        .ended(Ended::Closed);
}

#[test]
fn a_reset_is_refused_until_the_outputs_are_safe() {
    let mut device = Device::connected();
    device.arm(HOST_A, MOTOR, A, "bench");
    let restart = |seq| call(seq, RESTART);
    device.ask(HOST_B, restart).refused(err_seq::HOLD_IN_USE);
    device.advance(500);
    assert!(device.ran().is_empty(), "the brake is on its way");
    let end = device.ping(HOST_A, MOTOR, A).ended(Ended::TimeOver);
    assert!(!end.done);
    device.ask(HOST_B, restart).refused(err_seq::HOLD_IN_USE);
    device
        .ask(HOST_A, |seq| write(seq, MOTOR_ON, 1))
        .refused(err_seq::HOLD_IN_USE);
    device.advance(100);
    assert!(device.ran().is_empty(), "the hook asks to be called again");
    device.advance(699);
    assert!(device.ran().is_empty());
    device.advance(1);
    assert_eq!(device.ran(), ["motor.enabled false"], "at its limit");
    device.ask(HOST_B, restart).ran();
    assert_eq!(device.ran(), ["restart"]);
    let end = device.ping(HOST_A, MOTOR, A).ended(Ended::TimeOver);
    assert!(end.done);
    assert_eq!(end.steps, Steps::Late, "the brake never came to an end");
}

#[test]
fn an_arming_moves_to_another_server() {
    let mut device = Device::connected();
    device.arm(HOST_A, AXIS_0, A, "bench");
    device.advance(600);
    device.ping(HOST_B, AXIS_0, A).done().unwrap();
    // the ping waits in the queue of the server that has it now, and the first one looks at the clock first
    device.queue(HOST_B, |seq| ping(seq, AXIS_0, A));
    device.advance(1000);
    assert!(device.ran().is_empty());
    device.advance(1000);
    assert_eq!(device.ran(), ["axis[0].speed 0"], "one of them");
}

#[test]
fn another_server_ends_what_a_dropped_one_had() {
    let mut device = Device::connected();
    device.arm(HOST_B, AXIS_0, B, "other");
    device.drop_second_server();
    device.advance(999);
    assert!(device.ran().is_empty());
    device.advance(1);
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
}

#[test]
fn what_fails_is_counted_and_the_rest_goes_on() {
    let mut device = Device::connected();
    device.machine.fail();
    for level in [LASER, MOTOR] {
        device.arm(HOST_A, level, A, "bench");
    }
    device.advance(1000);
    assert_eq!(device.sorted(), ["laser.power 0", "motor.enabled false"]);
    let end = device.ping(HOST_A, LASER, A).ended(Ended::TimeOver);
    assert!(end.done);
    assert_eq!((end.failed.get().0, end.steps), (1, Steps::Fine));
    let end = device.ping(HOST_A, MOTOR, A).ended(Ended::TimeOver);
    assert_eq!((end.failed.get().0, end.steps), (0, Steps::Failed));
}

#[test]
fn a_device_that_goes_down_ends_every_arming() {
    let mut device = Device::connected();
    device.arm(HOST_A, AXIS_0, A, "bench");
    device.go_down();
    let all = [
        "axis[0].speed 0",
        "axis[1].speed 0",
        "fan.on false",
        "laser.power 0",
        "motor.enabled false",
    ];
    assert_eq!(device.sorted(), all);
    assert!(!device.arms.gate().any_held(), "it can restart now");
    let arm_b = |seq| arm_for(seq, AXIS_1, B, "other", None);
    device.ask(HOST_B, arm_b).refused(err_seq::HOLD_IN_USE);
    device.ping(HOST_A, AXIS_0, A).ended(Ended::GoingDown);
    device
        .ask(HOST_A, |seq| call(seq, AXIS_0_JOG))
        .refused(err_seq::HOLD_IN_USE);
}

/// A host from before the trait asks for a hold. It is refused, and the program that has the level keeps it.
#[test]
fn the_hold_requests_of_an_older_host_are_not_supported() {
    let mut device = Device::connected();
    device.arm(HOST_A, MOTOR, A, "bench");
    for request in old_hold_requests() {
        let seq = device.queue(HOST_B, |seq| {
            let mut request = request.clone();
            Request::set_seq(&mut request, seq).unwrap().to_vec()
        });
        device.run();
        let refused = format!("{:?}", device.answer(HOST_B, seq));
        assert!(refused.contains("OperationNotSupported"), "{refused}");
    }
    device.ping(HOST_A, MOTOR, A).done().expect("still armed");
    assert!(device.ran().is_empty());
}

#[test]
fn an_element_without_a_place_can_not_be_armed() {
    let mut device = Device::connected();
    device
        .ask(HOST_A, |seq| arm_for(seq, AXIS_2, A, "bench", None))
        .refused(err_seq::HOLD_LEVEL);
}

#[test]
fn a_person_chooses_the_time() {
    let mut device = Device::connected();
    let laser = Place::new(3).unwrap();
    device.arms.set_time(laser, Some(Millis::new(300)));
    assert_eq!(device.arm(HOST_A, LASER, A, "bench"), 300);
    assert_eq!(device.arm_for(HOST_A, LASER, A, 200), 200);
    device.arms.set_time(laser, None);
    assert_eq!(device.arm(HOST_A, LASER, A, "bench"), 1000);
}

/// A program that dies leaves nothing in the device that goes on pinging.
#[test]
fn a_ping_at_a_later_time_is_refused_and_no_sign_of_life() {
    let mut device = Device::connected();
    device.arm(HOST_A, LASER, A, "bench");
    let at = device.clock.ms() + 900;
    let calls: [fn(u32) -> Vec<u8>; 3] = [
        |seq| arm_for(seq, LASER, A, "bench", None),
        |seq| ping(seq, LASER, A),
        |seq| disarm(seq, LASER, A, End::Closed),
    ];
    for call in calls {
        let refusal = device.ask(HOST_A, |seq| at_time(at, &call(seq)));
        let why = refusal.refused(err_seq::ARM_AT_ONCE);
        assert!(why.contains("only as they arrive"), "{why}");
    }
    device.advance(1000);
    assert_eq!(device.ran(), ["laser.power 0"]);
}

/// The last pings of a program whose link just went down.
#[test]
fn a_ping_behind_the_end_of_a_link_counts_and_an_arm_does_not() {
    let mut device = Device::connected();
    device.arm(HOST_A, AXIS_0, A, "bench");
    device.advance(900);
    device.wires[HOST_A.0].borrow_mut().stuck = true;
    // the answer to the first one ends the link
    device.queue(HOST_A, |seq| ping(seq, AXIS_0, A));
    device.queue(HOST_A, |seq| ping(seq, AXIS_0, A));
    device.queue(HOST_A, |seq| arm_for(seq, LASER, A, "bench", None));
    let start = device.clock.ms();
    device.run();
    assert!(!matches!(device.state(LASER), ArmState::Armed { .. }));
    assert!(matches!(device.state(AXIS_0), ArmState::Armed { .. }));
    // the second ping was read when the write to the host was given up
    let over = start + SEND_MS + 1000;
    device.advance(over - 1 - device.clock.ms());
    assert!(device.ran().is_empty());
    device.advance(1);
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
}

/// The writes a program sent before its last one are lost with the link, so its end is no orderly one.
#[test]
fn an_end_behind_the_end_of_a_link_is_a_loss() {
    let mut device = Device::connected();
    device.arm(HOST_A, LASER, A, "bench");
    device.lose_link_a();
    device.queue(HOST_A, |seq| disarm(seq, LASER, A, End::Closed));
    device.run();
    assert_eq!(device.ran(), ["laser.power 0"]);
}

/// A medium that never gives a write up, behind a server that does.
#[test]
fn a_limit_on_a_send_ends_a_stuck_write() {
    let mut device = Device::connected();
    device.limit_sends();
    device.arm(HOST_A, LASER, A, "bench");
    let start = device.clock.ms();
    device.lose_link_a();
    device.clock.advance(999);
    device.run();
    device.advance(1);
    assert_eq!(device.ran(), ["laser.power 0"]);
    let took = device.clock.ms() - start;
    assert!(took <= 1000 + SEND_MS, "{took} ms");
}

/// Anybody can read who has a level, without its id.
#[test]
fn the_state_is_shown_to_anybody() {
    let mut device = Device::connected();
    device.arms.take_changed();
    match device.state(LASER) {
        ArmState::Ended { by, end, .. } => {
            assert_eq!((by.as_str(), end.why), ("", Ended::Start));
        }
        other => panic!("{other:?}"),
    }
    device.arm(HOST_A, LASER, A, "bench");
    assert_eq!(device.arms.take_changed(), 1 << 3);
    device.ping(HOST_A, LASER, A).done().unwrap();
    assert_eq!(device.arms.take_changed(), 0, "a ping changes nothing");
    let by = "bench".try_into().unwrap();
    let ms = |ms| Millis::new(UNib32(ms));
    let armed = |ago| ArmState::Armed {
        by,
        time: ms(1000),
        ago: ms(ago),
    };
    assert_eq!(device.state(LASER), armed(0));
    device.advance(700);
    device.ping(HOST_A, LASER, A).done().unwrap();
    device.advance(200);
    // the age is that of the arming: neither a ping nor other terms begin it again
    device.arm(HOST_A, LASER, A, "bench");
    assert_eq!(device.state(LASER), armed(900));
    device.advance(1000);
    assert_eq!(device.arms.take_changed(), 1 << 3);
    device.advance(30);
    let end = EndRecord {
        why: Ended::TimeOver,
        done: true,
        kept: false,
        steps: Steps::Fine,
        failed: ww_si::Fixed::new(UNib32(0)),
    };
    let ago = ms(30);
    assert_eq!(device.state(LASER), ArmState::Ended { by, ago, end });
}

/// Time ran out, a hub lost the program, a person ended it: all three write the values for a loss.
#[test]
fn three_losses_are_told_apart() {
    let ends = [
        (None, Ended::TimeOver),
        (Some(End::Lost), Ended::Lost),
        (Some(End::Stopped), Ended::Stopped),
    ];
    for (how, why) in ends {
        let mut device = Device::connected();
        device.arm(HOST_A, LASER, A, "bench");
        match how {
            Some(how) => device.disarm(HOST_A, LASER, A, how).done().unwrap(),
            None => device.advance(1000),
        }
        assert_eq!(device.ran(), ["laser.power 0"], "{why:?}");
        assert!(!device.ping(HOST_A, LASER, A).ended(why).kept);
        // each is final and can be sent again
        if let Some(how) = how {
            device.disarm(HOST_A, LASER, A, how).done().unwrap();
            assert!(device.ran().is_empty());
        }
    }
}

/// A new host finds every session taken, and the one of the program is the one heard from longest ago.
#[test]
fn a_new_host_never_takes_the_session_of_an_armed_program() {
    const THIRD: Host = Host(0, 3);
    let mut device = Device::connected();
    device.arm(HOST_A, LASER, A, "bench");
    device.advance(500);
    device.ask(VIEWER, |seq| read(seq, AXIS_0_SPEED)).ran();
    device.connect(THIRD);
    device.ping(HOST_A, LASER, A).done().unwrap();
    // without the arming it is a session as any other
    device.disarm(HOST_A, LASER, A, End::Closed).done().unwrap();
    device.advance(500);
    device.ask(THIRD, |seq| read(seq, AXIS_0_SPEED)).ran();
    device.connect(VIEWER);
    let late = device.queue(HOST_A, |seq| read(seq, AXIS_0_SPEED));
    device.run();
    assert!(!device.is_answered(HOST_A, late), "its session is gone");
}

/// A device with a property for all its levels reads the table itself.
#[test]
fn the_firmware_reads_what_is_armed_and_what_ended_last() {
    let mut device = Device::connected();
    let laser = Place::new(3);
    let last = |device: &Device| device.arms.last_end(device.now()).unwrap();
    let start = last(&device);
    assert_eq!((start.place, start.end.why), (None, Ended::Start));
    assert!(start.end.done);
    assert_eq!(device.arms.armed(device.now()).count(), 0);

    device.arm(HOST_B, AXIS_0, B, "other");
    device.advance(300);
    device.arm(HOST_A, LASER, A, "bench");
    let armed: Vec<_> = device.arms.armed(device.now()).collect();
    let shown = armed.iter().map(|level| {
        let numbers = (level.place.number(), level.time.get(), level.ago.get());
        (level.by.as_str(), numbers)
    });
    let expected = [("other", (1, 1000, 300)), ("bench", (3, 1000, 0))];
    assert_eq!(shown.collect::<Vec<_>>(), expected);

    let changes = device.arms.changes();
    device.ping(HOST_A, LASER, A).done().unwrap();
    assert_eq!(device.arms.changes(), changes, "a ping changes nothing");
    device.machine.fail();
    device.advance(700);
    device.advance(300);
    assert_ne!(device.arms.changes(), changes);
    device.advance(50);
    // it stays when the program is back
    device.arm(HOST_A, LASER, A, "bench");
    let end = last(&device);
    assert_eq!((end.place, end.by.as_str()), (laser, "bench"));
    assert_eq!((end.end.why, end.ago.get()), (Ended::TimeOver, 50));
    assert_eq!((end.end.failed.get().0, end.end.done), (1, true));

    // the ramp of the motor fails
    device.arm(HOST_A, MOTOR, A, "bench");
    device.disarm(HOST_A, MOTOR, A, End::Lost).done().unwrap();
    assert_eq!(last(&device).end.steps, Steps::Failed);
}

/// The last end of the device is over when its steps and values are.
#[test]
fn the_last_end_says_when_the_outputs_are_safe() {
    let mut device = Device::connected();
    device.arm(HOST_A, MOTOR, A, "bench");
    device.disarm(HOST_A, MOTOR, A, End::Lost).done().unwrap();
    let last = |device: &Device| device.arms.last_end(device.now()).unwrap().end;
    assert!(!last(&device).done);
    let changes = device.arms.changes();
    device.advance(800);
    assert!(last(&device).done);
    assert_eq!(last(&device).steps, Steps::Late);
    assert_ne!(device.arms.changes(), changes);
}

/// [Arms::changes], [Arms::armed_changes] and [Arms::end_changes] of `device`.
fn counters(device: &Device) -> (u32, u32, u32) {
    let arms = device.arms;
    (arms.changes(), arms.armed_changes(), arms.end_changes())
}

/// A property over the armed levels isn't sent again when safe values are written.
#[test]
fn armed_changes_counts_what_is_armed() {
    let mut device = Device::connected();
    let start = counters(&device);
    device.arm(HOST_A, MOTOR, A, "bench");
    let armed = counters(&device);
    assert_ne!(armed.1, start.1);
    device.ping(HOST_A, MOTOR, A).done().unwrap();
    assert_eq!(counters(&device), armed, "a ping changes nothing");
    device.arm(HOST_A, MOTOR, A, "other terms");
    let again = counters(&device);
    assert_ne!(again.1, armed.1);
    device.disarm(HOST_A, MOTOR, A, End::Lost).done().unwrap();
    let ended = counters(&device);
    assert_ne!(ended.1, again.1);
    device.advance(800);
    let safe = counters(&device);
    assert_eq!(safe.1, ended.1, "the safe values are no change of it");
    let sums = [start.0, armed.0, again.0, ended.0, safe.0];
    assert!(sums.is_sorted_by(|a, b| a < b), "each event is a change");
}

/// A property over the last end isn't sent again when a level is only armed.
#[test]
fn end_changes_counts_what_ended() {
    let mut device = Device::connected();
    let start = counters(&device);
    device.arm(HOST_A, MOTOR, A, "bench");
    device.arm(HOST_A, MOTOR, A, "other terms");
    assert_eq!(counters(&device).2, start.2, "no arming ended");
    device.disarm(HOST_A, MOTOR, A, End::Lost).done().unwrap();
    let ended = counters(&device);
    assert_ne!(ended.2, start.2);
    device.advance(800);
    let safe = counters(&device);
    assert_ne!(safe.2, ended.2, "its safe values are written");
    device.arm(HOST_A, MOTOR, A, "bench");
    assert_eq!(counters(&device).2, safe.2, "the last end is the same one");
}

#[test]
fn a_call_that_does_not_decode_is_refused() {
    let mut device = Device::connected();
    let path = [LASER, &[1]].concat();
    let cut = |seq| plain(seq, &path, PlainKind::Call(&[1, 2]), Priority::NORMAL);
    let Answer::Failed(..) = device.ask(HOST_A, cut) else {
        panic!("it ran");
    };
    let unknown = [LASER, &[9]].concat();
    let Answer::Failed(..) = device.ask(HOST_A, |seq| call(seq, &unknown)) else {
        panic!("it ran");
    };
}

/// A level that needs no program: it runs without one, goes safe when one is lost, and can be left on.
#[test]
fn an_optional_level_can_be_left_on() {
    let mut device = Device::connected();
    device.ask(HOST_A, |seq| write(seq, FAN_ON, ON)).ran();
    device.arm(HOST_A, FAN, A, "bench");
    // others may still use it
    device.ask(HOST_B, |seq| write(seq, FAN_ON, ON)).ran();
    device.advance(2000);
    let ran = device.ran();
    assert_eq!(ran, ["fan.on true", "fan.on true", "fan.on false"]);
    device.arm(HOST_A, FAN, A, "bench");
    device.disarm(HOST_A, FAN, A, End::Leave).done().unwrap();
    device.advance(5000);
    assert!(device.ran().is_empty());
    let end = device.ping(HOST_A, FAN, A).ended(Ended::Left);
    assert!((end.done, end.kept) == (true, true), "{end:?}");
}

#[test]
fn a_level_goes_on_without_a_program_when_a_person_chose_so() {
    let mut device = Device::connected();
    let fan = Place::new(4).unwrap();
    device.arm(HOST_A, FAN, A, "bench");
    // it counts for an arming that is there already
    device.arms.set_without_host(fan, WithoutHost::KeepGoing);
    device.advance(2000);
    assert!(device.ran().is_empty());
    let end = device.ping(HOST_A, FAN, A).ended(Ended::TimeOver);
    assert!(end.kept);
    // the program hears of it when it arms the level
    let arm_fan = |seq| arm_for(seq, FAN, A, "bench", None);
    let terms = |keeps_going| Granted {
        time: Millis::new(UNib32(2000)),
        keeps_going,
    };
    assert_eq!(device.ask(HOST_A, arm_fan).terms(), terms(true));
    // a hub that lost the program ends it the same way, and a person who ends it means it
    device.disarm(HOST_A, FAN, A, End::Lost).done().unwrap();
    assert!(device.ran().is_empty());
    device.arm(HOST_A, FAN, A, "bench");
    device.disarm(HOST_A, FAN, A, End::Stopped).done().unwrap();
    assert_eq!(device.ran(), ["fan.on false"]);
    device.arms.set_without_host(fan, WithoutHost::Stop);
    assert_eq!(device.ask(HOST_A, arm_fan).terms(), terms(false));
    device.advance(2000);
    assert_eq!(device.ran(), ["fan.on false"]);
}

#[test]
fn a_level_without_a_program_refuses_what_moves() {
    let mut device = Device::connected();
    device
        .ask(HOST_A, |seq| call(seq, AXIS_0_JOG))
        .refused(err_seq::HOLD_REQUIRED);
    device
        .ask(HOST_A, |seq| write(seq, LASER_POWER, 5))
        .refused(err_seq::HOLD_REQUIRED);
    device.ask(HOST_A, |seq| read(seq, LASER_POWER)).ran();
    assert!(device.ran().is_empty());
}

/// Several calls in one request reach the dispatcher, where it is too late for them.
#[test]
fn arming_calls_in_a_multi_request_are_refused() {
    let mut device = Device::connected();
    let sites = device
        .ask(HOST_A, |seq| call_all(seq, LASER))
        .all_refused_at();
    assert_eq!(sites, [err_seq::ARM_AT_ONCE; 3]);
    assert!(!device.arms.gate().any_held());
}

#[test]
fn a_change_of_the_state_reaches_its_observers() {
    let mut device = Device::connected();
    device.ask(HOST_B, |seq| observe_state(seq, LASER)).ran();
    device.poll_observed(HOST_B.0);
    assert_eq!(device.poll_observed(HOST_B.0), 0, "nothing changed");
    device.arm(HOST_A, LASER, A, "bench");
    assert_eq!(device.poll_observed(HOST_B.0), 1, "armed");
    device.ping(HOST_A, LASER, A).done().unwrap();
    assert_eq!(device.poll_observed(HOST_B.0), 0, "a ping");
    device.advance(1000);
    assert_eq!(device.poll_observed(HOST_B.0), 1, "ended");
}

mod requests_of_the_api {
    wire_weaver::ww_codegen!(arming_api::Machine, client = "requests");
}

/// The engine decodes the arguments itself: these are the generated client's.
#[test]
fn a_generated_client_is_understood() {
    use requests_of_the_api::arming_api_machine::arming_api_laser::ww_arming_arming::request;
    use wire_weaver::shrink_wrap::SerializeShrinkWrap;
    fn send(device: &mut Device, method: u32, args: &impl SerializeShrinkWrap) -> Answer {
        let mut buf = [0; 64];
        let args = args.to_ww_bytes(&mut buf).unwrap();
        let path = [LASER, &[method]].concat();
        device.ask(HOST_A, |seq| {
            plain(seq, &path, PlainKind::Call(args), Priority::NORMAL)
        })
    }
    let mut device = Device::connected();
    let id = ww_arming::ArmId::from_random(A);
    let take = ww_arming::Take {
        time: Some(Millis::new(UNib32(700))),
        who: "bench",
    };
    let arm = request::arm::ArmArgs { id, take };
    assert_eq!(send(&mut device, 0, &arm).granted(), 700);
    let ping = request::ping::PingArgs { id };
    send(&mut device, 1, &ping).done().unwrap();
    let how = End::Closed;
    let disarm = request::disarm::DisarmArgs { id, how };
    send(&mut device, 2, &disarm).done().unwrap();
    assert_eq!(device.ran(), ["laser.power 10"]);
}
