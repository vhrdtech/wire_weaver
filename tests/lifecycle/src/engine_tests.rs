//! What a device does when a hold ends, starts or goes down (SRV-118), on a clock set by hand: hosts put whole messages
//! into a queue, and a board written out here notes what its handlers are asked for.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use crate::server::api_impl;
use wire_weaver::lifecycle::{
    CheckError, Closed, Event as LevelEvent, Gate, GoingDown, HoldRule, Instant, Level, LevelKey,
    Levels, Place, ResetCause, SafeValue, Start, Step,
};
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrap, DeserializeShrinkWrapOwned, Error as ShrinkWrapError, RefBox, RefVec,
    SerializeShrinkWrap, UNib32, UVlq32, UVlq32Backfill,
};
use wire_weaver::ww_version::FullVersion;
use wire_weaver::{
    CallContext, CriticalSectionRawMutex, EventQueue, Peer, Priority, WireWeaverApiBackend,
    WireWeaverAsyncApiBackend,
};
use ww_client_server::builder::{PlainKind, write_request};
use ww_client_server::hold::{
    HeldWrite, HoldDescriptionOwned, HoldEnd, HoldEvent, HoldGranted, HoldOp, HoldProgress,
    HoldRecordOwned, HoldRefusal, HoldState, HoldToken, ValuesKeptOwned, WithoutHost, write_hold,
};
use ww_client_server::timed::{AtQueue, SharedTime};
use ww_client_server::util::{Reply, read_reply, ser_err_event};
use ww_client_server::{Event, EventKind, PathKind, Request, RequestKind, ResourceIndex, err_seq};
use ww_device::chorus::{BusMedium, BusRequests, NoChorus};
use ww_device::lifecycle::{FAILED_LEN, HoldTable, Holds, SERVERS_MAX, WithHolds};
use ww_device::timed::{NoTimed, TimedRequests};
use ww_device::ww_link::can::CanNodeId;
use ww_device::ww_link::{DisconnectReason, Hello, Kind, LinkSetup, Message, Role, UsbFraming};
use ww_device::{Clock, LinkConfig, LinkEvent, MessageRx, MessageTx, Server, blocking};
use ww_si::origins::UnixMicros;
use ww_si::{Fixed, Millis};

/// What a person chose, and what the firmware shows.
mod shown;
/// A host or a medium that holds the server up.
mod stuck;
/// What waits while a level goes to its safe state.
mod waiting;

const PLACES: usize = 4;
/// The features of this crate build the tests with a table that leaves parts out: all else stays as it is.
const OWN_VALUES: bool = cfg!(not(feature = "no-own-values"));
const REPORT: bool = cfg!(not(feature = "no-report"));
type TestHolds = Holds<
    PLACES,
    { if OWN_VALUES { 24 } else { 0 } },
    SERVERS_MAX,
    { if REPORT { FAILED_LEN } else { 0 } },
>;

const BRIDGE: Place = place(0);
const MOTOR: Place = place(1);

/// The levels by their paths. A bridge is under the motor and has a declaration of its own.
const BRIDGE_AT: &[u32] = &[0, 1];
const MOTOR_AT: &[u32] = &[0];
const OUTPUT_AT: &[u32] = &[1, 0];

/// Properties: of the motor, of its bridge, of the first output, and one no level covers.
const SPEED: &[u32] = &[0, 0];
const BRAKE: &[u32] = &[0, 2];
const BRIDGE_ON: &[u32] = &[0, 1, 0];
/// Has the effect `unprotect`.
const BYPASS: &[u32] = &[0, 6];
const VOLTAGE: &[u32] = &[1, 0, 0];
const LED: &[u32] = &[2, 0];
/// A `#[staged]` one of the first output.
const STAGED: &[u32] = &[1, 0, 9];

const fn place(number: u8) -> Place {
    Place::new(number).expect("fewer places than a gate has bits")
}

const LEVELS: &[Level] = &[
    Level {
        key: LevelKey::new(1),
        path: &[Some(0), Some(1)],
        first: BRIDGE,
        elements: Fixed::new(1),
        hold: Some(HoldRule {
            required: false,
            keep_going: false,
            time: Millis::new(300),
            time_max: Millis::new(1000),
        }),
        limit: None,
    },
    Level {
        key: LevelKey::new(2),
        path: &[Some(0)],
        first: MOTOR,
        elements: Fixed::new(1),
        hold: Some(HoldRule {
            required: true,
            keep_going: false,
            time: Millis::new(500),
            time_max: Millis::new(1000),
        }),
        limit: Some(Millis::new(100)),
    },
    Level {
        key: LevelKey::new(3),
        path: &[Some(1), None],
        first: place(2),
        elements: Fixed::new(2),
        hold: Some(HoldRule {
            required: false,
            keep_going: true,
            time: Millis::new(2000),
            time_max: Millis::new(2000),
        }),
        limit: None,
    },
];

/// What the board declares for a level at an event.
fn declared(place: Place, event: LevelEvent) -> &'static [(&'static [u32], u8)] {
    match (place.number(), event) {
        (0, _) => &[(BRIDGE_ON, 0)],
        (1, LevelEvent::Closed | LevelEvent::Start(_)) => &[(SPEED, 0)],
        (1, _) => &[(SPEED, 0), (BRAKE, 1)],
        (2, LevelEvent::Closed) => &[],
        (2, _) => &[(VOLTAGE, 0)],
        _ => &[],
    }
}

/// A device's server without a transport or an API: it notes what it is asked for.
struct Board {
    gate: &'static Gate,
    levels: &'static [Level],
    log: Vec<String>,
    /// What the motor's steps answer, [Step::Done] after the last
    steps: VecDeque<Step>,
    /// Refuses writes of this property
    refuses: Option<&'static [u32]>,
    /// Values of [STAGED] that wait for a commit
    staged: Vec<u8>,
    /// A handler that waits once before it answers
    waits: bool,
}

impl Board {
    fn new(gate: &'static Gate) -> Self {
        Board {
            gate,
            levels: LEVELS,
            log: vec![],
            steps: VecDeque::new(),
            refuses: None,
            staged: vec![],
            waits: false,
        }
    }

    /// The level a property is in, the deepest one.
    fn level_of(path: &[u32]) -> Option<(Place, bool)> {
        let ids: Vec<_> = path.iter().map(|id| UNib32(*id)).collect();
        let within = |level: &Level| {
            let place = level.place_at(ids.get(..level.path.len())?)?;
            Some((place, level.hold.is_some_and(|rule| rule.required)))
        };
        LEVELS.iter().find_map(within)
    }

    fn answer<'a>(
        &mut self,
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let request = Request::from_ww_bytes(data)?.at_once()?;
        let seq = request.seq.0;
        let path = ids_of(&request);
        if let Some((place, required)) = Self::level_of(&path)
            && !matches!(request.kind, RequestKind::Read)
            && let Err(closed) = self.gate.check(place, required)
        {
            let refusal = match closed {
                Closed::NeedsHold => HoldRefusal::Required,
                Closed::Acting => HoldRefusal::InUse { by: "safe state" },
            };
            return ser_err_event(scratch, seq, refusal.error());
        }
        match request.kind {
            RequestKind::Write { data } => {
                let value = data.0[0];
                if self.refuses == Some(path.as_slice()) {
                    self.log.push(format!("refuse {path:?}={value}"));
                    let error = ww_client_server::Error::not_supported(7);
                    return ser_err_event(scratch, seq, error);
                }
                if path == STAGED {
                    self.staged.push(value);
                } else {
                    self.log.push(format!("set {path:?}={value}"));
                }
            }
            RequestKind::Commit => {
                let staged = self.staged.drain(..);
                self.log
                    .extend(staged.map(|value| format!("apply {value}")));
            }
            RequestKind::Read => self.log.push(format!("read {path:?}")),
            other => panic!("{other:?} in these tests"),
        }
        if seq == 0 {
            return Ok(&[]);
        }
        Event {
            seq: UVlq32(seq),
            result: Ok(EventKind::Written),
        }
        .to_ww_bytes(scratch)
    }

    fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    /// The writes since the last call.
    fn writes(&mut self) -> Vec<String> {
        let mut log = self.take_log();
        log.retain(|line| line.starts_with("set"));
        log
    }
}

