//! An API with safe values and without the trait `ww_arming::Arming`: nobody can arm its levels, and the table still
//! writes the values when the device starts and goes down.

use crate::generated_server::{Machine, api_impl};
use std::cell::Cell;
use wire_weaver::lifecycle::{GoingDown, ResetCause, Start};
use ww_device::arming::Arms;
use ww_device::blocking::{PacketSink, Server};
use ww_device::ww_link::UsbFraming;
use ww_device::{Instant, LinkConfig};

/// No medium: nothing is sent while the link is down.
struct NoMedium;

impl PacketSink for NoMedium {
    type Error = ();
    type Framing = UsbFraming;

    fn write_packet(&mut self, _packet: &[u8]) -> Result<(), ()> {
        Err(())
    }
}

#[test]
fn safe_values_need_no_trait_to_arm() {
    let arms: &'static Arms<{ api_impl::PLACES }> =
        Box::leak(Box::new(Arms::new(&api_impl::ARMING)));
    let config = LinkConfig::new(
        lifecycle_api::MACHINE_FULL_GID,
        lifecycle_api::MACHINE_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let (mut frame, mut rx) = ([0; 64], [0; 576]);
    let (mut scratch, mut events) = ([0; 512], [0; 512]);
    let mut server = Server::new(
        config,
        NoMedium,
        &mut frame,
        &mut rx,
        &mut scratch,
        &mut events,
    )
    .with_arming(arms);
    let mut machine = Machine::with_gate(arms.gate());
    let start = Start {
        cause: ResetCause::PowerOn,
        was_held: false,
    };
    server.on_device_start(Instant::from_millis(0), start, &mut machine);
    let started = ["motor.enabled false", "axis[0].speed 0", "axis[1].speed 0"];
    assert_eq!(machine.ran(), started);

    machine.ramp.speed = 10;
    let now = Cell::new(Instant::from_millis(1));
    let clock = || {
        now.set(now.get() + std::time::Duration::from_millis(1));
        now.get()
    };
    server.on_going_down(GoingDown::Reboot, clock, &mut machine);
    assert_eq!(machine.ramp.speed, 0, "its steps ran");
    let mut ran = machine.ran();
    ran.sort();
    let mut stopped = started.map(String::from).to_vec();
    stopped.push("laser.power 0".into());
    stopped.sort();
    assert_eq!(ran, stopped);
}
