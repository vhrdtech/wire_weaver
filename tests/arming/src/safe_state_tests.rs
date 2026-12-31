//! The way of a level to its safe values: its steps, a device that goes down or starts, and what still arrives.

use crate::device::{Device, HOST_A, HOST_B, Host, VIEWER};
use crate::requests::*;
use wire_weaver::lifecycle::Place;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{UVlq32, UVlq64};
use ww_arming::{End, Ended, Steps};
use ww_client_server::stream::StreamCursor;
use ww_client_server::terms::WithoutHost;
use ww_client_server::{RequestKind, err_seq};
use ww_device::ww_link::Kind;
use ww_si::Millis;

fn arm(device: &mut Device, host: Host, level: &[u32], time: Option<u32>) -> u32 {
    let id = if host.0 == HOST_B.0 { B } else { A };
    let answer = device.ask(host, |seq| arm_for(seq, level, id, "bench", time));
    answer.granted()
}

fn lose(device: &mut Device, level: &[u32]) {
    let answer = device.ask(HOST_A, |seq| disarm(seq, level, A, End::Lost));
    answer.done().expect("it was armed");
}

fn place(number: u8) -> Place {
    Place::new(number).expect("fewer places than a gate has bits")
}

#[test]
fn the_steps_run_until_the_motor_stands_still() {
    let mut device = Device::connected();
    arm(&mut device, HOST_A, MOTOR, None);
    device.advance(500);
    device.advance(100);
    assert!(device.ran().is_empty(), "it still turns");
    // the rest of the device goes on
    device.ask(HOST_B, |seq| write(seq, FAN_ON, ON)).ran();
    assert_eq!(device.ran(), ["fan.on true"]);
    device.machine.stand_still();
    device.advance(100);
    assert_eq!(device.ran(), ["motor.enabled false"], "before its limit");
    let end = device.ask(HOST_A, |seq| ping(seq, MOTOR, A));
    assert_eq!(end.ended(Ended::TimeOver).steps, Steps::Fine);
}

#[test]
fn going_down_waits_for_the_steps_until_their_limit() {
    let mut device = Device::connected();
    arm(&mut device, HOST_A, MOTOR, None);
    let start = device.clock.ms();
    device.go_down();
    assert_eq!(device.clock.ms() - start, 800, "the limit of the motor");
    assert!(device.ran().contains(&"motor.enabled false".into()));
    let end = device.arms.last_end(device.now()).expect("it ended").end;
    assert_eq!((end.why, end.steps), (Ended::GoingDown, Steps::Late));
}

/// The hosts learn at once that the device goes, with its outputs safe by then.
#[test]
fn a_device_says_goodbye_before_a_reset() {
    let mut device = Device::connected();
    arm(&mut device, HOST_A, AXIS_0, None);
    let goodbyes = |device: &Device| {
        let sent = device.sent();
        let is_goodbye = |sent: &&(u8, Vec<u8>)| sent.0 == Kind::Disconnect as u8;
        sent.iter().filter(is_goodbye).count()
    };
    assert_eq!(goodbyes(&device), 0);
    device.before_reset();
    assert!(goodbyes(&device) > 0);
    assert!(device.ran().contains(&"axis[0].speed 0".into()));
    assert!(!device.arms.gate().any_held());
}

/// An update failed: the device can restart, and until then its levels are closed. Without a restart it goes on.
#[test]
fn a_device_that_went_down_restarts_or_goes_on() {
    let mut device = Device::connected();
    device.machine.stand_still();
    device.go_down();
    device.ran();
    device
        .ask(HOST_B, |seq| write(seq, FAN_ON, ON))
        .refused(err_seq::HOLD_IN_USE);
    device.ask(HOST_B, |seq| call(seq, RESTART)).ran();
    assert_eq!(device.ran(), ["restart"]);

    device.start();
    device.ran();
    device.ask(HOST_B, |seq| write(seq, FAN_ON, ON)).ran();
    arm(&mut device, HOST_B, AXIS_0, None);
    device.ask(HOST_B, |seq| call(seq, AXIS_0_JOG)).ran();
    assert_eq!(device.ran(), ["fan.on true", "axis[0].jog"]);
}

/// A program is back at another address before its time is over.
#[test]
fn a_program_goes_on_with_its_level_on_a_new_session() {
    const BACK: Host = Host(0, 3);
    let mut device = Device::connected();
    arm(&mut device, HOST_A, AXIS_0, None);
    device.advance(600);
    device.disconnect(HOST_A);
    device.connect(BACK);
    let on = device.ask(BACK, |seq| ping(seq, AXIS_0, A));
    on.done().expect("it is still armed");
    device.advance(999);
    assert!(device.ran().is_empty(), "a lost link is no lost program");
    device.advance(1);
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
}