fn ids_of(request: &Request<'_>) -> Vec<u32> {
    let PathKind::Absolute { path } = &request.path_kind else {
        panic!("an absolute path");
    };
    path.iter().map(|id| id.unwrap().get().0).collect()
}

impl Levels for Board {
    fn levels(&self) -> &'static [Level] {
        self.levels
    }

    fn forget(&mut self, place: Place) {
        self.log.push(format!("forget {}", place.number()));
        if place.number() == 2 {
            self.staged.clear();
        }
    }

    fn step(&mut self, place: Place, event: LevelEvent, _now: Instant) -> Step {
        if place != MOTOR {
            return Step::Done;
        }
        self.log.push(format!("step {event:?}"));
        self.steps.pop_front().unwrap_or(Step::Done)
    }

    fn safe_value<'b>(
        &mut self,
        place: Place,
        event: LevelEvent,
        index: usize,
        path: &'b mut [UNib32],
        value: &'b mut [u8],
    ) -> Result<Option<SafeValue<'b>>, ShrinkWrapError> {
        let Some((ids, safe)) = declared(place, event).get(index) else {
            return Ok(None);
        };
        let path = &mut path[..ids.len()];
        for (to, id) in path.iter_mut().zip(*ids) {
            *to = UNib32(*id);
        }
        value[0] = *safe;
        Ok(Some(SafeValue {
            path,
            value: &value[..1],
        }))
    }

    fn check(&self, path: &[UNib32], value: &[u8]) -> Result<(), CheckError> {
        let path: Vec<_> = path.iter().map(|id| id.0).collect();
        if path == BYPASS {
            return Err(CheckError::NotByItself);
        }
        if ![SPEED, BRAKE, BRIDGE_ON, VOLTAGE].contains(&path.as_slice()) {
            return Err(CheckError::NotWritable);
        }
        match value {
            [_] => Ok(()),
            _ => Err(CheckError::Malformed(ShrinkWrapError::OutOfBoundsReadU8)),
        }
    }
}

impl WireWeaverAsyncApiBackend for Board {
    type Medium = ();
    type Lock = CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        _out: &mut EventQueue<'_, Self::Lock>,
        _medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let own = self.gate.is_own();
        assert_eq!(own, origin.peer == Peer::Local, "own writes, and only they");
        if self.waits {
            yield_once().await;
            assert_eq!(self.gate.is_own(), own, "said again at each poll");
        }
        self.answer(data, scratch)
    }

    fn version(&self) -> FullVersion<'_> {
        lifecycle_api::BENCH_FULL_GID
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}

impl WireWeaverApiBackend for Board {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        _out: &mut wire_weaver::BlockingEventQueue<'_>,
        _medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        assert_eq!(self.gate.is_own(), origin.peer == Peer::Local);
        self.answer(data, scratch)
    }

    fn version(&self) -> FullVersion<'_> {
        lifecycle_api::BENCH_FULL_GID
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}

