//! Armed levels on the blocking server, in the order its loop asks for: what arrived, then `poll_timed`.

use crate::device::{HandClock, SEND_MS, config, leak};
use crate::machine::{BlockingMachine, Machine, MachineArms, PLACES};
use crate::requests::*;
use std::cell::RefCell;
use std::rc::Rc;
use wire_weaver::lifecycle::{GoingDown, Instant, ResetCause, Start};
use ww_client_server::timed::{AtQueue, SharedTime};
use ww_device::arming::WithArms;
use ww_device::blocking::{LimitWait, PacketSink, Server};
use ww_device::timed::{NoTimed, Timed, TimedRequests};
use ww_device::ww_link::{Message, UsbFraming};
use ww_si::origins::UnixMicros;

/// The medium of a device.
struct Wire {
    sent: Vec<u8>,
    /// The host no longer reads: a write fails, at the limit when there is one
    is_stuck: bool,
    /// When the driver has to give up a write
    until: Option<Instant>,
    clock: HandClock,
}

#[derive(Clone)]
struct Sink(Rc<RefCell<Wire>>);

impl PacketSink for Sink {
    type Error = ();
    type Framing = UsbFraming;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
        let mut wire = self.0.borrow_mut();
        wire.sent.extend(packet);
        if !wire.is_stuck {
            return Ok(());
        }
        if let Some(until) = wire.until {
            let now = wire.clock.ms();
            wire.clock
                .advance((until.as_micros() / 1000).saturating_sub(now));
        }
        Err(())
    }
}

impl LimitWait for Sink {
    fn limit_wait(&mut self, until: Option<Instant>) {
        self.0.borrow_mut().until = until;
    }

    fn now(&self) -> Option<Instant> {
        Some(Instant::from_millis(self.0.borrow().clock.ms()))
    }
}

type Plain = Server<'static, Sink>;
type Shared = Box<dyn Fn() -> SharedTime>;

struct Device<Q: TimedRequests = NoTimed> {
    server: Server<'static, Sink, (), WithArms<Q, PLACES>>,
    machine: BlockingMachine,
    arms: &'static MachineArms,
    sink: Sink,
    clock: HandClock,
}

impl Device {
    fn new() -> Self {
        Self::build(|server, _| server)
    }
}

impl Device<Timed<'static, Shared, 4, 256>> {
    /// With a queue for requests at a shared time.
    fn with_timed() -> Self {
        Self::build(|server, clock| {
            let time = move || UnixMicros::from_raw((EPOCH_MS + clock.ms()) * 1000);
            let shared: Shared = Box::new(move || SharedTime::Locked(time()));
            server.with_timed(leak(AtQueue::new()), shared)
        })
    }
}

