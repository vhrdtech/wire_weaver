//! What a device with the small engine does when a hold ends (SRV-118), through the async server's event loop.

use crate::device::{Device, Host, SEND_MS};
use crate::machine::MachineHolds;
use crate::requests::*;
use wire_weaver::Priority;
use wire_weaver::lifecycle::Place;
use ww_client_server::builder::PlainKind;
use ww_client_server::err_seq;
use ww_client_server::hold::{HoldEnd, HoldEvent, HoldGranted, HoldOp, HoldProgress, HoldToken};
use ww_device::tiny_holds::LATE_MESSAGES_MAX;
use ww_si::Millis;

/// Program A on one medium, B on the other one, a viewer beside A.
const HOST_A: Host = Host(0, 1);
const HOST_B: Host = Host(1, 1);
const VIEWER: Host = Host(0, 2);

fn connected() -> Device {
    let mut device = Device::new();
    for host in [HOST_A, HOST_B, VIEWER] {
        device.connect(host);
    }
    device
}

#[track_caller]
fn granted(answer: Answer) -> u32 {
    use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
    let granted = HoldGranted::from_ww_bytes(&answer.ran()).unwrap();
    granted.time.get().0
}

fn take_for(token: u64, ms: u32) -> HoldOp<'static> {
    HoldOp::Take {
        token: HoldToken::from_random(token),
        time: Some(Millis::new(wire_weaver::shrink_wrap::UNib32(ms))),
        who: "bench",
    }
}

#[test]
fn a_killed_program_leaves_its_level_safe() {
    let mut device = connected();
    assert_eq!(
        granted(device.hold(HOST_A, AXIS_0, &take(A, "bench"))),
        1000
    );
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
    let record = device
        .hold(HOST_A, AXIS_0, &feed(A))
        .ended_by(HoldEvent::Lost);
    assert_eq!((record.who.as_str(), record.ago.get().0), ("bench", 5000));
    assert_eq!(record.progress, HoldProgress::Done);
    device
        .ask(HOST_A, |seq| call(seq, AXIS_0_JOG))
        .refused(err_seq::HOLD_REQUIRED);
    assert!(device.ran().is_empty());
    granted(device.hold(HOST_A, AXIS_0, &take(A, "bench")));
    device.ask(HOST_A, |seq| call(seq, AXIS_0_JOG)).ran();
}

#[test]
fn a_ping_in_the_queue_at_the_deadline_counts() {
    let mut device = connected();
    granted(device.hold(HOST_A, AXIS_0, &take(A, "bench")));
    // the server was away for longer than the hold time, a request and the ping behind it arrived meanwhile
    device.queue(HOST_A, |seq| call(seq, AXIS_0_JOG));
    device.queue(HOST_A, |seq| hold(seq, AXIS_0, &feed(A)));
    device.advance(1500);
    assert_eq!(device.ran(), ["axis[0].jog"]);
    device.advance(999);
    assert!(device.ran().is_empty());
    device.advance(1);
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
}

#[test]
fn a_busy_host_does_not_put_off_the_end() {
    let mut device = connected();
    granted(device.hold(HOST_A, LASER, &take(A, "bench")));
    let late = u32::from(LATE_MESSAGES_MAX);
    for _ in 0..late + 10 {
        device.queue(VIEWER, |seq| {
            plain(seq, AXIS_0_SPEED, PlainKind::Read, Priority::NORMAL)
        });
    }
    let ping = device.queue(HOST_A, |seq| hold(seq, LASER, &feed(A)));
    device.advance(1000);
    assert_eq!(device.ran(), ["laser.power 0"]);
    device.answer(HOST_A, ping).ended_by(HoldEvent::Lost);
}