async fn yield_once() {
    let mut polled = false;
    std::future::poll_fn(|cx| {
        if std::mem::replace(&mut polled, true) {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// What is between the hosts and the device: whole messages, each with its host.
#[derive(Default)]
struct Wire {
    up: bool,
    /// No host reads any more: a write waits
    stuck: bool,
    /// It gets stuck again after each message
    each_waits: bool,
    to_device: VecDeque<(u8, u8, Vec<u8>)>,
    to_hosts: Vec<(u8, u8, Vec<u8>)>,
}

type SharedWire = Rc<RefCell<Wire>>;

struct Rx {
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
        Some((node(*key), *kind, bytes))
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

struct Tx {
    wire: SharedWire,
    to: u8,
}

impl MessageTx for Tx {
    type Error = ();
    type Key = CanNodeId;
    type PeerState = ();

    async fn write_message(&mut self, kind: u8, _: Priority, message: &[u8]) -> Result<(), ()> {
        std::future::poll_fn(|_| match self.wire.borrow().stuck {
            true => Poll::Pending,
            false => Poll::Ready(()),
        })
        .await;
        let mut wire = self.wire.borrow_mut();
        wire.stuck = wire.each_waits;
        wire.to_hosts.push((self.to, kind, message.to_vec()));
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
struct HandClock(Rc<Cell<u64>>);

impl HandClock {
    fn new() -> Self {
        HandClock(Rc::new(Cell::new(1_000)))
    }

    fn advance(&self, ms: u64) {
        self.0.set(self.0.get() + ms);
    }
}

impl Clock for HandClock {
    fn now(&self) -> Instant {
        Instant::from_millis(self.0.get())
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

fn node(id: u8) -> CanNodeId {
    CanNodeId::new(id).expect("a node id")
}

fn poll_once<F: Future>(future: F) -> Poll<F::Output> {
    pin!(future).poll(&mut Context::from_waker(Waker::noop()))
}

/// Runs a future to its end, `pending` between its polls.
fn finish<F: Future>(future: F, mut pending: impl FnMut()) -> F::Output {
    let mut future = pin!(future);
    for _ in 0..10_000 {
        let mut cx = Context::from_waker(Waker::noop());
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
        pending();
    }
    panic!("it never ends");
}

fn leak<T>(value: T) -> &'static mut T {
    Box::leak(Box::new(value))
}

fn config() -> LinkConfig<'static> {
    let mut config = LinkConfig::new(
        lifecycle_api::BENCH_FULL_GID,
        lifecycle_api::BENCH_WIRE_VERSION,
        api_impl::api_hash(),
        Default::default(),
        ww_client_server::COMPACT_VERSION,
    );
    // so that only the holds have timers a test runs into
    config.ping_interval = std::time::Duration::from_secs(1000);
    config.peer_timeout = std::time::Duration::from_secs(3000);
    config
}

type TestServer<Q, H = NoChorus> = Server<'static, Tx, Rx, HandClock, (), 2, WithHolds<Q>, H>;

/// A device with two sessions and the hosts on its medium.
struct Device<Q: TimedRequests, H: BusRequests<CanNodeId> = NoChorus> {
    server: TestServer<Q, H>,
    board: Board,
    wire: SharedWire,
    clock: HandClock,
    seq: u32,
}

fn bare_server(wire: &SharedWire, clock: &HandClock) -> Server<'static, Tx, Rx, HandClock, (), 2> {
    let tx = Tx {
        wire: wire.clone(),
        to: 0,
    };
    let rx = Rx {
        wire: wire.clone(),
        current: None,
    };
    let (scratch, events) = (leak([0; 512]), leak([0; 512]));
    Server::new(config(), tx, rx, clock.clone(), scratch, events).with_sessions::<2>()
}

fn new_holds() -> &'static TestHolds {
    leak(Holds::new())
}

fn device() -> Device<NoTimed> {
    let holds = new_holds();
    let (wire, clock) = (SharedWire::default(), HandClock::new());
    let server = bare_server(&wire, &clock).with_lifecycle(holds);
    let device = Device::new(server, Board::new(holds.gate()), wire, clock);
    device.on_the_medium()
}

impl<Q: TimedRequests, H> Device<Q, H>
where
    H: BusRequests<CanNodeId> + BusMedium<CanNodeId, Tx, Rx>,
{
    fn new(server: TestServer<Q, H>, board: Board, wire: SharedWire, clock: HandClock) -> Self {
        Device {
            server,
            board,
            wire,
            clock,
            seq: 0,
        }
    }

    fn on_the_medium(mut self) -> Self {
        self.wire.borrow_mut().up = true;
        self.run();
        self
    }

    /// Handles everything that is ready now.
    fn run(&mut self) -> Vec<LinkEvent> {
        let mut events = vec![];
        for _ in 0..10_000 {
            let Poll::Ready(ready) = poll_once(self.server.wait()) else {
                return events;
            };
            let gate = self.board.gate;
            // another task that runs in between finds the levels closed
            let between = || assert!(!gate.is_own());
            let event = finish(self.server.handle(ready, &mut self.board), between);
            events.extend(event.map(|event| event.event));
        }
        panic!("the device is never done");
    }

    fn advance(&mut self, ms: u64) {
        self.clock.advance(ms);
        self.run();
    }

    fn push(&self, host: u8, message: &Message<'_>) {
        let mut buf = [0; 512];
        let (kind, payload) = message.encode(&mut buf).unwrap();
        let mut wire = self.wire.borrow_mut();
        wire.to_device.push_back((host, kind, payload.to_vec()));
    }

    fn push_request(&self, host: u8, request: &[u8]) {
        let (channel, bytes) = (0, request);
        self.push(host, &Message::Data { channel, bytes });
    }

    /// Link setup of `host`: whether the device took it in.
    fn connect(&mut self, host: u8) -> bool {
        let token = 0x5EED_0000 + u64::from(host);
        let hello = Hello::new(Role::Host, ww_client_server::GENERATION, token);
        self.push(host, &Message::Hello(hello));
        self.push(
            host,
            &Message::LinkSetup(LinkSetup {
                host_user_version: lifecycle_api::BENCH_FULL_GID,
                host_max_message_len: 512,
                token,
                client_meta: None,
                host_user_wire: Some(lifecycle_api::BENCH_WIRE_VERSION),
                host_model_wire: None,
            }),
        );
        self.run().contains(&LinkEvent::Up)
    }

    fn disconnect(&mut self, host: u8) {
        let (from, reason) = (Role::Host, DisconnectReason::RequestByUser);
        self.push(host, &Message::Disconnect { from, reason });
        self.run();
    }

    fn next_seq(&mut self) -> u32 {
        self.seq += 1;
        self.seq
    }

    /// Sends a request, and returns the answer to it.
    fn ask(&mut self, host: u8, request: impl FnOnce(u32) -> Vec<u8>) -> Answer {
        let seq = self.next_seq();
        self.push_request(host, &request(seq));
        self.run();
        self.answer(host, seq)
    }

    /// The answer `host` got to the request `seq`.
    #[track_caller]
    fn answer(&self, host: u8, seq: u32) -> Answer {
        self.find_answer(host, seq).expect("an answer")
    }

    fn find_answer(&self, host: u8, seq: u32) -> Option<Answer> {
        let wire = self.wire.borrow();
        let events = wire.to_hosts.iter().rev();
        let mut events = events.filter(|(to, kind, _)| *to == host && *kind == Kind::Data2 as u8);
        events.find_map(|(_, _, bytes)| match read_reply(bytes).unwrap() {
            (at, Reply::Ran(value)) if at == seq => Some(Answer::Ran(value.to_vec())),
            (at, Reply::Failed(e)) if at == seq => Some(Answer::Failed(
                e.err_seq,
                format!("{:?}", ww_client_server::ErrorKind::from_ww_bytes(e.kind)),
            )),
            _ => None,
        })
    }

    fn write(&mut self, host: u8, path: &[u32], value: u8) -> Answer {
        self.ask(host, |seq| write(seq, path, value))
    }

    fn hold(&mut self, host: u8, at: &[u32], op: &HoldOp<'_>) -> Answer {
        self.ask(host, |seq| hold(seq, at, op))
    }

    fn take(&mut self, host: u8, at: &[u32], token: u64, who: &str) -> Answer {
        self.hold(host, at, &take(token, who))
    }

    fn feed(&mut self, host: u8, at: &[u32], token: u64) -> Answer {
        self.hold(host, at, &feed(token))
    }

    fn end(&mut self, host: u8, at: &[u32], token: u64, how: HoldEnd) -> Answer {
        let token = HoldToken::from_random(token);
        self.hold(host, at, &HoldOp::End { token, how })
    }

    fn values(&mut self, host: u8, at: &[u32], token: u64, writes: &[(&[u32], &[u8])]) -> Answer {
        let paths: Vec<Vec<_>> = writes.iter().map(|(path, _)| indices(path)).collect();
        let writes: Vec<_> = paths
            .iter()
            .zip(writes)
            .map(|(path, (_, value))| HeldWrite {
                path: RefVec::Slice { slice: path },
                value: RefVec::Slice { slice: value },
            })
            .collect();
        let op = HoldOp::Values {
            token: HoldToken::from_random(token),
            writes: RefVec::Slice { slice: &writes },
        };
        self.hold(host, at, &op)
    }

    /// Gives the level at `at` values of the program `token`, unless the table has none of them.
    #[track_caller]
    fn keep(&mut self, at: &[u32], token: u64, writes: &[(&[u32], &[u8])]) {
        let answer = self.values(1, at, token, writes);
        if OWN_VALUES {
            assert_eq!(answer.kept().kept.get().0 as usize, writes.len());
        } else {
            let error = answer.refused_at(err_seq::HOLD_LEVEL);
            assert!(error.contains("NotSupported"), "{error}");
        }
    }

    fn describe(&mut self, host: u8, at: &[u32]) -> HoldDescriptionOwned {
        let bytes = self.hold(host, at, &HoldOp::Describe).ran();
        HoldDescriptionOwned::from_ww_bytes_owned(&bytes).unwrap()
    }

    /// How the last action of the level at `at` went.
    fn last(&mut self, host: u8, at: &[u32]) -> HoldRecordOwned {
        self.describe(host, at).last.expect("a hold ended")
    }

    /// Tells the device to go down, its clock running.
    fn go_down(&mut self, why: GoingDown) {
        let clock = self.clock.clone();
        let action = self.server.on_going_down(why, &mut self.board);
        finish(action, || clock.advance(1));
    }

    fn start(&mut self, start: Start) {
        finish(self.server.on_device_start(start, &mut self.board), || {
            panic!("a start doesn't wait")
        });
    }
}

#[derive(Debug, PartialEq)]
enum Answer {
    Ran(Vec<u8>),
    Failed(u32, String),
}

impl Answer {
    #[track_caller]
    fn ran(self) -> Vec<u8> {
        match self {
            Answer::Ran(value) => value,
            failed => panic!("{failed:?}"),
        }
    }

    /// It was refused at `site`: what the error says.
    #[track_caller]
    fn refused_at(self, site: u32) -> String {
        match self {
            Answer::Failed(at, error) if at == site => error,
            other => panic!("{other:?} instead of a refusal at {site}"),
        }
    }

    #[track_caller]
    fn granted(self) -> u32 {
        HoldGranted::from_ww_bytes(&self.ran())
            .unwrap()
            .time
            .get()
            .0
    }

    /// Whether the hold is on, and what ended it.
    #[track_caller]
    fn state(self) -> (bool, Option<(HoldEvent, HoldProgress, String)>) {
        match HoldState::from_ww_bytes(&self.ran()).unwrap() {
            HoldState::Held => (true, None),
            HoldState::Ended { record: r } => (false, Some((r.event, r.progress, r.who.into()))),
            HoldState::NotHeld => (false, None),
            other => panic!("{other:?}"),
        }
    }

    #[track_caller]
    fn held(self) -> bool {
        self.state().0
    }

    #[track_caller]
    fn ended_by(self) -> HoldEvent {
        self.state().1.expect("the hold ended").0
    }

    #[track_caller]
    fn kept(self) -> ValuesKeptOwned {
        ValuesKeptOwned::from_ww_bytes_owned(&self.ran()).unwrap()
    }
}

/// `own` lines, those of the holder's own values, between the lines `before` and `after`.
fn with_own<'l>(before: &[&'l str], own: &[&'l str], after: &[&'l str]) -> Vec<&'l str> {
    let own = if OWN_VALUES { own } else { &[] };
    [before, own, after].concat()
}

fn indices(path: &[u32]) -> Vec<ResourceIndex> {
    path.iter()
        .map(|id| ResourceIndex::new(UNib32(*id)))
        .collect()
}

fn write(seq: u32, path: &[u32], value: u8) -> Vec<u8> {
    plain(seq, path, PlainKind::Write(&[value]))
}

fn plain(seq: u32, path: &[u32], kind: PlainKind<'_>) -> Vec<u8> {
    let mut buf = [0; 128];
    let request = write_request(&mut buf, seq, Priority::NORMAL, &indices(path), kind);
    request.unwrap().to_vec()
}

pub(crate) fn hold(seq: u32, at: &[u32], op: &HoldOp<'_>) -> Vec<u8> {
    let mut buf = [0; 256];
    let request = write_hold(&mut buf, seq, Priority::NORMAL, &indices(at), op);
    request.unwrap().to_vec()
}

pub(crate) fn take(token: u64, who: &str) -> HoldOp<'_> {
    HoldOp::Take {
        token: HoldToken::from_random(token),
        time: None,
        who,
    }
}

fn feed(token: u64) -> HoldOp<'static> {
    let token = HoldToken::from_random(token);
    HoldOp::Feed { token }
}