impl<Q: TimedRequests> Device<Q> {
    fn build(queue: impl FnOnce(Plain, HandClock) -> Server<'static, Sink, (), Q>) -> Self {
        let arms: &'static MachineArms = leak(MachineArms::new(BlockingMachine::TABLE));
        let clock = HandClock::new();
        let sink = Sink(Rc::new(RefCell::new(Wire {
            sent: vec![],
            is_stuck: false,
            until: None,
            clock: clock.clone(),
        })));
        let server = Server::new(
            config(),
            sink.clone(),
            leak([0; 64]),
            leak([0; 576]),
            leak([0; 512]),
            leak([0; 512]),
        );
        let mut device = Device {
            server: queue(server, clock.clone()).with_arming(arms),
            machine: BlockingMachine::new(arms),
            arms,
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

    fn arm(&mut self, level: &[u32]) {
        self.send(&arm_for(1, level, A, "bench", None));
    }

    fn ping(&mut self, level: &[u32]) {
        self.send(&ping(1, level, A));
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
    device.arm(AXIS_0);
    assert!(device.arms.gate().any_held());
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

/// The lock of the machine (CBUS-26) refuses its restart, never a stop.
#[test]
fn a_locked_machine_stops() {
    let mut device = Device::new();
    device.machine.lock();
    device.send(&call(2, RESTART));
    assert!(device.machine.ran().is_empty());
    device.arm(AXIS_0);
    device.send(&call(3, AXIS_0_JOG));
    device.send(&disarm(4, AXIS_0, A, ww_arming::End::Closed));
    assert_eq!(device.machine.ran(), ["axis[0].jog", "axis[0].speed 0"]);
    device.arm(LASER);
    device.advance(1000);
    assert_eq!(device.machine.ran(), ["laser.power 0"]);
}

#[test]
fn a_ping_that_arrived_counts() {
    let mut device = Device::new();
    device.arm(LASER);
    device.clock.advance(1500);
    device.send(&call(2, AXIS_0_JOG));
    device.ping(LASER);
    device.advance(999);
    assert!(device.machine.ran().is_empty());
    device.advance(1);
    assert_eq!(device.machine.ran(), ["laser.power 0"]);
}

/// A ping needs no dispatcher, but what is due runs with it: a loop that is busy with packets comes to the rest late.
#[test]
fn a_ping_also_goes_on_with_a_level_that_acts() {
    let mut device = Device::new();
    device.arm(MOTOR);
    device.arm(LASER);
    device.advance(500);
    device.ping(LASER);
    assert!(device.machine.ran().is_empty(), "the motor ramps down");
    device.clock.advance(800);
    device.ping(LASER);
    assert_eq!(device.machine.ran(), ["motor.enabled false"]);
}

#[test]
fn a_ping_also_runs_a_request_whose_time_came() {
    let mut device = Device::with_timed();
    device.arm(AXIS_0);
    device.send(&call_at(2, device.clock.ms() + 400, AXIS_0_JOG));
    device.clock.advance(399);
    device.ping(AXIS_0);
    assert!(device.machine.ran().is_empty());
    device.clock.advance(1);
    device.ping(AXIS_0);
    assert_eq!(device.machine.ran(), ["axis[0].jog"]);
}

#[test]
fn a_host_that_no_longer_reads_changes_nothing() {
    let mut device = Device::new();
    device.arm(MOTOR);
    device.sink.0.borrow_mut().is_stuck = true;
    device.ping(MOTOR);
    device.advance(500);
    assert!(!device.server.is_transport_up());
    device.advance(800);
    assert_eq!(device.machine.ran(), ["motor.enabled false"]);
}

#[test]
fn an_ended_arming_is_told_to_its_program() {
    let mut device = Device::new();
    device.arm(LASER);
    device.advance(1000);
    device.sink.0.borrow_mut().sent.clear();
    device.ping(LASER);
    device.advance(100);
    assert!(!device.sink.0.borrow().sent.is_empty());
}

#[test]
fn a_limit_on_a_send_reaches_the_driver() {
    let mut device = Device::new();
    let limit = std::time::Duration::from_millis(SEND_MS);
    device.server = device.server.with_send_limit(limit);
    device.arm(LASER);
    let start = device.clock.ms();
    device.sink.0.borrow_mut().is_stuck = true;
    device.clock.advance(999);
    // its answer is given up after the limit, the ping counts all the same
    device.ping(LASER);
    device.advance(0);
    assert!(device.clock.ms() - start <= 999 + SEND_MS);
    assert!(!device.server.is_transport_up());
    device.advance(1000);
    assert_eq!(device.machine.ran(), ["laser.power 0"]);
}

/// Before the medium is up, and closed from the end of a device on until it starts again.
#[test]
fn a_blocking_server_starts_and_goes_down() {
    let mut device = Device::with_timed();
    let start = Start {
        cause: ResetCause::PowerOn,
        was_held: false,
    };
    let now = device.now();
    device
        .server
        .on_device_start(now, start, &mut device.machine);
    let mut ran = device.machine.ran();
    ran.sort();
    let all = [
        "axis[0].speed 0",
        "axis[1].speed 0",
        "fan.on false",
        "motor.enabled false",
    ];
    assert_eq!(ran, all);

    device.arm(MOTOR);
    // due between two steps of the motor
    device.send(&at_time(device.clock.ms() + 20, &write(2, AXIS_0_LAMP, ON)));
    let clock = device.clock.clone();
    let before = clock.ms();
    let ticks = || {
        clock.advance(1);
        Instant::from_millis(clock.ms())
    };
    device
        .server
        .on_going_down(GoingDown::Reboot, ticks, &mut device.machine);
    let took = clock.ms() - before;
    assert!((800..=810).contains(&took), "{took} ms: the motor's limit");
    let ran = device.machine.ran();
    assert!(ran.contains(&"motor.enabled false".into()), "{ran:?}");
    let runs_else = ran.iter().any(|line| line.contains("lamp"));
    assert!(!runs_else, "nothing else runs between the steps: {ran:?}");

    device.send(&write(3, FAN_ON, ON));
    assert!(!device.machine.ran().contains(&"fan.on true".into()));
    device.send(&call(4, RESTART));
    assert!(device.machine.ran().contains(&"restart".into()));
}

/// Of a server that leaves the property `state` out.
#[test]
fn the_state_left_out_is_not_there() {
    let mut device = Device::new();
    device.sink.0.borrow_mut().sent.clear();
    device.send(&read(1, &[LASER, &[3]].concat()));
    device.advance(100);
    assert!(!device.sink.0.borrow().sent.is_empty(), "an answer");
    assert!(device.machine.ran().is_empty());
}

// --8<-- [start:table]
use crate::machine::blocking_impl;
use ww_device::arming::Arms;

static ARMS: Arms<{ blocking_impl::PLACES }> = Arms::new(&blocking_impl::ARMING);
// --8<-- [end:table]

#[test]
fn a_table_is_made_at_build_time() {
    assert!(!ARMS.gate().any_held());
}