#[test]
fn what_waits_is_dropped_before_the_safe_values() {
    let mut device = connected();
    granted(device.hold(HOST_A, AXIS_0, &take(A, "bench")));
    granted(device.hold(HOST_B, AXIS_1, &take(B, "other")));
    let at = device.clock.ms() + 1500;
    // on this server, on the other one, and for another level there
    let own = device.queue(HOST_A, |seq| call_at(seq, at, AXIS_0_JOG));
    let other = device.queue(HOST_B, |seq| call_at(seq, at, AXIS_0_JOG));
    let kept = device.queue(HOST_B, |seq| call_at(seq, at, AXIS_1_JOG));
    device.ask(HOST_A, |seq| write(seq, AXIS_0_SPEED, 80)).ran();
    device.advance(900);
    assert!(device.ran().is_empty(), "staged and timed");
    device.hold(HOST_B, AXIS_1, &feed(B)).is_held();
    device.advance(100);
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
    // the commit finds nothing staged, also for a program that holds the axis again
    granted(device.hold(HOST_A, AXIS_0, &take(A, "bench")));
    device
        .ask(HOST_A, |seq| {
            plain(seq, AXIS_0, PlainKind::Commit, Priority::NORMAL)
        })
        .ran();
    device.advance(500);
    assert_eq!(device.ran(), ["axis[1].jog"], "only what was not under it");
    for (host, seq) in [(HOST_A, own), (HOST_B, other)] {
        device.answer(host, seq).refused(err_seq::HOLD_IN_USE);
    }
    device.answer(HOST_B, kept).ran();
}

#[test]
fn a_write_by_priority_that_waits_past_the_end_is_dropped() {
    let mut device = connected();
    granted(device.hold(HOST_A, AXIS_0, &take(A, "bench")));
    device.queue(HOST_A, |seq| hold(seq, AXIS_0, &end(A, HoldEnd::Lost)));
    let late = device.queue(HOST_A, |seq| call(seq, AXIS_0_JOG));
    device.run();
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
    device.answer(HOST_A, late).refused(err_seq::HOLD_REQUIRED);
}

#[test]
fn an_end_waits_for_what_its_program_sent_before() {
    let mut device = connected();
    granted(device.hold(HOST_A, AXIS_0, &take(A, "bench")));
    device.queue(HOST_A, |seq| {
        plain(seq, AXIS_0_JOG, PlainKind::Call(&[]), Priority::LOWEST)
    });
    device.queue(HOST_A, |seq| hold(seq, AXIS_0, &end(A, HoldEnd::Closed)));
    device.run();
    assert_eq!(device.ran(), ["axis[0].jog", "axis[0].speed 0"]);
}

#[test]
fn a_host_that_no_longer_reads_costs_the_time_of_a_send() {
    let mut device = connected();
    granted(device.hold(HOST_A, LASER, &take(A, "bench")));
    let start = device.clock.ms();
    device.wires[HOST_A.0].borrow_mut().stuck = true;
    // its answer waits for the host from just before the end on
    device.queue(HOST_A, |seq| {
        plain(seq, LASER_POWER, PlainKind::Read, Priority::URGENT)
    });
    device.advance(999);
    device.advance(1);
    assert_eq!(device.ran(), ["laser.power 0"]);
    let took = device.clock.ms() - start;
    assert!(took <= 1000 + SEND_MS, "{took} ms");
}

#[test]
fn a_level_is_safe_without_a_medium() {
    let mut device = connected();
    granted(device.hold(HOST_A, LASER, &take(A, "bench")));
    device.wires[HOST_A.0].borrow_mut().stuck = true;
    device.queue(HOST_A, |seq| {
        plain(seq, LASER_POWER, PlainKind::Read, Priority::URGENT)
    });
    // the write fails long before the end
    device.advance(100);
    device.advance(1000 - 100 - SEND_MS - 1);
    assert!(device.ran().is_empty());
    device.advance(1);
    assert_eq!(device.ran(), ["laser.power 0"]);
}

#[test]
fn two_programs_have_levels_of_their_own() {
    let mut device = connected();
    granted(device.hold(HOST_A, AXIS_0, &take(A, "bench")));
    granted(device.hold(HOST_B, AXIS_1, &take(B, "other")));
    for _ in 0..3 {
        device.advance(400);
        device.hold(HOST_B, AXIS_1, &feed(B)).is_held();
    }
    assert_eq!(
        device.ran(),
        ["axis[0].speed 0"],
        "the pings of B hide no end"
    );
    device.ask(HOST_B, |seq| call(seq, AXIS_1_JOG)).ran();
    device
        .hold(HOST_B, AXIS_1, &end(B, HoldEnd::Closed))
        .ended_by(HoldEvent::Closed);
    assert_eq!(device.ran(), ["axis[1].jog", "axis[1].speed 0"]);
}

