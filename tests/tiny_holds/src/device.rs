//! A device with two servers on one table of holds, on a clock set by hand. Hosts put whole messages into a queue.

use crate::machine::{Machine, MachineHolds, PLACES};
use crate::requests::{Answer, EPOCH_MS, setup};
use crate::shape::{Outcome, Shape};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use wire_weaver::Priority;
use wire_weaver::lifecycle::Instant;
use ww_client_server::hold::HoldOp;
use ww_client_server::timed::{AtQueue, SharedTime};
use ww_device::timed::{NoTimed, Timed};
use ww_device::tiny_holds::WithTinyHolds;
use ww_device::waiting::{RequestQueue, Waiting};
use ww_device::ww_link::can::CanNodeId;
use ww_device::ww_link::{Kind, Message};
use ww_device::{Clock, LinkConfig, LinkEvent, MessageRx, MessageTx, Server};
use ww_si::origins::UnixMicros;

/// How long the medium of these tests waits for a host before a write fails: the condition of the small engine.
pub const SEND_MS: u64 = 250;

/// What is between the hosts and a server: whole messages, each with its host.
#[derive(Default)]
pub struct Wire {
    up: bool,
    /// No host reads any more: a write waits until [SEND_MS] are over
    pub stuck: bool,
    to_device: VecDeque<(u8, u8, Vec<u8>)>,
    to_hosts: Vec<(u8, u8, Vec<u8>)>,
}

type SharedWire = Rc<RefCell<Wire>>;

pub struct Rx {
    wire: SharedWire,
    current: Option<(u8, u8, Vec<u8>)>,
}

impl MessageRx for Rx {
    type Error = ();
    type Key = CanNodeId;

    async fn wait_message(&mut self) -> Result<(), ()> {
        if !self.wire.borrow().up {
            return Err(());
        }
        if self.current.is_none() {
            self.current = self.wire.borrow_mut().to_device.pop_front();
        }
        if self.current.is_none() {
            std::future::pending::<()>().await;
        }
        Ok(())
    }

    fn message(&self) -> Option<(CanNodeId, u8, &[u8])> {
        let (key, kind, bytes) = self.current.as_ref()?;
        Some((CanNodeId::new(*key)?, *kind, bytes))
    }

    fn consume(&mut self) {
        self.current = None;
    }

    async fn wait_connected(&mut self) {
        if !self.wire.borrow().up {
            std::future::pending::<()>().await;
        }
    }

    fn reset(&mut self) {
        self.current = None;
    }

    fn max_message_len(&self) -> usize {
        256
    }
}

pub struct Tx {
    wire: SharedWire,
    clock: HandClock,
    to: u8,
}

impl MessageTx for Tx {
    type Error = ();
    type Key = CanNodeId;
    type PeerState = ();

    async fn write_message(&mut self, kind: u8, _: Priority, message: &[u8]) -> Result<(), ()> {
        let end = self.clock.ms() + SEND_MS;
        std::future::poll_fn(|_| match self.wire.borrow().stuck {
            true if self.clock.ms() >= end => Poll::Ready(Err(())),
            true => Poll::Pending,
            false => Poll::Ready(Ok(())),
        })
        .await?;
        let message = (self.to, kind, message.to_vec());
        self.wire.borrow_mut().to_hosts.push(message);
        Ok(())
    }

    async fn flush(&mut self) -> Result<(), ()> {
        Ok(())
    }

    fn reset(&mut self) {}

    fn switch_to(&mut self, to: CanNodeId, state: ()) {
        self.to = to.get();
        state
    }
}

/// A clock the test moves.
#[derive(Clone)]
pub struct HandClock(Rc<Cell<u64>>);

impl HandClock {
    pub fn new() -> Self {
        HandClock(Rc::new(Cell::new(1_000)))
    }

    pub fn advance(&self, ms: u64) {
        self.0.set(self.0.get() + ms);
    }

    pub fn ms(&self) -> u64 {
        self.0.get()
    }
}

impl Clock for HandClock {
    fn now(&self) -> Instant {
        Instant::from_millis(self.ms())
    }

    async fn wait_until(&self, at: Instant) {
        std::future::poll_fn(|_| {
            if self.now() < at {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
    }
}

/// Runs a future to its end, a millisecond between its polls.
fn finish<F: Future>(future: F, clock: &HandClock) -> F::Output {
    let mut future = pin!(future);
    for _ in 0..10_000 {
        if let Poll::Ready(out) = poll(future.as_mut()) {
            return out;
        }
        clock.advance(1);
    }
    panic!("it never ends");
}

fn poll<F: Future>(future: std::pin::Pin<&mut F>) -> Poll<F::Output> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

pub fn leak<T>(value: T) -> &'static mut T {
    Box::leak(Box::new(value))
}

pub fn config<S: Shape>() -> LinkConfig<'static> {
    let mut config = LinkConfig::new(
        S::API,
        S::WIRE,
        S::Async::api_hash(),
        Default::default(),
        ww_client_server::COMPACT_VERSION,
    );
    // so that only the holds have timers a test runs into
    config.ping_interval = std::time::Duration::from_secs(1000);
    config.peer_timeout = std::time::Duration::from_secs(3000);
    config
}

type Shared = Box<dyn Fn() -> SharedTime>;
type Queues = Waiting<'static, Timed<'static, Shared, 4, 256>, 8, 512>;
type TestServer<A> = Server<'static, Tx, Rx, HandClock, (), 2, WithTinyHolds<Queues, PLACES, A>>;

fn server<S: Shape>(
    wire: &SharedWire,
    clock: &HandClock,
    holds: &'static MachineHolds,
) -> TestServer<S::Asks> {
    let tx = Tx {
        wire: wire.clone(),
        clock: clock.clone(),
        to: 0,
    };
    let rx = Rx {
        wire: wire.clone(),
        current: None,
    };
    let time = clock.clone();
    let shared: Shared =
        Box::new(move || SharedTime::Locked(UnixMicros::from_raw((EPOCH_MS + time.ms()) * 1000)));
    let (scratch, events) = (leak([0; 512]), leak([0; 512]));
    let server: Server<'static, Tx, Rx, HandClock, (), 2, NoTimed> =
        Server::new(config::<S>(), tx, rx, clock.clone(), scratch, events).with_sessions::<2>();
    server
        .with_timed(leak(AtQueue::<4, 256>::new()), shared)
        .with_waiting(leak(RequestQueue::<8, 512>::new()))
        .with_tiny_engine(holds)
}

/// Which of the device's servers, and which host on its medium.
#[derive(Clone, Copy)]
pub struct Host(pub usize, pub u8);

pub struct Device<S: Shape> {
    servers: [TestServer<S::Asks>; 2],
    pub wires: [SharedWire; 2],
    pub machine: S::Async,
    pub holds: &'static MachineHolds,
    pub clock: HandClock,
    seq: u32,
}

impl<S: Shape> Device<S> {
    /// A device out of reset, its outputs at their start values and both media up.
    pub fn new() -> Self {
        let mut device = Self::before_start();
        device.start();
        for wire in &device.wires {
            wire.borrow_mut().up = true;
        }
        device.run();
        device.machine.ran();
        device
    }

