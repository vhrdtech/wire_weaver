//! Requests that wait in the device while its module is replaced (SRV-129): for their time, and for their turn.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::pin::pin;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use wire_weaver::ConnectionId;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::ww_api::mount::LoadCount;
use ww_client_server::timed::{AtQueue, SharedTime};
use ww_client_server::{
    ErrorKindOwned, EventKindOwned, EventOwned, PathKindOwned, RequestKindOwned, RequestOwned,
    err_seq,
};
use ww_device::timed::Timed;
use ww_device::waiting::{RequestQueue, Waiting};
use ww_device::ww_link::can::CanNodeId;
use ww_device::ww_link::{Hello, Kind, LinkSetup, Message, Role};
use ww_device::{
    Clock, Instant, LinkConfig, LinkEvent, MessageRx, MessageTx, Server, SessionEvent,
};
use ww_si::origins::UnixMicros;

use super::reload::{Answer, LEVEL, cell, counted, is_changed, is_written, supply, tag_of, write};
use super::{API, HUB, TOGGLE, global, hub_module, path};
use crate::modules::Loaded;
use crate::tv::{MSG, Served, api_impl, tv};

/// The shared time when the device's clock is at 0, in ms.
const EPOCH_MS: u64 = 1_700_000_000_000;
/// The host of most tests, and a second one.
pub(super) const HOST: CanNodeId = CanNodeId::new(1).unwrap();
pub(super) const OTHER: CanNodeId = CanNodeId::new(2).unwrap();
/// Hosts connected at once.
const HOSTS: usize = 2;
const TOKEN: u64 = 0x5EED;

/// Whole messages between the hosts and the device, each with its host.
#[derive(Default)]
struct Wire {
    to_device: VecDeque<(CanNodeId, u8, Vec<u8>)>,
    to_host: Vec<(CanNodeId, u8, Vec<u8>)>,
}

type SharedWire = Rc<RefCell<Wire>>;

struct Rx {
    wire: SharedWire,
    current: Option<(CanNodeId, u8, Vec<u8>)>,
}

impl MessageRx for Rx {
    type Error = ();
    type Key = CanNodeId;

    async fn wait_message(&mut self) -> Result<(), ()> {
        if self.current.is_none() {
            self.current = self.wire.borrow_mut().to_device.pop_front();
        }
        if self.current.is_none() {
            std::future::pending::<()>().await;
        }
        Ok(())
    }

    fn message(&self) -> Option<(CanNodeId, u8, &[u8])> {
        let (host, kind, bytes) = self.current.as_ref()?;
        Some((*host, *kind, bytes))
    }

    fn consume(&mut self) {
        self.current = None;
    }

    async fn wait_connected(&mut self) {}

    fn reset(&mut self) {
        self.current = None;
    }

    fn max_message_len(&self) -> usize {
        MSG
    }
}

struct Tx {
    wire: SharedWire,
    to: CanNodeId,
}

impl MessageTx for Tx {
    type Error = ();
    type Key = CanNodeId;
    type PeerState = ();

    async fn write_message(&mut self, kind: u8, _: Priority, message: &[u8]) -> Result<(), ()> {
        let message = (self.to, kind, message.to_vec());
        self.wire.borrow_mut().to_host.push(message);
        Ok(())
    }

    async fn flush(&mut self) -> Result<(), ()> {
        Ok(())
    }

    fn reset(&mut self) {}

    fn switch_to(&mut self, to: CanNodeId, state: ()) {
        self.to = to;
        state
    }
}

/// A clock the test moves.
#[derive(Clone)]
struct HandClock(Rc<Cell<u64>>);

impl Clock for HandClock {
    fn now(&self) -> Instant {
        Instant::from_millis(self.0.get())
    }

    async fn wait_until(&self, at: Instant) {
        let is_over = |_: &mut Context<'_>| match self.now() < at {
            true => Poll::Pending,
            false => Poll::Ready(()),
        };
        std::future::poll_fn(is_over).await;
    }
}

fn poll<F: Future>(future: std::pin::Pin<&mut F>) -> Poll<F::Output> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

fn leak<T>(value: T) -> &'static mut T {
    Box::leak(Box::new(value))
}

type Shared = Box<dyn Fn() -> SharedTime>;
type Queues = Waiting<'static, Timed<'static, Shared, 4, 256>, 8, 512>;

/// A device that keeps requests for their time and serves the others by priority.
pub(super) struct Device {
    server: Server<'static, Tx, Rx, HandClock, (), HOSTS, Queues>,
    wire: SharedWire,
    clock: HandClock,
    pub(super) tv: Served,
}

impl Device {
    pub(super) fn connected() -> Self {
        Self::with_scratch(MSG)
    }

