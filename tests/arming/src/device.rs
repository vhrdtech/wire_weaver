//! A device with two servers on one table of armed levels, on a clock set by hand. Hosts put whole messages into a queue.

use crate::machine::{AsyncMachine, Machine, MachineArms, PLACES};
use crate::requests::{Answer, EPOCH_MS, setup};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use wire_weaver::Priority;
use wire_weaver::lifecycle::Instant;
use ww_client_server::timed::{AtQueue, SharedTime};
use ww_device::arming::WithArms;
use ww_device::timed::{NoTimed, Timed};
use ww_device::waiting::{RequestQueue, Waiting};
use ww_device::ww_link::can::CanNodeId;
use ww_device::ww_link::{Kind, Message};
use ww_device::{Clock, LinkConfig, LinkEvent, MessageRx, MessageTx, Server};
use ww_si::origins::UnixMicros;

/// How long the medium of these tests waits for a host before a write fails: the condition of the engine.
pub const SEND_MS: u64 = 250;

/// What is between the hosts and a server: whole messages, each with its host.
#[derive(Default)]
pub struct Wire {
    up: bool,
    /// No host reads any more: a write waits until [SEND_MS] are over
    pub stuck: bool,
    /// Such a write never ends by itself
    pub waits_forever: bool,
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
        std::future::poll_fn(|_| {
            let wire = self.wire.borrow();
            match wire.stuck {
                true if self.clock.ms() >= end && !wire.waits_forever => Poll::Ready(Err(())),
                true => Poll::Pending,
                false => Poll::Ready(Ok(())),
            }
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

pub fn config() -> LinkConfig<'static> {
    let mut config = LinkConfig::new(
        arming_api::MACHINE_FULL_GID,
        arming_api::MACHINE_WIRE_VERSION,
        AsyncMachine::api_hash(),
        Default::default(),
        ww_client_server::COMPACT_VERSION,
    );
    // so that only the armed levels have timers a test runs into
    config.ping_interval = std::time::Duration::from_secs(1000);
    config.peer_timeout = std::time::Duration::from_secs(3000);
    config
}

type Shared = Box<dyn Fn() -> SharedTime>;
type Queues = Waiting<'static, Timed<'static, Shared, 4, 256>, 8, 512>;
type TestServer = Server<'static, Tx, Rx, HandClock, (), 2, WithArms<Queues, PLACES>>;

fn server(wire: &SharedWire, clock: &HandClock, arms: &'static MachineArms) -> TestServer {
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
        Server::new(config(), tx, rx, clock.clone(), scratch, events).with_sessions::<2>();
    server
        .with_timed(leak(AtQueue::<4, 256>::new()), shared)
        .with_waiting(leak(RequestQueue::<8, 512>::new()))
        .with_arming(arms)
}

/// Which of the device's servers, and which host on its medium.
#[derive(Clone, Copy)]
pub struct Host(pub usize, pub u8);

/// Program A on one medium, B on the other one, a viewer beside A.
pub const HOST_A: Host = Host(0, 1);
pub const HOST_B: Host = Host(1, 1);
pub const VIEWER: Host = Host(0, 2);

pub struct Device {
    servers: Vec<TestServer>,
    pub wires: [SharedWire; 2],
    pub machine: AsyncMachine,
    pub arms: &'static MachineArms,
    pub clock: HandClock,
    seq: u32,
}

impl Device {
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

    /// The first host of both media and a second one on the first medium are connected.
    pub fn connected() -> Self {
        let mut device = Self::new();
        for host in [HOST_A, HOST_B, VIEWER] {
            device.connect(host);
        }
        device
    }

    pub fn before_start() -> Self {
        let arms: &'static MachineArms = leak(MachineArms::new(AsyncMachine::TABLE));
        let (wires, clock) = (<[SharedWire; 2]>::default(), HandClock::new());
        Device {
            servers: vec![
                server(&wires[0], &clock, arms),
                server(&wires[1], &clock, arms),
            ],
            wires,
            machine: AsyncMachine::new(arms),
            arms,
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
        let server = &mut self.servers[0];
        finish(
            server.on_device_start(start, &mut self.machine),
            &self.clock,
        );
    }

    pub fn go_down(&mut self) {
        let server = &mut self.servers[0];
        let why = wire_weaver::lifecycle::GoingDown::Reboot;
        finish(server.on_going_down(why, &mut self.machine), &self.clock);
    }

    /// Both servers give up a write that takes longer than [SEND_MS], the medium no longer does.
    pub fn limit_sends(&mut self) {
        let limit = std::time::Duration::from_millis(SEND_MS);
        let servers = self.servers.drain(..);
        self.servers = servers
            .map(|server| server.with_send_limit(limit))
            .collect();
        for wire in &self.wires {
            wire.borrow_mut().waits_forever = true;
        }
    }

    /// The device drops its second server, with what is armed on it.
    pub fn drop_second_server(&mut self) {
        self.servers.truncate(1);
    }

    /// One turn of the loop of a server, when something is ready there.
    pub fn step(&mut self, server: usize) {
        let server = &mut self.servers[server];
        let Poll::Ready(ready) = poll(pin!(server.wait())) else {
            return;
        };
        finish(server.handle(ready, &mut self.machine), &self.clock);
    }

    /// Sends the updates of observed properties to the hosts of a server, and says how many messages these were.
    pub fn poll_observed(&mut self, server: usize) -> usize {
        // past the shortest time between two updates
        self.advance(20);
        let sent = |wire: &SharedWire| wire.borrow().to_hosts.len();
        let before = sent(&self.wires[server]);
        let now_us = self.clock.ms() * 1000;
        let mut out = self.servers[server].sink();
        finish(self.machine.poll_observed(&mut out, now_us), &self.clock);
        finish(async { out.sink.flush().await }, &self.clock).unwrap();
        sent(&self.wires[server]) - before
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
        for message in setup(host.1) {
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
    pub fn answer(&self, host: Host, seq: u32) -> Answer {
        self.find_answer(host, seq).expect("an answer")
    }

    pub fn is_answered(&self, host: Host, seq: u32) -> bool {
        self.find_answer(host, seq).is_some()
    }

    pub fn now(&self) -> Instant {
        self.clock.now()
    }

    fn find_answer(&self, Host(server, host): Host, seq: u32) -> Option<Answer> {
        let wire = self.wires[server].borrow();
        let mut events = wire.to_hosts.iter().rev();
        events.find_map(|(to, kind, bytes)| {
            let is_event = *to == host && *kind == Kind::Data2 as u8;
            is_event.then(|| Answer::read(bytes, seq))?
        })
    }

    /// What the handlers did since the last call.
    pub fn ran(&self) -> Vec<String> {
        self.machine.ran()
    }
}
