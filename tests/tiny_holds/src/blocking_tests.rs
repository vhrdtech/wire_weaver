//! The small engine on the blocking server, in the order its loop asks for: what arrived, then `poll_timed`.

use crate::device::{HandClock, config, leak};
use crate::machine::{BlockingMachine, MachineHolds, async_impl, blocking_impl};
use crate::requests::*;
use std::cell::RefCell;
use std::rc::Rc;
use wire_weaver::lifecycle::Instant;
use ww_client_server::hold::HoldOp;
use ww_device::blocking::{PacketSink, Server};
use ww_device::timed::NoTimed;
use ww_device::tiny_holds::WithTinyHolds;
use ww_device::ww_link::{Message, UsbFraming};

const _: () = assert!(async_impl::PLACES == blocking_impl::PLACES);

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

struct Device {
    server: Server<'static, Sink, (), WithTinyHolds<NoTimed, { blocking_impl::PLACES }>>,
    machine: BlockingMachine,
    holds: &'static MachineHolds,
    sink: Sink,
    clock: HandClock,
}

impl Device {
    fn new() -> Self {
        let holds: &'static MachineHolds = leak(MachineHolds::new(blocking_impl::NESTED));
        let (sink, clock) = (Sink::default(), HandClock::new());
        let server = Server::new(
            config(),
            sink.clone(),
            leak([0; 64]),
            leak([0; 576]),
            leak([0; 512]),
            leak([0; 512]),
        );
        let mut device = Device {
            server: server.with_tiny_holds(holds),
            machine: BlockingMachine::new(holds),
            holds,
            sink,
            clock,
        };
        device.server.on_transport_up(device.now());
        for message in setup(1) {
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
        self.send(&hold(1, at, op));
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

#[test]
fn a_killed_program_leaves_its_level_safe() {
    let mut device = Device::new();
    device.hold(AXIS_0, &take(A, "bench"));
    assert!(device.holds.gate().any_held());
    device.send(&call(2, AXIS_0_JOG));
    device.send(&write(3, AXIS_0_SPEED, 80));
    device.send(&call(4, RESTART));
    assert_eq!(device.machine.ran(), ["axis[0].jog"]);
    device.advance(999);
    assert!(device.machine.ran().is_empty());
    device.advance(1);
    assert_eq!(device.machine.ran(), ["axis[0].speed 0"]);
    device.send(&call(5, AXIS_0_JOG));
    device.send(&call(6, RESTART));
    assert_eq!(device.machine.ran(), ["restart"]);
}

#[test]
fn a_ping_that_arrived_counts() {
    let mut device = Device::new();
    device.hold(LASER, &take(A, "bench"));
    device.clock.advance(1500);
    device.send(&call(2, AXIS_0_JOG));
    device.hold(LASER, &feed(A));
    device.advance(999);
    assert!(device.machine.ran().is_empty());
    device.advance(1);
    assert_eq!(device.machine.ran(), ["laser.power 0"]);
}

#[test]
fn a_host_that_no_longer_reads_changes_nothing() {
    let mut device = Device::new();
    device.hold(MOTOR, &take(A, "bench"));
    device.sink.0.borrow_mut().0 = true;
    device.hold(MOTOR, &feed(A));
    device.advance(500);
    assert!(!device.server.is_transport_up());
    device.advance(100);
    assert_eq!(device.machine.ran(), ["motor.enabled false"]);
}

#[test]
fn an_ended_hold_is_told_to_its_program() {
    let mut device = Device::new();
    device.hold(LASER, &take(A, "bench"));
    device.advance(1000);
    device.sink.0.borrow_mut().1.clear();
    device.hold(LASER, &feed(A));
    device.advance(100);
    assert!(!device.sink.0.borrow().1.is_empty());
}