#[test]
fn a_level_another_program_has_is_refused_with_its_name() {
    let mut device = connected();
    granted(device.hold(HOST_A, AXIS_0, &take(A, "a bench with a long name")));
    let refusal = device
        .hold(HOST_B, AXIS_0, &take(B, "other"))
        .refused(err_seq::HOLD_IN_USE);
    assert!(refusal.contains("a bench with a l"), "{refusal}");
    device.hold(HOST_B, AXIS_0, &feed(B)).is_not_held();
    device
        .hold(HOST_B, AXIS_0, &end(B, HoldEnd::Lost))
        .is_not_held();
    device.hold(HOST_A, AXIS_0, &feed(A)).is_held();
    assert!(device.ran().is_empty());
    // on its way to the safe state it is nobody's
    granted(device.hold(HOST_A, MOTOR, &take(A, "bench")));
    device.hold(HOST_A, MOTOR, &end(A, HoldEnd::Lost));
    device
        .hold(HOST_B, MOTOR, &take(B, "other"))
        .refused(err_seq::HOLD_IN_USE);
    device.advance(100);
    granted(device.hold(HOST_B, MOTOR, &take(B, "other")));
}

#[test]
fn a_ping_from_before_a_reset_keeps_nothing_on() {
    let mut old = connected();
    granted(old.hold(HOST_A, AXIS_0, &take(A, "bench")));
    let mut device = Device::before_start();
    device.start();
    let mut start = device.ran();
    start.sort();
    assert_eq!(
        start,
        ["axis[0].speed 0", "axis[1].speed 0", "motor.enabled false"]
    );
    let mut device = connected();
    device.hold(HOST_A, AXIS_0, &feed(A)).is_not_held();
    granted(device.hold(HOST_B, AXIS_0, &take(B, "new")));
    device.advance(900);
    device.hold(HOST_A, AXIS_0, &feed(A)).is_not_held();
    device.advance(100);
    assert_eq!(device.ran(), ["axis[0].speed 0"], "A's ping is not B's");
}

#[test]
fn a_take_sent_twice_is_one_hold() {
    let mut device = connected();
    // the answer to the first was lost, the program comes back over the other medium
    granted(device.hold(HOST_A, AXIS_0, &take(A, "bench")));
    device.advance(600);
    granted(device.hold(HOST_B, AXIS_0, &take(A, "bench")));
    device.advance(999);
    assert!(device.ran().is_empty());
    device.advance(1);
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
}

#[test]
fn a_program_adds_a_level_and_changes_its_time() {
    let mut device = connected();
    granted(device.hold(HOST_A, AXIS_0, &take(A, "bench")));
    device.advance(500);
    granted(device.hold(HOST_A, LASER, &take(A, "bench")));
    assert_eq!(granted(device.hold(HOST_A, LASER, &take_for(A, 300))), 300);
    assert_eq!(
        granted(device.hold(HOST_A, AXIS_1, &take_for(A, 60_000))),
        1000
    );
    assert_eq!(granted(device.hold(HOST_A, AXIS_1, &take_for(A, 1))), 10);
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
    let mut device = connected();
    granted(device.hold(HOST_A, LASER, &take(A, "bench")));
    device
        .hold(HOST_A, LASER, &end(A, HoldEnd::Leave))
        .refused(err_seq::HOLD_LEAVE);
    device.hold(HOST_A, LASER, &feed(A)).is_held();
    device
        .hold(HOST_A, LASER, &end(A, HoldEnd::Closed))
        .ended_by(HoldEvent::Closed);
    assert_eq!(
        device.ran(),
        ["laser.power 10"],
        "its own value when closed"
    );
    device
        .hold(HOST_A, LASER, &end(A, HoldEnd::Closed))
        .ended_by(HoldEvent::Closed);
    assert!(device.ran().is_empty(), "sent twice");
}

