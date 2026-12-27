//! The small engine on the blocking server, in the order its loop asks for: what arrived, then `poll_timed`.

use crate::device::{HandClock, config, leak};
use crate::machine::{Machine, MachineHolds, PLACES};
use crate::requests::*;
use crate::shape::{Arms, Holds, Shape};
use std::cell::RefCell;
use std::rc::Rc;
use wire_weaver::lifecycle::Instant;
use ww_client_server::hold::HoldOp;
use ww_device::blocking::{PacketSink, Server};
use ww_device::timed::NoTimed;
use ww_device::tiny_holds::WithTinyHolds;
use ww_device::ww_link::{Message, UsbFraming};

/// What a write of the device put on the medium, `Err` once the host no longer reads.
#[derive(Clone, Default)]
struct Sink(Rc<RefCell<(bool, Vec<u8>)>>);

impl PacketSink for Sink {
    type Error = ();
    type Framing = UsbFraming;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
        let (is_stuck, sent) = &mut *self.0.borrow_mut();
        sent.extend(packet);
        if *is_stuck { Err(()) } else { Ok(()) }
    }
}

struct Device<S: Shape> {
    server: Server<'static, Sink, (), WithTinyHolds<NoTimed, PLACES, S::Asks>>,
    machine: S::Blocking,
    holds: &'static MachineHolds,
    sink: Sink,
    clock: HandClock,
}

impl<S: Shape> Device<S> {
    fn new() -> Self {
        let holds: &'static MachineHolds = leak(MachineHolds::new(S::Blocking::NESTED));
        let (sink, clock) = (Sink::default(), HandClock::new());
        let server = Server::new(
            config::<S>(),
            sink.clone(),
            leak([0; 64]),
            leak([0; 576]),
            leak([0; 512]),
            leak([0; 512]),
        );
        let mut device = Device {
            server: server.with_tiny_engine(holds),
            machine: S::Blocking::new(holds),
            holds,
            sink,
            clock,
        };
        device.server.on_transport_up(device.now());
        for message in setup::<S>(1) {
            device.push(&message);
        }
        assert!(device.server.is_up());
        device
    }

    fn now(&self) -> Instant {
        Instant::from_millis(self.clock.ms())
    }

    fn push(&mut self, message: &Message<'_>) {
        let mut buf = [0; 512];
        let (kind, payload) = message.encode(&mut buf).unwrap();
        let now = self.now();
        self.server
            .on_message(now, kind, payload, &mut self.machine);
    }

    fn send(&mut self, bytes: &[u8]) {
        self.push(&Message::Data { channel: 0, bytes });
    }

    fn hold(&mut self, at: &[u32], op: &HoldOp<'_>) {
        self.send(&S::hold(1, at, op));
    }

    /// The device's loop comes round after `ms`, with nothing received.
    fn advance(&mut self, ms: u64) {
        self.clock.advance(ms);
        let now = self.now();
        while self.server.timed_timeout().is_some_and(|at| at <= now) {
            self.server.poll_timed(now, &mut self.machine);
        }
        self.server.poll(now);
    }
}

fn a_killed_program_leaves_its_level_safe<S: Shape>() {
    let mut device = Device::<S>::new();
    device.hold(AXIS_0, &take(A, "bench"));
    assert!(device.holds.gate().any_held());
    device.send(&call::<S>(2, AXIS_0_JOG));
    device.send(&write::<S>(3, AXIS_0_SPEED, 80));
    device.send(&call::<S>(4, RESTART));
    assert_eq!(device.machine.ran(), ["axis[0].jog"]);
    device.advance(999);
    assert!(device.machine.ran().is_empty());
    device.advance(1);
    assert_eq!(device.machine.ran(), ["axis[0].speed 0"]);
    device.send(&call::<S>(5, AXIS_0_JOG));
    device.send(&call::<S>(6, RESTART));
    assert_eq!(device.machine.ran(), ["restart"]);
}

fn a_ping_that_arrived_counts<S: Shape>() {
    let mut device = Device::<S>::new();
    device.hold(LASER, &take(A, "bench"));
    device.clock.advance(1500);
    device.send(&call::<S>(2, AXIS_0_JOG));
    device.hold(LASER, &feed(A));
    device.advance(999);
    assert!(device.machine.ran().is_empty());
    device.advance(1);
    assert_eq!(device.machine.ran(), ["laser.power 0"]);
}

fn a_host_that_no_longer_reads_changes_nothing<S: Shape>() {
    let mut device = Device::<S>::new();
    device.hold(MOTOR, &take(A, "bench"));
    device.sink.0.borrow_mut().0 = true;
    device.hold(MOTOR, &feed(A));
    device.advance(500);
    assert!(!device.server.is_transport_up());
    device.advance(100);
    assert_eq!(device.machine.ran(), ["motor.enabled false"]);
}

fn an_ended_hold_is_told_to_its_program<S: Shape>() {
    let mut device = Device::<S>::new();
    device.hold(LASER, &take(A, "bench"));
    device.advance(1000);
    device.sink.0.borrow_mut().1.clear();
    device.hold(LASER, &feed(A));
    device.advance(100);
    assert!(!device.sink.0.borrow().1.is_empty());
}

/// The cases both shapes have to pass.
macro_rules! both {
    ($($name:ident,)*) => {
        mod holds {
            $(#[test]
            fn $name() {
                super::$name::<super::Holds>();
            })*
        }
        mod arms {
            $(#[test]
            fn $name() {
                super::$name::<super::Arms>();
            })*
        }
    };
}

both! {
    a_killed_program_leaves_its_level_safe,
    a_ping_that_arrived_counts,
    a_host_that_no_longer_reads_changes_nothing,
    an_ended_hold_is_told_to_its_program,
}