/// The programs of these tests, each with one token for all its holds.
const A: u64 = 0xA11C_E000_1111_2222;
const B: u64 = 0xB0B0_0000_3333_4444;

const MOTOR_LOST: [&str; 3] = ["set [0, 1, 0]=0", "set [0, 0]=0", "set [0, 2]=1"];

// Events

#[test]
fn a_closed_hold_writes_the_declared_values_children_first() {
    let mut device = device();
    assert!(device.connect(1));
    assert_eq!(device.take(1, MOTOR_AT, A, "bench").granted(), 500);
    device.keep(MOTOR_AT, A, &[(&[2], &[7])]);
    let (_, ended) = device.end(1, MOTOR_AT, A, HoldEnd::Closed).state();
    let ended = ended.expect("it ended");
    assert_eq!(
        ended,
        (HoldEvent::Closed, HoldProgress::Acting, "bench".into())
    );
    // the holder's own values are for a loss only
    assert_eq!(
        device.board.take_log(),
        [
            "forget 0",
            "forget 1",
            "set [0, 1, 0]=0",
            "step Closed",
            "set [0, 0]=0"
        ]
    );
    let (_, ended) = device.feed(1, MOTOR_AT, A).state();
    assert_eq!(ended.expect("it ended").1, HoldProgress::Done);
    assert!(device.board.take_log().is_empty(), "once");
}

#[test]
fn a_silent_holder_is_lost_when_its_time_is_over() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    let own: &[(&[u32], &[u8])] = &[(&[0], &[5]), (&[2], &[7])];
    device.keep(MOTOR_AT, A, own);
    for _ in 0..3 {
        device.advance(400);
        assert!(device.feed(1, MOTOR_AT, A).held());
    }
    device.advance(499);
    assert!(device.board.take_log().is_empty());
    device.advance(1);
    assert_eq!(
        device.board.take_log(),
        // its own values, then the declared ones, which win
        with_own(
            &["forget 0", "forget 1", "set [0, 1, 0]=0", "step Lost"],
            &["set [0, 0]=5", "set [0, 2]=7"],
            &["set [0, 0]=0", "set [0, 2]=1"]
        )
    );
    let record = device.last(1, MOTOR_AT);
    assert_eq!(
        (record.event, record.progress),
        (HoldEvent::Lost, HoldProgress::Done)
    );
    assert_eq!(record.who, "bench");
}

/// As the hub says it for a program that is gone, and a person who ends a program's hold.
#[test]
fn a_holder_told_to_be_lost_is_lost_at_once() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.keep(MOTOR_AT, A, &[(&[2], &[7])]);
    let ended = device.end(1, MOTOR_AT, A, HoldEnd::Lost).ended_by();
    assert_eq!(ended, HoldEvent::Lost);
    assert_eq!(
        device.board.writes(),
        with_own(
            &["set [0, 1, 0]=0"],
            &["set [0, 2]=7"],
            &["set [0, 0]=0", "set [0, 2]=1"]
        )
    );
    // the safe state lies between two holders
    device.connect(2);
    device.take(2, MOTOR_AT, B, "next").granted();
}

/// The part a firmware copies, see the book.
async fn restart(device: &mut Device<NoTimed>) {
    let Device { server, board, .. } = device;
    // --8<-- [start:going_down]
    server.on_going_down(GoingDown::Reboot, board).await;
    server.disconnect(DisconnectReason::RequestByUser).await;
    // --8<-- [end:going_down]
}

async fn power_on(device: &mut Device<NoTimed>) {
    let Device { server, board, .. } = device;
    // --8<-- [start:start]
    let start = Start {
        cause: ResetCause::Watchdog,
        was_held: true,
    };
    server.on_device_start(start, board).await;
    // --8<-- [end:start]
}

#[test]
fn a_device_that_goes_down_ends_every_hold_and_stays_closed() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.take(2, OUTPUT_AT, B, "other").granted();
    device.keep(MOTOR_AT, A, &[(&[2], &[7])]);
    finish(restart(&mut device), || panic!("no steps to wait for"));
    let log = device.board.take_log();
    assert!(log.contains(&"step GoingDown(Reboot)".into()), "{log:?}");
    let writes: Vec<_> = log.iter().filter(|line| line.starts_with("set")).collect();
    // not the holder's own values
    assert_eq!(
        writes,
        [
            "set [0, 1, 0]=0",
            "set [0, 0]=0",
            "set [0, 2]=1",
            "set [1, 0, 0]=0"
        ]
    );
    assert!(device.connect(1));
    device.write(1, VOLTAGE, 9).refused_at(err_seq::HOLD_IN_USE);
    device
        .take(1, OUTPUT_AT, B, "x")
        .refused_at(err_seq::HOLD_IN_USE);

    // the update failed: the device goes on
    let start = Start {
        cause: ResetCause::Software,
        was_held: false,
    };
    device.start(start);
    device.board.take_log();
    device.write(1, VOLTAGE, 9).ran();
    device.take(1, MOTOR_AT, A, "bench").granted();
}

#[test]
fn going_down_waits_for_the_steps_until_their_limit() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device
        .board
        .steps
        .extend([Step::Again(Millis::new(30)); 50]);
    let before = device.clock.now();
    device.go_down(GoingDown::Update);
    let took = device.clock.now().saturating_duration_since(before);
    assert_eq!(took.as_millis(), 100, "the limit of the motor");
    assert_eq!(
        device.board.writes(),
        [&MOTOR_LOST[..], &["set [1, 0, 0]=0"][..]].concat()
    );
    assert_eq!(
        device.last(1, MOTOR_AT).progress,
        HoldProgress::StepLate,
        "and says so"
    );
}

/// Before any medium is up, from the parents to their children.
#[test]
fn a_start_writes_its_values_before_the_link_is_up() {
    let holds = new_holds();
    let (wire, clock) = (SharedWire::default(), HandClock::new());
    let server = bare_server(&wire, &clock).with_lifecycle(holds);
    let mut device = Device::new(server, Board::new(holds.gate()), wire, clock);
    finish(power_on(&mut device), || panic!("a start doesn't wait"));
    let log = device.board.take_log();
    let step = "step Start(Start { cause: Watchdog, was_held: true })";
    assert_eq!(log.iter().filter(|line| *line == step).count(), 1);
    let writes: Vec<_> = log.iter().filter(|line| line.starts_with("set")).collect();
    assert_eq!(
        writes,
        ["set [1, 0, 0]=0", "set [0, 0]=0", "set [0, 1, 0]=0"]
    );

    let mut device = device.on_the_medium();
    assert!(device.connect(1));
    device.write(1, VOLTAGE, 9).ran();
    assert_eq!(device.last(1, MOTOR_AT).event, HoldEvent::Start);
}

#[test]
fn a_holder_goes_on_with_its_hold_on_a_new_session() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.advance(300);
    // a goodbye without a word about the hold, then the program is back at another address
    device.disconnect(1);
    assert!(device.connect(3));
    assert!(device.feed(3, MOTOR_AT, A).held());
    device.advance(400);
    assert!(device.feed(3, MOTOR_AT, A).held());
    assert!(device.board.take_log().is_empty(), "nothing ran");
}

#[test]
fn a_holder_that_is_back_too_late_is_told_and_nothing_turns_on() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.disconnect(1);
    device.advance(700);
    assert_eq!(device.board.writes(), MOTOR_LOST);
    device.advance(300);
    device.connect(1);
    let (held, ended) = device.feed(1, MOTOR_AT, A).state();
    assert!(!held);
    assert_eq!(ended.expect("it ended").0, HoldEvent::Lost);
    assert_eq!(device.last(1, MOTOR_AT).ago.get().0, 300);
    device.write(1, SPEED, 9).refused_at(err_seq::HOLD_REQUIRED);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.write(1, SPEED, 9).ran();
}

#[test]
fn a_hold_ends_without_the_medium_too() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.wire.borrow_mut().up = false;
    device.run();
    device.advance(400);
    assert!(
        device.board.take_log().is_empty(),
        "a lost link isn't a lost hold"
    );
    device.advance(100);
    assert_eq!(device.board.writes(), MOTOR_LOST);
}