    /// A device that takes requests longer than its `scratch` buffer.
    fn with_scratch(scratch_len: usize) -> Self {
        let (wire, clock) = (SharedWire::default(), HandClock(Rc::new(Cell::new(1000))));
        let mut config = LinkConfig::new(
            mounts_api::TV_FULL_GID,
            mounts_api::TV_WIRE_VERSION,
            api_impl::api_hash(),
            api_impl::image_facts(),
            ww_client_server::COMPACT_VERSION,
        );
        config.peer_timeout = Duration::from_secs(3000);
        let rx = Rx {
            wire: wire.clone(),
            current: None,
        };
        let time = clock.clone();
        let shared: Shared = Box::new(move || {
            SharedTime::Locked(UnixMicros::from_raw((EPOCH_MS + time.0.get()) * 1000))
        });
        let (scratch, events) = (vec![0; scratch_len].leak(), leak([0; MSG]));
        let tx = Tx {
            wire: wire.clone(),
            to: HOST,
        };
        let server: Server<'static, Tx, Rx, HandClock> =
            Server::new(config, tx, rx, clock.clone(), scratch, events);
        let server = server
            .with_sessions::<HOSTS>()
            .with_timed(leak(AtQueue::<4, 256>::new()), shared)
            .with_waiting(leak(RequestQueue::<8, 512>::new()));
        let mut device = Device {
            server,
            wire,
            clock,
            tv: Served(tv(Default::default())),
        };
        device.connect(HOST);
        device
    }

    /// Connect `host`: a new session, also for one that was connected before. The id of its connection.
    pub(super) fn connect(&mut self, host: CanNodeId) -> ConnectionId {
        let hello = Hello::new(Role::Host, ww_client_server::GENERATION, TOKEN);
        self.push(host, &Message::Hello(hello));
        let setup = LinkSetup {
            host_user_version: mounts_api::TV_FULL_GID,
            host_max_message_len: MSG as u32,
            token: TOKEN,
            client_meta: None,
            host_user_wire: Some(mounts_api::TV_WIRE_VERSION),
            host_model_wire: None,
        };
        self.push(host, &Message::LinkSetup(setup));
        let mut connection = None;
        while let Some(event) = self.step() {
            if let Some(event) = event.filter(|event| event.event == LinkEvent::Up) {
                connection = Some(event.connection);
            }
        }
        connection.expect("the link comes up")
    }

    /// `host` says nothing anymore until its session times out, while `others` keep theirs.
    pub(super) fn lose(&mut self, host: CanNodeId, others: &[CanNodeId]) {
        for _ in 0..2 {
            self.clock.0.set(self.clock.0.get() + 2_000_000);
            for other in others {
                self.push(*other, &Message::Ping);
            }
            let is_down = |event: &SessionEvent| matches!(event.event, LinkEvent::Down(_));
            while let Some(event) = self.step() {
                if event.as_ref().is_some_and(is_down) {
                    return;
                }
            }
        }
        panic!("the session of {host:?} is still up");
    }

    pub(super) fn load(&mut self, module: Loaded) {
        assert!(self.tv.0.hub.load(module).is_ok(), "the module loads");
    }

    fn push(&self, host: CanNodeId, message: &Message<'_>) {
        let mut buf = [0; MSG];
        let (kind, payload) = message.encode(&mut buf).unwrap();
        let message = (host, kind, payload.to_vec());
        self.wire.borrow_mut().to_device.push_back(message);
    }

    fn send(&self, seq: u32, priority: Priority, kind: RequestKindOwned) {
        let path = path(&[HUB, API, LEVEL]);
        self.send_at(seq, priority, PathKindOwned::Absolute { path }, kind);
    }

    fn send_at(
        &self,
        seq: u32,
        priority: Priority,
        path_kind: PathKindOwned,
        kind: RequestKindOwned,
    ) {
        self.send_from(HOST, seq, priority, path_kind, kind);
    }

    pub(super) fn send_from(
        &self,
        host: CanNodeId,
        seq: u32,
        priority: Priority,
        path_kind: PathKindOwned,
        kind: RequestKindOwned,
    ) {
        let mut bytes = RequestOwned {
            seq: UVlq32Backfill(0),
            priority: priority.to_wire(),
            context: None,
            path_kind,
            kind,
        }
        .to_ww_bytes_owned()
        .unwrap();
        ww_client_server::Request::set_seq(&mut bytes, seq).unwrap();
        let bytes = &bytes;
        self.push(host, &Message::Data { channel: 0, bytes });
    }

    /// One turn of the server's loop, `None` when nothing is ready.
    fn step(&mut self) -> Option<Option<SessionEvent>> {
        let Poll::Ready(ready) = poll(pin!(self.server.wait())) else {
            return None;
        };
        let Poll::Ready(event) = poll(pin!(self.server.handle(ready, &mut self.tv))) else {
            panic!("this medium never waits");
        };
        Some(event)
    }