#[test]
fn no_answer_shows_the_id() {
    let mut device = Device::connected();
    arm(&mut device, HOST_A, LASER, None);
    let other = device.ask(HOST_B, |seq| arm_for(seq, LASER, B, "other", None));
    other.refused(err_seq::HOLD_IN_USE);
    let state = [LASER, &[3]].concat();
    device.ask(VIEWER, |seq| read(seq, &state)).state();
    lose(&mut device, LASER);
    device.ask(VIEWER, |seq| read(seq, &state)).state();
    for (_, message) in device.sent() {
        for id in [A.to_le_bytes(), A.to_be_bytes()] {
            let shows = message.windows(id.len()).any(|bytes| bytes == id);
            assert!(!shows, "{message:?}");
        }
    }
}

#[test]
fn a_chosen_time_stays_within_the_limits_of_the_api() {
    let mut device = Device::connected();
    assert_eq!(arm(&mut device, HOST_A, LASER, None), 1000);
    device.arms.set_time(place(3), Some(Millis::new(100)));
    device.advance(999);
    assert!(device.ran().is_empty(), "as it was granted");
    device.advance(1);
    assert_eq!(device.ran(), ["laser.power 0"]);
    for (chosen, granted) in [(u32::MAX, 1000), (1, 10)] {
        device.arms.set_time(place(3), Some(Millis::new(chosen)));
        assert_eq!(arm(&mut device, HOST_A, LASER, None), granted);
        lose(&mut device, LASER);
    }
}

/// One program is gone: its laser goes off, its fan stays on. The end that stopped something is told.
#[test]
fn of_two_losses_at_once_the_one_that_stops_something_is_told() {
    for order in [[LASER, FAN], [FAN, LASER]] {
        let mut device = Device::connected();
        let choice = WithoutHost::KeepGoing;
        device.arms.set_without_host(place(4), choice);
        for level in order {
            arm(&mut device, HOST_A, level, Some(500));
        }
        device.advance(500);
        assert_eq!(device.ran(), ["laser.power 0"]);
        let last = device.arms.last_end(device.now()).expect("both ended");
        assert_eq!((last.place, last.end.kept), (Some(place(3)), false));
    }
}

/// A request that arrives during the steps waited for the level like any other, also when it is due after them.
#[test]
fn a_timed_request_that_arrives_during_the_steps_is_dropped() {
    let mut device = Device::connected();
    arm(&mut device, HOST_A, MOTOR, None);
    lose(&mut device, MOTOR);
    let on = |at| move |seq| at_time(at, &write(seq, MOTOR_ON, ON));
    let now = device.clock.ms();
    let waiting = [500, 900].map(|due| device.queue(HOST_A, on(now + due)));
    for _ in 0..10 {
        device.advance(100);
    }
    assert_eq!(device.ran(), ["motor.enabled false"]);
    for seq in waiting {
        device.answer(HOST_A, seq).refused(err_seq::HOLD_IN_USE);
    }
    // what comes after the safe values is a new command
    arm(&mut device, HOST_A, MOTOR, None);
    let due = device.clock.ms() + 50;
    let late = device.queue(HOST_A, on(due));
    device.advance(50);
    device.answer(HOST_A, late).ran();
    assert_eq!(device.ran(), ["motor.enabled true"]);
}

/// What a lost program still sends into its open sink is not taken, also when the next one has the level.
#[test]
fn a_late_item_of_a_sink_is_not_taken() {
    let mut device = Device::connected();
    arm(&mut device, HOST_A, AXIS_0, None);
    let open = |seq| {
        let kind = RequestKind::StreamOpen {
            resume: Some(StreamCursor {
                session: UVlq32(1),
                pos: UVlq64(0),
            }),
            max_age: None,
            raw: false,
            args: TailBytes(&[]),
        };
        of_kind(seq, AXIS_0_PLAN, kind)
    };
    let item = |device: &mut Device, pos, data: &[u8]| {
        let write = RequestKind::sink_write(1, pos, data);
        device.queue(HOST_A, |_| of_kind(0, AXIS_0_PLAN, write));
        device.run();
    };
    device.ask(HOST_A, open).ran();
    item(&mut device, 0, &[5]);
    assert_eq!(device.ran(), ["axis[0].plan Open", "axis[0].plan [5]"]);
    lose(&mut device, AXIS_0);
    assert_eq!(device.ran(), ["axis[0].speed 0"]);
    item(&mut device, 1, &[6]);
    arm(&mut device, HOST_B, AXIS_0, None);
    item(&mut device, 1, &[6]);
    assert!(device.ran().is_empty());
}