// Several clients

#[test]
fn a_viewer_that_leaves_changes_nothing() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.write(2, VOLTAGE, 9).ran();
    device.board.take_log();
    device.disconnect(2);
    device.advance(400);
    assert!(device.feed(1, MOTOR_AT, A).held());
    assert!(device.board.take_log().is_empty(), "the voltage stays too");
}

#[test]
fn a_viewer_sees_why_the_device_is_in_its_safe_state() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    let holder = device.describe(2, MOTOR_AT).holder;
    assert_eq!(holder.as_deref(), Some("bench"));
    for _ in 0..4 {
        device.advance(100);
        device.write(2, LED, 1).ran();
    }
    device.advance(100);
    assert!(
        device
            .board
            .writes()
            .ends_with(&MOTOR_LOST.map(String::from))
    );
    let description = device.describe(2, MOTOR_AT);
    assert_eq!(description.holder, None);
    let last = description.last.expect("it ended");
    assert_eq!((last.event, last.who.as_str()), (HoldEvent::Lost, "bench"));
}

#[test]
fn another_program_writes_what_is_held_and_the_hold_stays() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.write(2, SPEED, 3).ran();
    assert_eq!(device.board.take_log(), ["set [0, 0]=3"]);
    assert!(device.feed(1, MOTOR_AT, A).held());
}

#[test]
fn a_second_program_is_refused_by_name_over_and_under_the_hold() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    for at in [MOTOR_AT, BRIDGE_AT] {
        let error = device.take(2, at, B, "other");
        let error = error.refused_at(err_seq::HOLD_IN_USE);
        assert!(error.contains("bench"), "{at:?}: {error}");
    }
    device.end(1, MOTOR_AT, A, HoldEnd::Closed).state();

    device.take(2, BRIDGE_AT, B, "other").granted();
    let error = device.take(1, MOTOR_AT, A, "bench");
    let error = error.refused_at(err_seq::HOLD_IN_USE);
    assert!(error.contains("other"), "{error}");
    // each element of an array is a place of its own
    device.take(1, OUTPUT_AT, A, "bench").granted();
    device.take(2, &[1, 1], B, "other").granted();
    device
        .take(2, &[1, 2], B, "other")
        .refused_at(err_seq::HOLD_LEVEL);
}

#[test]
fn after_the_safe_state_only_a_level_that_needs_no_hold_takes_writes() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.take(1, OUTPUT_AT, A, "bench").granted();
    device.advance(2000);
    assert_eq!(
        device.board.writes(),
        [&MOTOR_LOST[..], &["set [1, 0, 0]=0"][..]].concat()
    );
    device.write(2, VOLTAGE, 9).ran();
    device.write(2, SPEED, 9).refused_at(err_seq::HOLD_REQUIRED);
    assert_eq!(device.board.writes(), ["set [1, 0, 0]=9"]);
}

#[test]
fn one_program_holds_levels_over_and_under_each_other() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    assert_eq!(device.take(1, BRIDGE_AT, A, "bench").granted(), 300);
    // the bridge has a time of its own: it is lost, and the motor goes on
    device.advance(200);
    assert!(device.feed(1, MOTOR_AT, A).held());
    device.advance(100);
    assert_eq!(
        device.board.take_log(),
        ["forget 0", "set [0, 1, 0]=0"],
        "the bridge alone"
    );
    assert!(device.feed(1, MOTOR_AT, A).held());
    assert_eq!(device.feed(1, BRIDGE_AT, A).ended_by(), HoldEvent::Lost);
    // still covered by the motor's hold
    device
        .take(2, BRIDGE_AT, B, "other")
        .refused_at(err_seq::HOLD_IN_USE);
    device.take(1, BRIDGE_AT, A, "bench").granted();
    device.write(1, SPEED, 4).ran();
    device.end(1, BRIDGE_AT, A, HoldEnd::Closed).state();
    device.write(1, SPEED, 5).ran();
}

/// However the outer hold ends, the level inside it keeps its own hold, its values and what waits for it.
#[test]
fn the_end_of_an_outer_hold_leaves_the_one_inside_it() {
    for how in [HoldEnd::Closed, HoldEnd::Lost] {
        for motor_first in [true, false] {
            let mut device = device();
            device.connect(1);
            device.connect(2);
            let mut order = [MOTOR_AT, BRIDGE_AT];
            if !motor_first {
                order.reverse();
            }
            for at in order {
                device.take(1, at, A, "bench").granted();
            }
            device.keep(BRIDGE_AT, A, &[(&[0], &[6])]);
            device.end(1, MOTOR_AT, A, how).ended_by();
            let log = device.board.take_log();
            assert!(!log.contains(&"forget 0".into()), "{how:?}: {log:?}");
            assert!(
                !log.iter().any(|line| line.contains("[0, 1, 0]")),
                "{log:?}"
            );
            assert!(log.contains(&"set [0, 0]=0".into()), "{log:?}");
            assert!(device.board.gate.is_held(BRIDGE), "{how:?}");
            assert!(!device.board.gate.is_held(MOTOR), "{how:?}");

            assert!(device.feed(1, BRIDGE_AT, A).held());
            device.write(1, BRIDGE_ON, 3).ran();
            let error = device.take(2, MOTOR_AT, B, "other");
            error.refused_at(err_seq::HOLD_IN_USE);
            // its own end comes at its own time, with the values it kept
            device.board.take_log();
            device.advance(300);
            let writes = with_own(&[], &["set [0, 1, 0]=6"], &["set [0, 1, 0]=0"]);
            assert_eq!(device.board.writes(), writes, "{how:?}");
            device.take(2, MOTOR_AT, B, "other").granted();
        }
    }
}

/// A level that must stop without a host can be given up while the hold around it goes on: it is still held.
#[test]
fn a_required_level_can_be_left_to_the_hold_around_it() {
    let mut levels = LEVELS.to_vec();
    let bridge = levels[0].hold.as_mut().expect("it can be held");
    bridge.required = true;
    let mut device = device();
    device.board.levels = levels.leak();
    device.connect(1);
    device.take(1, BRIDGE_AT, A, "bench").granted();
    device
        .end(1, BRIDGE_AT, A, HoldEnd::Leave)
        .refused_at(err_seq::HOLD_LEAVE);
    device.take(1, MOTOR_AT, A, "bench").granted();
    let left = device.end(1, BRIDGE_AT, A, HoldEnd::Leave).ended_by();
    assert_eq!(left, HoldEvent::Left);
    assert!(device.board.writes().is_empty());
    assert!(device.board.gate.is_held(BRIDGE), "by the motor's hold");
    device.advance(500);
    assert_eq!(device.board.writes(), MOTOR_LOST);
}

#[test]
fn an_outer_hold_that_runs_out_leaves_the_one_inside_it() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.take(1, BRIDGE_AT, A, "bench").granted();
    for _ in 0..4 {
        device.advance(200);
        assert!(device.feed(1, BRIDGE_AT, A).held());
    }
    assert_eq!(device.board.writes(), MOTOR_LOST[1..]);
    assert!(device.board.gate.is_held(BRIDGE));
    assert_eq!(device.feed(1, MOTOR_AT, A).ended_by(), HoldEvent::Lost);
}

#[test]
fn both_holds_lost_at_once_act_once_children_first() {
    for motor_first in [true, false] {
        let mut device = device();
        device.connect(1);
        let mut order = [MOTOR_AT, BRIDGE_AT];
        if !motor_first {
            order.reverse();
        }
        for at in order {
            device.take(1, at, A, "bench").granted();
        }
        device.keep(BRIDGE_AT, A, &[(&[0], &[6])]);
        device.advance(1000);
        let own_first = with_own(&[], &["set [0, 1, 0]=6"], &MOTOR_LOST);
        assert_eq!(device.board.writes(), own_first);
        assert_eq!(device.feed(1, BRIDGE_AT, A).ended_by(), HoldEvent::Lost);
        assert_eq!(device.feed(1, MOTOR_AT, A).ended_by(), HoldEvent::Lost);
        device.advance(1000);
        assert!(device.board.take_log().is_empty(), "nothing twice");
    }
}