    pub(super) fn run(&mut self) {
        while self.step().is_some() {}
    }

    /// The device's turn between two requests: what a module sends goes to every host.
    pub(super) fn turn(&mut self) {
        let mut out = self.server.sink();
        let turn = poll(pin!(self.tv.turn(&mut out)));
        assert!(turn.is_ready(), "this medium never waits");
    }

    /// What `host` got since the last call, without link messages.
    pub(super) fn take_events(&self, host: CanNodeId) -> Vec<EventOwned> {
        let mut wire = self.wire.borrow_mut();
        let sent = std::mem::take(&mut wire.to_host).into_iter();
        let (taken, kept): (Vec<_>, Vec<_>) = sent.partition(|(to, ..)| *to == host);
        wire.to_host = kept;
        let events = taken
            .iter()
            .filter(|(_, kind, _)| *kind == Kind::Data2 as u8);
        events
            .map(|(.., bytes)| EventOwned::from_ww_bytes_owned(bytes).unwrap())
            .collect()
    }

    /// The last answer to the request `seq`.
    pub(super) fn answer(&self, seq: u32) -> Answer {
        let event = self.answer_event(seq)?;
        Some(event.result.map_err(|error| error.kind))
    }

    fn answer_event(&self, seq: u32) -> Option<EventOwned> {
        let wire = self.wire.borrow();
        let events = wire.to_host.iter().rev();
        let mut events = events
            .filter(|(_, kind, _)| *kind == Kind::Data2 as u8)
            .map(|(.., bytes)| EventOwned::from_ww_bytes_owned(bytes).unwrap());
        events.find(|event| event.seq.0 == seq)
    }
}

/// A write for the shared time in half a second is checked then, against the module that is loaded then.
#[test]
fn a_timed_request_is_checked_when_it_is_due() {
    for is_same in [false, true] {
        let mut device = Device::connected();
        let (old, _) = supply("limit", cell(1));
        let old_api = tag_of(&old);
        device.load(old);
        let at = RequestKindOwned::At {
            t: UnixMicros::from_raw((EPOCH_MS + device.clock.0.get() + 500) * 1000),
            kind: Box::new(write(500).in_mount(old_api)),
        };
        device.send(1, Priority::NORMAL, at);
        device.run();
        let answer = device.answer(1);
        assert!(
            matches!(answer, Some(Ok(EventKindOwned::Queued { .. }))),
            "{answer:?}"
        );

        let value = cell(2);
        let (module, requests) = supply(if is_same { "limit" } else { "power" }, value);
        let read = RequestKindOwned::Read.in_mount(tag_of(&module));
        device.load(module);
        device.send(2, Priority::NORMAL, read);
        device.run();
        assert!(matches!(device.answer(2), Some(Ok(_))));
        assert_eq!(requests.load(Ordering::SeqCst), 1);

        device.clock.0.set(device.clock.0.get() + 500);
        device.run();
        let answer = device.answer(1);
        if is_same {
            assert!(is_written(&answer), "{answer:?}");
            assert_eq!(value.get(), 500);
        } else {
            assert!(is_changed(&answer), "{answer:?}");
            assert_eq!((requests.load(Ordering::SeqCst), value.get()), (1, 2));
        }
    }
}

/// The device took an old write in and keeps it for its turn, which comes after the reload and after a newer, more
/// urgent request.
#[test]
fn a_request_that_waits_for_its_turn_is_checked_then() {
    let mut device = Device::connected();
    let (old, _) = supply("limit", cell(1));
    let old_api = tag_of(&old);
    device.load(old);
    device.send(1, Priority::LOWEST, write(500).in_mount(old_api));
    let read = |api| RequestKindOwned::Read.in_mount(api);
    device.send(2, Priority::URGENT, read(old_api));
    while device.answer(2).is_none() {
        device.step().expect("the read is served");
    }
    let (is_taken_in, is_waiting) = (
        device.wire.borrow().to_device.is_empty(),
        device.answer(1).is_none(),
    );
    assert!(is_taken_in);
    assert!(is_waiting);

    let power = cell(2);
    let (module, requests) = supply("power", power);
    let api = tag_of(&module);
    device.load(module);
    device.send(3, Priority::URGENT, read(api));
    while device.answer(3).is_none() {
        device.step().expect("the read is served");
    }
    assert!(device.answer(1).is_none(), "the urgent one overtook it");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    device.run();
    let answer = device.answer(1);
    assert!(is_changed(&answer), "{answer:?}");
    assert_eq!((requests.load(Ordering::SeqCst), power.get()), (1, 2));
}