    pub fn before_start() -> Self {
        let holds: &'static MachineHolds = leak(MachineHolds::new(S::Async::NESTED));
        let (wires, clock) = (<[SharedWire; 2]>::default(), HandClock::new());
        Device {
            servers: [
                server::<S>(&wires[0], &clock, holds),
                server::<S>(&wires[1], &clock, holds),
            ],
            wires,
            machine: S::Async::new(holds),
            holds,
            clock,
            seq: 0,
        }
    }

    pub fn start(&mut self) {
        use wire_weaver::lifecycle::{ResetCause, Start};
        let start = Start {
            cause: ResetCause::Software,
            was_held: true,
        };
        let [server, _] = &mut self.servers;
        finish(
            server.on_device_start(start, &mut self.machine),
            &self.clock,
        );
    }

    pub fn go_down(&mut self) {
        let [server, _] = &mut self.servers;
        let why = wire_weaver::lifecycle::GoingDown::Reboot;
        finish(server.on_going_down(why, &mut self.machine), &self.clock);
    }

    /// Handles everything that is ready now, on both servers in turn.
    pub fn run(&mut self) -> Vec<LinkEvent> {
        let mut events = vec![];
        for _ in 0..10_000 {
            let mut was_ready = false;
            for server in &mut self.servers {
                let Poll::Ready(ready) = poll(pin!(server.wait())) else {
                    continue;
                };
                was_ready = true;
                let event = finish(server.handle(ready, &mut self.machine), &self.clock);
                events.extend(event.map(|event| event.event));
            }
            if !was_ready {
                return events;
            }
        }
        panic!("the device is never done");
    }

    pub fn advance(&mut self, ms: u64) {
        self.clock.advance(ms);
        self.run();
    }

    fn push(&self, Host(server, host): Host, message: &Message<'_>) {
        let mut buf = [0; 512];
        let (kind, payload) = message.encode(&mut buf).unwrap();
        let message = (host, kind, payload.to_vec());
        self.wires[server].borrow_mut().to_device.push_back(message);
    }

    /// Puts the request that `request` makes of its seq behind what waits for the device.
    pub fn queue(&mut self, host: Host, request: impl FnOnce(u32) -> Vec<u8>) -> u32 {
        self.seq += 1;
        let bytes = &request(self.seq);
        self.push(host, &Message::Data { channel: 0, bytes });
        self.seq
    }

    pub fn connect(&mut self, host: Host) {
        for message in setup::<S>(host.1) {
            self.push(host, &message);
        }
        assert!(self.run().contains(&LinkEvent::Up));
    }

    /// Sends a request, and returns the answer to it.
    #[track_caller]
    pub fn ask(&mut self, host: Host, request: impl FnOnce(u32) -> Vec<u8>) -> Answer {
        let seq = self.queue(host, request);
        self.run();
        self.answer(host, seq)
    }

    #[track_caller]
    pub fn hold(&mut self, host: Host, level: &[u32], op: &HoldOp<'_>) -> Outcome {
        let seq = self.queue(host, |seq| S::hold(seq, level, op));
        self.run();
        self.outcome(host, seq, level, op)
    }

    /// What the program learns from the answer to its `op`.
    #[track_caller]
    pub fn outcome(&mut self, host: Host, seq: u32, level: &[u32], op: &HoldOp<'_>) -> Outcome {
        let answer = self.answer(host, seq);
        let state = S::state(0, level)
            .map(|_| self.ask(host, |seq| S::state(seq, level).expect("as before")));
        S::outcome(op, answer, state)
    }

    #[track_caller]
    pub fn answer(&self, Host(server, host): Host, seq: u32) -> Answer {
        let wire = self.wires[server].borrow();
        let mut events = wire.to_hosts.iter().rev();
        let answer = events.find_map(|(to, kind, bytes)| {
            let is_event = *to == host && *kind == Kind::Data2 as u8;
            is_event.then(|| Answer::read(bytes, seq))?
        });
        answer.expect("an answer")
    }

    /// What the handlers did since the last call.
    pub fn ran(&self) -> Vec<String> {
        self.machine.ran()
    }
}