#[test]
fn a_level_keeps_its_outputs_only_when_a_person_chose_it() {
    let holds = new_holds();
    let (wire, clock) = (SharedWire::default(), HandClock::new());
    let server = bare_server(&wire, &clock).with_lifecycle(holds);
    let device = Device::new(server, Board::new(holds.gate()), wire, clock);
    let mut device = device.on_the_medium();
    device.connect(1);
    let output = place(2);
    assert!(holds.set_without_host(output, WithoutHost::KeepGoing));
    device.take(1, OUTPUT_AT, A, "bench").granted();
    let terms = device.describe(1, OUTPUT_AT).terms.expect("it is held");
    assert_eq!(terms.without_host, WithoutHost::KeepGoing);
    device.advance(2000);
    assert!(device.board.writes().is_empty());
    assert_eq!(device.feed(1, OUTPUT_AT, A).ended_by(), HoldEvent::Left);

    holds.set_without_host(output, WithoutHost::Stop);
    device.take(1, OUTPUT_AT, A, "bench").granted();
    device.advance(2000);
    assert_eq!(device.board.writes(), ["set [1, 0, 0]=0"]);

    // the author of the motor doesn't allow it
    holds.set_without_host(MOTOR, WithoutHost::KeepGoing);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device
        .end(1, MOTOR_AT, A, HoldEnd::Leave)
        .refused_at(err_seq::HOLD_LEAVE);
    device.advance(500);
    assert_eq!(device.board.writes(), MOTOR_LOST);
}

// Security

#[test]
fn only_its_token_feeds_or_ends_a_hold() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    for how in [HoldEnd::Closed, HoldEnd::Lost] {
        assert_eq!(device.end(2, MOTOR_AT, B, how).state(), (false, None));
    }
    device
        .values(2, MOTOR_AT, B, &[(&[2], &[7])])
        .refused_at(if OWN_VALUES {
            err_seq::HOLD_IN_USE
        } else {
            err_seq::HOLD_LEVEL
        });
    device.advance(400);
    assert_eq!(device.feed(2, MOTOR_AT, B).state(), (false, None));
    assert!(device.board.take_log().is_empty());
    device.advance(100);
    assert_eq!(device.board.writes(), MOTOR_LOST, "B's word fed nothing");
}

#[test]
fn no_answer_shows_the_token() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device
        .take(2, MOTOR_AT, B, "other")
        .refused_at(err_seq::HOLD_IN_USE);
    device.describe(2, MOTOR_AT);
    device.end(1, MOTOR_AT, A, HoldEnd::Closed).state();
    device.describe(2, MOTOR_AT);
    let wire = device.wire.borrow();
    for (_, _, message) in &wire.to_hosts {
        for token in [A.to_le_bytes(), A.to_be_bytes()] {
            assert!(!message.windows(8).any(|bytes| bytes == token));
        }
    }
}

#[test]
fn a_forged_hello_or_goodbye_ends_the_session_and_not_the_hold() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.disconnect(1);
    assert!(device.connect(1));
    device.advance(400);
    assert!(device.board.take_log().is_empty());
    assert!(device.feed(1, MOTOR_AT, A).held());
}

#[test]
fn a_session_with_a_hold_is_never_put_out() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.advance(10);
    device.connect(2);
    // the session heard from longest ago is the holder's: the viewer has to go
    device.advance(10);
    assert!(device.connect(3));
    assert!(device.feed(1, MOTOR_AT, A).held());
    device.take(3, OUTPUT_AT, B, "other").granted();
    assert!(!device.connect(4), "every session has a hold");
    assert!(device.feed(1, MOTOR_AT, A).held());
    assert!(device.feed(3, OUTPUT_AT, B).held());

    // no longer once the hold ended
    device.end(3, OUTPUT_AT, B, HoldEnd::Closed).state();
    assert!(device.connect(4));
}

/// What arrived counts, however long it waited in the receive queue.
#[test]
fn a_hold_ends_only_after_the_receive_queue_was_read() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    let flood = u32::from(ww_device::lifecycle::LATE_MESSAGES_MAX) - 1;
    for _ in 0..flood {
        device.push_request(2, &write(0, LED, 1));
    }
    device.push_request(1, &hold(99, MOTOR_AT, &feed(A)));
    device.advance(600);
    assert!(device.answer(1, 99).held());
    assert!(!device.board.take_log().contains(&"step Lost".into()));
}

#[test]
fn a_flood_does_not_keep_a_level_from_its_safe_state() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    for _ in 0..500 {
        device.push_request(2, &write(0, LED, 1));
    }
    device.advance(600);
    let writes = device.board.writes();
    let stopped = writes.iter().position(|line| line == MOTOR_LOST[0]);
    let stopped = stopped.expect("the safe state");
    let late = usize::from(ww_device::lifecycle::LATE_MESSAGES_MAX);
    assert!(stopped <= late + 2, "after {stopped} messages");
    assert_eq!(writes.len(), 500 + MOTOR_LOST.len());
}

#[cfg(not(feature = "no-own-values"))]
#[test]
fn own_values_are_checked_when_they_are_sent() {
    let mut device = device();
    device.connect(1);
    device
        .values(1, MOTOR_AT, A, &[(&[2], &[7])])
        .refused_at(err_seq::HOLD_REQUIRED);
    device.take(1, MOTOR_AT, A, "bench").granted();
    let kept = device
        .values(
            1,
            MOTOR_AT,
            A,
            &[
                (&[2], &[7]),
                // no such property
                (&[5], &[7]),
                // of the bridge, which has a declaration of its own
                (&[1, 0], &[7]),
                // no value of its type
                (&[0], &[7, 7]),
            ],
        )
        .kept();
    assert_eq!(kept.kept.get().0, 1);
    let refused: Vec<_> = kept
        .refused
        .iter()
        .map(|refused| (refused.index.get().0, refused.error.err_seq()))
        .collect();
    assert_eq!(
        refused,
        [
            (1, err_seq::HOLD_VALUES_PATH),
            (2, err_seq::HOLD_VALUES_PATH),
            (3, err_seq::property::WRITE_DECODE)
        ]
    );

    // the device must not write it by itself, and the host can say so
    let kept = device.values(1, MOTOR_AT, A, &[(&[6], &[7])]).kept();
    assert_eq!(kept.kept.get().0, 0);
    let refused = kept.refused[0].error.to_string();
    let reason = "has an effect the device can't cause by itself";
    assert!(refused.contains(reason), "{refused}");
    assert!(!refused.contains("no property of the level"), "{refused}");

    // more than the device has room for: the rest is counted
    let many = [(&[2_u32][..], &[7_u8][..]); 30];
    let kept = device.values(1, MOTOR_AT, A, &many).kept();
    assert!(kept.kept.get().0 > 0);
    assert_eq!(kept.refused.len(), 8);
    let full = |site| site == err_seq::HOLD_VALUES_FULL;
    assert!(kept.refused.iter().all(|r| full(r.error.err_seq())));
    let all = kept.kept.get().0 + 8 + kept.more.get().0;
    assert_eq!(all, 30);

    // an empty list takes them back
    assert_eq!(device.values(1, MOTOR_AT, A, &[]).kept().kept.get().0, 0);
    device.advance(500);
    assert_eq!(device.board.writes(), MOTOR_LOST);
}

// The order and the limits of an action

#[test]
fn steps_run_until_done_and_the_levels_take_nothing_else_meanwhile() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.board.waits = true;
    device.board.steps.extend([Step::Again(Millis::new(20)); 2]);
    device.advance(500);
    assert_eq!(device.board.writes(), ["set [0, 1, 0]=0"]);
    // the child is done, and still closed
    for path in [SPEED, BRIDGE_ON] {
        device.write(2, path, 9).refused_at(err_seq::HOLD_IN_USE);
    }
    // to a program that was just lost, its own name would say nothing
    for (host, token, who) in [(1, A, "bench"), (2, B, "other")] {
        let error = device.take(host, MOTOR_AT, token, who);
        let error = error.refused_at(err_seq::HOLD_IN_USE);
        assert!(error.contains("the way to its safe state"), "{error}");
        assert!(!error.contains("bench"), "{error}");
    }
    let record = device.last(2, MOTOR_AT);
    assert_eq!(record.progress, HoldProgress::Acting);
    // the rest of the device goes on
    device.write(2, VOLTAGE, 9).ran();
    device.advance(20);
    assert_eq!(device.board.writes(), ["set [1, 0, 0]=9"]);
    device.advance(20);
    assert_eq!(device.board.writes(), MOTOR_LOST[1..]);
    device.write(2, BRIDGE_ON, 1).ran();
    device.take(2, MOTOR_AT, B, "other").granted();
}