/// The same API is loaded again while a commit waits, and something is written to the new module before its turn: the
/// commit was for the values of the old one.
#[test]
fn a_commit_that_waits_over_a_reload_is_refused() {
    for is_timed in [false, true] {
        let mut device = Device::connected();
        let (old, _) = supply("limit", cell(1));
        let api = tag_of(&old);
        device.load(old);
        device.send(1, Priority::NORMAL, write(5).in_mount(api));
        device.run();
        let commit = RequestKindOwned::Commit.in_load(LoadCount(1)).in_mount(api);
        let read = || RequestKindOwned::Read.in_mount(api);
        if is_timed {
            let at = EPOCH_MS + device.clock.0.get() + 500;
            let commit = RequestKindOwned::At {
                t: UnixMicros::from_raw(at * 1000),
                kind: Box::new(commit),
            };
            device.send(2, Priority::NORMAL, commit);
            device.run();
            let answer = device.answer(2);
            assert!(
                matches!(answer, Some(Ok(EventKindOwned::Queued { .. }))),
                "{answer:?}"
            );
        } else {
            device.send(2, Priority::LOWEST, commit);
            device.send(3, Priority::URGENT, read());
            while device.answer(3).is_none() {
                device.step().expect("the read is served");
            }
            assert!(device.answer(2).is_none(), "it waits");
        }

        let (module, requests) = supply("limit", cell(1));
        device.load(module);
        device.send(4, Priority::URGENT, write(6).in_mount(api));
        while device.answer(4).is_none() {
            device.step().expect("the write is served");
        }
        device.clock.0.set(device.clock.0.get() + 500);
        device.run();
        let answer = device.answer(2);
        assert!(is_changed(&answer), "{answer:?}");
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }
}

/// A request by a global path names no API: the trait is looked up when its turn comes, in the module loaded then.
#[test]
fn a_global_path_goes_into_the_module_of_its_turn() {
    for has_lamp in [false, true] {
        let mut device = Device::connected();
        let (old, before) = counted(hub_module().0);
        let old_api = tag_of(&old);
        device.load(old);
        let toggle = RequestKindOwned::Call {
            args: TailBytesOwned(vec![]),
        };
        let lamp = global(mount_backend_api::HUB_FULL_GID, "Lamp", &[TOGGLE]);
        device.send_at(1, Priority::LOWEST, lamp, toggle);
        let read = |api| RequestKindOwned::Read.in_mount(api);
        device.send(2, Priority::URGENT, read(old_api));
        while device.answer(2).is_none() {
            device.step().expect("the read is served");
        }
        assert!(device.answer(1).is_none(), "it waits");

        let (module, after) = match has_lamp {
            true => counted(hub_module().0),
            false => supply("limit", cell(1)),
        };
        device.load(module);
        device.run();
        let answer = device.answer(1);
        assert_eq!(before.load(Ordering::SeqCst), 1, "the read");
        if has_lamp {
            assert!(
                matches!(answer, Some(Ok(EventKindOwned::Value { .. }))),
                "{answer:?}"
            );
            assert_eq!(after.load(Ordering::SeqCst), 1);
        } else {
            assert!(
                matches!(answer, Some(Err(ErrorKindOwned::TraitNotFound))),
                "{answer:?}"
            );
            assert_eq!(after.load(Ordering::SeqCst), 0);
        }
    }
}

/// Calls by a global path, longer each time: with the path into the slot a long one no longer fits the device's
/// buffer, and its answer says that it didn't run. One that fits runs once and is answered, however little room it leaves
/// for the reply.
#[test]
fn a_long_call_by_a_global_path_is_answered_or_runs_nothing() {
    let mut device = Device::with_scratch(MSG / 2);
    let (hub, requests) = counted(hub_module().0);
    let Loaded::Counted(mut hub) = hub else {
        panic!("counted");
    };
    // longer than what the longest calls leave, and shorter than the scratch buffer
    hub.value_len = Some(MSG / 4);
    device.load(Loaded::Counted(hub));
    let (mut ran, mut refused) = (0, 0);
    for (seq, len) in (0..MSG / 2).enumerate() {
        let seq = seq as u32 + 1;
        let lamp = global(mount_backend_api::HUB_FULL_GID, "Lamp", &[TOGGLE]);
        let args = TailBytesOwned(vec![0; len]);
        let kind = RequestKindOwned::Call { args };
        device.send_at(seq, Priority::NORMAL, lamp, kind);
        device.run();
        let event = device.answer_event(seq).expect("an answer");
        match event.result {
            Err(error) if error.err_seq.0 == err_seq::MOUNT_REQUEST_TOO_LONG => {
                assert!(matches!(error.kind, ErrorKindOwned::ResponseSerFailed));
                refused += 1;
            }
            Ok(EventKindOwned::Value { .. }) => ran += 1,
            other => panic!("{len} bytes: {other:?}"),
        }
        assert_eq!(requests.load(Ordering::SeqCst), ran, "{len} bytes");
    }
    assert!(ran > 0, "none fits");
    assert!(refused > 0, "each fits");
}
