//! A locked machine (CBUS-26) still arms, drives and stops: the lock never refuses a stop.

use crate::device::{Device, HOST_A, HOST_B, Host, VIEWER};
use crate::machine::Machine;
use crate::requests::*;
use ww_arming::End;
use ww_client_server::err_seq;

fn arm(device: &mut Device, host: Host, level: &[u32], id: u64) {
    let answer = device.ask(host, |seq| arm_for(seq, level, id, "bench", None));
    answer.granted();
}

fn locked() -> Device {
    let mut device = Device::connected();
    device.machine.lock();
    device
}

#[test]
fn a_locked_machine_refuses_what_it_should() {
    let mut device = locked();
    let restart = device.ask(HOST_A, |seq| call(seq, RESTART));
    let why = restart.refused(err_seq::REQUEST_DENIED);
    assert!(why.contains("Denied"), "{why}");
    // nobody knows what an API in a slot does
    arm(&mut device, HOST_A, LASER, A);
    device
        .ask(HOST_A, |seq| call(seq, LASER_HEAD))
        .refused(err_seq::REQUEST_DENIED);
    assert!(device.ran().is_empty());

    // the same request reaches the slot of an open machine
    let mut device = Device::connected();
    arm(&mut device, HOST_A, LASER, A);
    device.queue(HOST_A, |seq| call(seq, LASER_HEAD));
    device.run();
    assert_eq!(device.ran(), ["laser.head"]);
}

#[test]
fn a_locked_machine_is_armed_driven_and_disarmed() {
    let mut device = locked();
    arm(&mut device, HOST_A, AXIS_0, A);
    device.ask(HOST_A, |seq| call(seq, AXIS_0_JOG)).ran();
    let pinged = device.ask(HOST_A, |seq| ping(seq, AXIS_0, A));
    pinged.done().expect("armed");
    let ended = device.ask(HOST_A, |seq| disarm(seq, AXIS_0, A, End::Closed));
    ended.done().expect("a stop is never refused");
    assert_eq!(device.ran(), ["axis[0].jog", "axis[0].speed 0"]);
}

/// The device's own steps and safe values run too, whatever brings them on.
#[test]
fn a_locked_machine_stops_by_itself() {
    let mut device = locked();
    arm(&mut device, HOST_A, AXIS_0, A);
    arm(&mut device, HOST_A, LASER, A);
    device.advance(1000);
    let mut ran = device.ran();
    ran.sort();
    assert_eq!(ran, ["axis[0].speed 0", "laser.power 0"], "a lost program");

    device.machine.stand_still();
    arm(&mut device, HOST_B, MOTOR, B);
    device.go_down();
    assert!(device.ran().contains(&"motor.enabled false".to_string()));
}

/// A write that switches something off is daily control, for a program that armed nothing as well.
#[test]
fn a_locked_machine_is_switched_off_by_anybody() {
    let mut device = locked();
    device.ask(VIEWER, |seq| write(seq, FAN_ON, 0)).ran();
    assert_eq!(device.ran(), ["fan.on false"]);
}