#[test]
fn the_values_are_written_when_the_steps_fail_or_take_too_long() {
    let failed: &[Step] = &[Step::Again(Millis::new(20)), Step::Failed];
    let late: &[Step] = &[Step::Again(Millis::new(40)); 50];
    for (steps, says) in [
        (failed, HoldProgress::StepFailed),
        (late, HoldProgress::StepLate),
    ] {
        let mut device = device();
        device.connect(1);
        device.take(1, MOTOR_AT, A, "bench").granted();
        device.board.steps.extend(steps);
        device.advance(500);
        for _ in 0..10 {
            device.advance(10);
        }
        assert_eq!(device.board.writes(), MOTOR_LOST, "{says:?}");
        assert_eq!(device.last(1, MOTOR_AT).progress, says);
    }
}

#[test]
fn a_refused_value_is_noted_and_the_rest_written() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.keep(MOTOR_AT, A, &[(&[0], &[5])]);
    device.board.refuses = Some(SPEED);
    device.advance(500);
    assert_eq!(
        device.board.take_log()[3..],
        with_own(
            &["step Lost"],
            &["refuse [0, 0]=5"],
            &["refuse [0, 0]=0", "set [0, 2]=1"]
        )
    );
    let record = device.last(1, MOTOR_AT);
    assert_eq!(record.progress, HoldProgress::Done);
    let failed: Vec<_> = record.failed.iter().map(|write| write.declared).collect();
    let both = if OWN_VALUES {
        &[false, true][..]
    } else {
        &[true]
    };
    if REPORT {
        assert_eq!((failed.as_slice(), record.more.get().0), (both, 0));
    } else {
        // counted all the same
        assert_eq!((failed.len(), record.more.get().0), (0, both.len() as u32));
    }
    for write in &record.failed {
        assert_eq!(write.error.err_seq(), 7);
        let path: Vec<_> = write.path.iter().map(|id| id.get().0).collect();
        assert_eq!(path, [0], "from the level on");
    }
}

#[test]
fn a_level_says_what_it_does_without_its_host() {
    let mut device = device();
    device.connect(1);
    let description = device.describe(1, MOTOR_AT);
    let terms = description.terms.expect("it can be held");
    assert!(terms.required);
    assert_eq!((terms.time.get().0, terms.time_max.get().0), (500, 1000));
    if !REPORT {
        assert!(description.values.is_empty());
        return;
    }
    let values: Vec<_> = description
        .values
        .iter()
        .map(|value| (value.event, value.path[0].get().0, value.value[0]))
        .collect();
    assert_eq!(
        values,
        [
            (HoldEvent::Closed, 0, 0),
            (HoldEvent::Lost, 0, 0),
            (HoldEvent::Lost, 2, 1),
            (HoldEvent::GoingDown, 0, 0),
            (HoldEvent::GoingDown, 2, 1),
            (HoldEvent::Start, 0, 0)
        ]
    );
}

// Nothing that waited runs after the safe state

/// The shared time when the device's clock is at 0.
const EPOCH_MS: u64 = 1_700_000_000_000;

type Shared = Box<dyn Fn() -> SharedTime>;

fn shared_time(clock: &HandClock) -> Shared {
    let time = clock.clone();
    Box::new(move || SharedTime::Locked(UnixMicros::from_raw((EPOCH_MS + time.0.get()) * 1000)))
}

fn timed_server(
    wire: &SharedWire,
    clock: &HandClock,
    holds: &'static dyn HoldTable,
) -> TestServer<impl TimedRequests + use<>> {
    let queue = leak(AtQueue::<4, 64>::new());
    bare_server(wire, clock)
        .with_timed(queue, shared_time(clock))
        .with_lifecycle(holds)
}

/// `kind` at the time `ms` of the device's clock.
fn at(seq: u32, ms: u64, path: &[u32], kind: &RequestKind<'_>) -> Vec<u8> {
    let path = indices(path);
    let request = Request {
        seq: UVlq32Backfill(0),
        priority: Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: PathKind::Absolute {
            path: RefVec::Slice { slice: &path },
        },
        kind: RequestKind::At {
            t: UnixMicros::from_raw((EPOCH_MS + ms) * 1000),
            kind: RefBox::new(kind),
        },
    };
    let mut buf = [0; 128];
    let len = request.to_ww_bytes(&mut buf).unwrap().len();
    if seq == 0 {
        return buf[..len].to_vec();
    }
    Request::set_seq(&mut buf[..len], seq).unwrap().to_vec()
}

#[test]
fn a_timed_request_for_the_level_is_dropped_and_answered() {
    let holds = new_holds();
    let (wire, clock) = (SharedWire::default(), HandClock::new());
    let server = timed_server(&wire, &clock, holds);
    let device = Device::new(server, Board::new(holds.gate()), wire, clock);
    let mut device = device.on_the_medium();
    device.connect(1);
    device.connect(2);
    device.take(1, OUTPUT_AT, A, "bench").granted();
    let due = device.clock.0.get() + 2500;
    let on = write(0, VOLTAGE, 9);
    let on = Request::from_ww_bytes(&on).unwrap().kind;
    // whoever sent it: a write of the level, a commit above it, and two that have nothing to do with it
    device.push_request(1, &at(101, due, VOLTAGE, &on));
    device.push_request(2, &at(102, due, &[], &RequestKind::Commit));
    device.push_request(2, &at(103, due, LED, &on));
    device.push_request(2, &at(104, due, VOLTAGE, &RequestKind::Read));
    device.run();
    assert!(device.board.take_log().is_empty(), "they wait");

    device.advance(2000);
    assert_eq!(device.board.writes(), ["set [1, 0, 0]=0"]);
    for (host, seq) in [(1, 101), (2, 102)] {
        let error = device.answer(host, seq).refused_at(err_seq::HOLD_IN_USE);
        assert!(error.contains("bench"), "{error}");
    }
    for seq in [103, 104] {
        assert_eq!(device.find_answer(2, seq), None, "{seq} still waits");
    }
    device.advance(1000);
    let mut log = device.board.take_log();
    log.sort();
    assert_eq!(log, ["read [1, 0, 0]", "set [2, 0]=9"]);
}

/// The end of an outer hold drops what waits for its own level, not for the one that is still held inside it.
#[test]
fn a_timed_request_for_a_level_that_is_still_held_stays() {
    let holds = new_holds();
    let (wire, clock) = (SharedWire::default(), HandClock::new());
    let server = timed_server(&wire, &clock, holds);
    let device = Device::new(server, Board::new(holds.gate()), wire, clock);
    let mut device = device.on_the_medium();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.take(1, BRIDGE_AT, A, "bench").granted();
    let due = device.clock.0.get() + 200;
    let on = write(0, VOLTAGE, 9);
    let on = Request::from_ww_bytes(&on).unwrap().kind;
    device.push_request(1, &at(101, due, BRIDGE_ON, &on));
    device.push_request(1, &at(102, due, SPEED, &on));
    device.push_request(1, &at(103, due, &[], &RequestKind::Commit));
    device.run();
    device.end(1, MOTOR_AT, A, HoldEnd::Lost).ended_by();
    assert_eq!(device.board.writes(), MOTOR_LOST[1..]);
    for seq in [102, 103] {
        device.answer(1, seq).refused_at(err_seq::HOLD_IN_USE);
    }
    device.advance(200);
    device.answer(1, 101).ran();
    assert_eq!(device.board.writes(), ["set [0, 1, 0]=9"]);
}