#[test]
fn a_reset_is_refused_until_the_outputs_are_safe() {
    let mut device = connected();
    granted(device.hold(HOST_A, MOTOR, &take(A, "bench")));
    device
        .ask(HOST_B, |seq| call(seq, RESTART))
        .refused(err_seq::HOLD_IN_USE);
    device.advance(500);
    assert!(device.ran().is_empty(), "the brake takes 100 ms");
    device
        .ask(HOST_B, |seq| call(seq, RESTART))
        .refused(err_seq::HOLD_IN_USE);
    device
        .ask(HOST_A, |seq| write(seq, MOTOR_ON, 1))
        .refused(err_seq::HOLD_IN_USE);
    device.advance(99);
    assert!(device.ran().is_empty());
    device.advance(1);
    assert_eq!(device.ran(), ["motor.enabled false"]);
    device.ask(HOST_B, |seq| call(seq, RESTART)).ran();
    assert_eq!(device.ran(), ["restart"]);
}

#[test]
fn a_hold_moves_to_another_server() {
    let mut device = connected();
    granted(device.hold(HOST_A, AXIS_0, &take(A, "bench")));
    device.advance(600);
    device.hold(HOST_B, AXIS_0, &feed(A)).is_held();
    // the ping waits in the queue of the server that has it now, and the first one looks at the clock first
    device.queue(HOST_B, |seq| hold(seq, AXIS_0, &feed(A)));
    device.advance(1000);
    assert!(device.ran().is_empty());
    device.advance(1000);
    assert_eq!(device.ran(), ["axis[0].speed 0"], "one of them");
}

#[test]
fn what_fails_is_counted_and_the_rest_goes_on() {
    let mut device = connected();
    device.machine.laser_fails = true;
    device.machine.brake.fails = true;
    for level in [LASER, MOTOR] {
        granted(device.hold(HOST_A, level, &take(A, "bench")));
    }
    device.advance(1000);
    let mut ran = device.ran();
    ran.sort();
    assert_eq!(ran, ["laser.power 0", "motor.enabled false"]);
    let record = device
        .hold(HOST_A, LASER, &feed(A))
        .ended_by(HoldEvent::Lost);
    assert_eq!(record.more.get().0, 1);
    let record = device
        .hold(HOST_A, MOTOR, &feed(A))
        .ended_by(HoldEvent::Lost);
    assert_eq!(record.progress, HoldProgress::StepFailed);
}

#[test]
fn a_device_that_goes_down_ends_every_hold() {
    let mut device = connected();
    granted(device.hold(HOST_A, AXIS_0, &take(A, "bench")));
    device.go_down();
    let mut ran = device.ran();
    ran.sort();
    let all = [
        "axis[0].speed 0",
        "axis[1].speed 0",
        "laser.power 0",
        "motor.enabled false",
    ];
    assert_eq!(ran, all);
    assert!(!device.holds.gate().any_held(), "it can restart now");
    device
        .hold(HOST_B, AXIS_1, &take(B, "other"))
        .refused(err_seq::HOLD_IN_USE);
    let record = device.hold(HOST_A, AXIS_0, &feed(A));
    record.ended_by(HoldEvent::GoingDown);
}

#[test]
fn values_and_describe_are_not_supported() {
    let mut device = connected();
    device
        .hold(HOST_A, LASER, &HoldOp::Describe)
        .refused(err_seq::HOLD_LEVEL);
    device
        .hold(HOST_A, &[1, 2], &take(A, "bench"))
        .refused(err_seq::HOLD_LEVEL);
}

#[test]
fn a_person_chooses_the_time() {
    let mut device = connected();
    let laser = Place::new(3).unwrap();
    device.holds.set_time(laser, Some(Millis::new(300)));
    assert_eq!(granted(device.hold(HOST_A, LASER, &take(A, "bench"))), 300);
}

#[test]
#[should_panic(expected = "inside another one")]
fn nested_levels_have_no_table() {
    MachineHolds::new(true);
}