/// A device with two media: the request waits on the other one than the hold.
#[test]
fn a_request_that_waits_on_another_server_is_dropped() {
    let holds = new_holds();
    let clock = HandClock::new();
    let (usb, can) = (SharedWire::default(), SharedWire::default());
    let server = bare_server(&usb, &clock).with_lifecycle(holds);
    let mut holder =
        Device::new(server, Board::new(holds.gate()), usb, clock.clone()).on_the_medium();
    let server = timed_server(&can, &clock, holds);
    let mut other = Device::new(server, Board::new(holds.gate()), can, clock).on_the_medium();
    holder.connect(1);
    other.connect(1);
    holder.take(1, OUTPUT_AT, A, "bench").granted();
    let due = other.clock.0.get() + 2100;
    let on = write(0, VOLTAGE, 9);
    let on = Request::from_ww_bytes(&on).unwrap().kind;
    other.push_request(1, &at(101, due, VOLTAGE, &on));
    other.run();

    holder.advance(2000);
    assert_eq!(holder.board.writes(), ["set [1, 0, 0]=0"]);
    // it is due when the server is asked next
    other.advance(200);
    assert!(other.board.take_log().is_empty());
    other.answer(1, 101).refused_at(err_seq::HOLD_IN_USE);
    // what comes after the safe state is a new command
    other.write(1, VOLTAGE, 4).ran();
}

#[test]
fn staged_values_are_dropped_and_a_late_commit_applies_nothing() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, OUTPUT_AT, A, "bench").granted();
    device.write(1, STAGED, 9).ran();
    assert_eq!(device.board.staged, [9]);
    device.advance(2000);
    assert_eq!(
        device.board.take_log(),
        ["forget 2", "set [1, 0, 0]=0"],
        "dropped before anything is written"
    );
    device
        .ask(2, |seq| plain(seq, &[], PlainKind::Commit))
        .ran();
    assert!(device.board.take_log().is_empty());
}

/// What the ended holder still has on the way is behind its end: a level that needs a hold refuses it.
#[test]
fn what_is_still_in_the_link_is_refused() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    let (token, how) = (HoldToken::from_random(A), HoldEnd::Lost);
    device.push_request(1, &hold(100, MOTOR_AT, &HoldOp::End { token, how }));
    device.push_request(1, &write(101, SPEED, 9));
    device.push_request(1, &write(102, BRIDGE_ON, 9));
    // the bridge needs no hold of its own, but it is closed until the action is over
    device.board.steps.extend([Step::Again(Millis::new(20))]);
    device.run();
    device.advance(20);
    assert_eq!(device.board.writes(), MOTOR_LOST);
    for seq in [101, 102] {
        device.answer(1, seq).refused_at(err_seq::HOLD_IN_USE);
    }
}

/// The server a hold was taken on is gone: another one of the device brings the level to its safe state.
#[test]
fn another_server_acts_for_one_that_is_gone() {
    let holds = new_holds();
    let clock = HandClock::new();
    let (usb, can) = (SharedWire::default(), SharedWire::default());
    let server = bare_server(&usb, &clock).with_lifecycle(holds);
    let mut holder =
        Device::new(server, Board::new(holds.gate()), usb, clock.clone()).on_the_medium();
    let server = bare_server(&can, &clock).with_lifecycle(holds);
    let mut other = Device::new(server, Board::new(holds.gate()), can, clock).on_the_medium();
    holder.connect(1);
    holder.take(1, MOTOR_AT, A, "bench").granted();
    other.advance(500);
    assert!(
        other.board.take_log().is_empty(),
        "the holder's server acts"
    );
    drop(holder);
    other.run();
    assert_eq!(other.board.writes(), MOTOR_LOST);
}

// The blocking server

/// Takes every packet.
pub(crate) struct NoSink;

impl blocking::PacketSink for NoSink {
    type Error = ();
    type Framing = UsbFraming;

    fn write_packet(&mut self, _packet: &[u8]) -> Result<(), ()> {
        Ok(())
    }
}

impl blocking::LimitWait for NoSink {
    /// Nothing to limit: packets are dropped at once.
    fn limit_wait(&mut self, _until: Option<ww_device::Instant>) {}

    fn now(&self) -> Option<ww_device::Instant> {
        None
    }
}

pub(crate) type BlockingServer = blocking::Server<'static, NoSink, (), WithHolds<NoTimed>>;

/// A blocking server with `holds`, whatever backend it is given.
pub(crate) fn blocking_server(holds: &'static dyn HoldTable) -> BlockingServer {
    let server = blocking::Server::new(
        config(),
        NoSink,
        leak([0; 64]),
        leak([0; 576]),
        leak([0; 512]),
        leak([0; 512]),
    );
    server.with_lifecycle(holds)
}

fn blocking_device() -> (BlockingServer, Board) {
    let holds = new_holds();
    (blocking_server(holds), Board::new(holds.gate()))
}

pub(crate) fn receive(
    server: &mut BlockingServer,
    board: &mut impl WireWeaverApiBackend<Medium = ()>,
    ms: u64,
    message: &Message<'_>,
) {
    let mut buf = [0; 512];
    let (kind, payload) = message.encode(&mut buf).unwrap();
    server.on_message(Instant::from_millis(ms), kind, payload, board);
}

pub(crate) fn blocking_link_up(
    server: &mut BlockingServer,
    board: &mut impl WireWeaverApiBackend<Medium = ()>,
    ms: u64,
) {
    server.on_transport_up(Instant::from_millis(ms));
    let hello = Hello::new(Role::Host, ww_client_server::GENERATION, 5);
    receive(server, board, ms, &Message::Hello(hello));
    let setup = LinkSetup {
        host_user_version: lifecycle_api::BENCH_FULL_GID,
        host_max_message_len: 512,
        token: 5,
        client_meta: None,
        host_user_wire: Some(lifecycle_api::BENCH_WIRE_VERSION),
        host_model_wire: None,
    };
    receive(server, board, ms, &Message::LinkSetup(setup));
    assert!(server.is_up());
}

#[test]
fn a_blocking_server_brings_a_lost_level_to_its_safe_state() {
    let (mut server, mut board) = blocking_device();
    blocking_link_up(&mut server, &mut board, 100);
    let bytes = &hold(1, MOTOR_AT, &take(A, "bench"));
    receive(
        &mut server,
        &mut board,
        100,
        &Message::Data { channel: 0, bytes },
    );
    assert_eq!(server.timed_timeout(), Some(Instant::from_millis(600)));
    let bytes = &hold(2, MOTOR_AT, &feed(A));
    receive(
        &mut server,
        &mut board,
        300,
        &Message::Data { channel: 0, bytes },
    );
    assert_eq!(server.timed_timeout(), Some(Instant::from_millis(800)));

    // the medium is down meanwhile
    server.on_transport_down();
    server.poll_timed(Instant::from_millis(799), &mut board);
    assert!(board.take_log().is_empty());
    board.steps.push_back(Step::Again(Millis::new(20)));
    server.poll_timed(Instant::from_millis(800), &mut board);
    assert_eq!(board.writes(), ["set [0, 1, 0]=0"]);
    assert_eq!(server.timed_timeout(), Some(Instant::from_millis(820)));
    server.poll_timed(Instant::from_millis(820), &mut board);
    assert_eq!(board.writes(), MOTOR_LOST[1..]);
    assert_eq!(server.timed_timeout(), None);
}

#[test]
fn a_blocking_server_starts_and_goes_down() {
    let (mut server, mut board) = blocking_device();
    let start = Start {
        cause: ResetCause::PowerOn,
        was_held: false,
    };
    server.on_device_start(Instant::from_millis(1), start, &mut board);
    assert_eq!(
        board.writes(),
        ["set [1, 0, 0]=0", "set [0, 0]=0", "set [0, 1, 0]=0"]
    );
    blocking_link_up(&mut server, &mut board, 100);
    let bytes = &hold(1, MOTOR_AT, &take(A, "bench"));
    receive(
        &mut server,
        &mut board,
        100,
        &Message::Data { channel: 0, bytes },
    );

    board.steps.extend([Step::Again(Millis::new(20)); 2]);
    let clock = Cell::new(200);
    let now = || Instant::from_millis(clock.replace(clock.get() + 1));
    server.on_going_down(GoingDown::Reboot, now, &mut board);
    assert!((240..=250).contains(&clock.get()), "{}", clock.get());
    assert_eq!(
        board.writes(),
        [&MOTOR_LOST[..], &["set [1, 0, 0]=0"][..]].concat()
    );
    let bytes = &write(2, SPEED, 9);
    receive(
        &mut server,
        &mut board,
        300,
        &Message::Data { channel: 0, bytes },
    );
    assert!(board.take_log().is_empty(), "closed until it starts again");
}
