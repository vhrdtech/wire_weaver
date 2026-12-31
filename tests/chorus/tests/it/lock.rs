//! The lock of a node (CBUS-26): what a locked board refuses in a session and on the bus, on the async and the blocking
//! server. The lock has a clock of its own, which only the test moves.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use chorus::locked_board::{self, BlockingLockedBoard, LockedBoard, Ran, TABLE, VALVE};
use tokio::task::LocalSet;
use wire_weaver::NodeId;
use wire_weaver::call::ErrorKind as CallErrorKind;
use wire_weaver::lifecycle::{Instant, ResetCause};
use wire_weaver::lock::{
    AccessMode, BUTTON_WINDOW_DEFAULT, LockClosed, NodeLock, START_WINDOW_DEFAULT,
};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver_client::can::{CanBus, CanBusConfig};
use wire_weaver_client::{ClientConfig, Commander, StreamError, WwClient};
use ww_can_sim::{BitRate, Bus, BusConfig, Driver, NodeConfig};
use ww_chorus::{ChorusErrorOwned, ChorusMessage, ChorusMessageOwned, Destination, Node, Received};
use ww_client_server::held::SharedTime;
use ww_client_server::{ErrorKindOwned, err_seq};
use ww_device::blocking::Server;
use ww_device::can::{CanSink, CanSource};
use ww_device::transport::{Addressed, PacketSource, ReceivedFrame, RxFramer};
use ww_device::{Clock, FramedRx, FramedTx, LinkConfig};
use ww_framer::can::CanHeadBits;
use ww_link::CanFraming;
use ww_link::can::{ALL, AnonymousId, CanSender, SourceId};
use ww_si::Millis;

use crate::blocking::{MAILBOXES, SuperLoop};
use crate::bus::{
    Board, BusClock, HOST, Host, HostInterface, MESSAGE, Seen, Served, Switches, controller,
    node_id, serve, shared_time,
};
use crate::message::{at, item, read, write};

const BOARD: u8 = 5;

/// `true` as a value.
const ON: &[u8] = &[0x80];

/// The items of the valve: name, resource id, whether it is written, whether it leaves a lasting change.
const ITEMS: [(&str, u32, bool, bool); 10] = [
    ("setpoint", 0, true, false),
    ("stop", 1, false, false),
    ("save", 2, false, true),
    ("erase", 3, false, true),
    ("burn", 4, false, true),
    ("restart", 5, false, true),
    ("reversed", 6, true, true),
    ("publish", 7, false, false),
    ("measure", 8, false, false),
    ("lift", 9, false, false),
];

thread_local! {
    static NOW_MS: Cell<u64> = const { Cell::new(0) };
}

fn now() -> Instant {
    Instant::from_millis(NOW_MS.get())
}

/// A lock of a board that starts at 0 on the lock's clock.
fn lock(mode: AccessMode, cause: ResetCause) -> &'static NodeLock {
    NOW_MS.set(0);
    let lock: &'static NodeLock = Box::leak(Box::new(NodeLock::new(now)));
    lock.start(mode, cause);
    lock
}

// --8<-- [start:firmware]
static LOCK: NodeLock = NodeLock::new(now);

/// Once, before a host can reach the device: `kept` is the mode from the settings.
fn on_start(kept: AccessMode, cause: ResetCause) {
    LOCK.start(kept, cause);
}

fn on_button() {
    LOCK.open_for(BUTTON_WINDOW_DEFAULT);
}

/// A person chose another mode. The settings take it only when this returns `Ok`.
fn on_mode(mode: AccessMode) -> Result<(), LockClosed> {
    LOCK.set_mode(mode)
}
// --8<-- [end:firmware]

// --8<-- [start:trial]
/// `on_trial` is what the bootloader says: the next reset brings back the old image, unless someone confirms this one.
fn on_start_with_updates(lock: &NodeLock, kept: AccessMode, cause: ResetCause, on_trial: bool) {
    lock.start(kept, cause);
    if on_trial {
        // only an update that the lock permitted brings one on
        lock.open_for(TRIAL_WINDOW);
    }
}

/// As long as the host may take to come back and check the new image.
const TRIAL_WINDOW: Millis<u32> = Millis::new(120_000);
// --8<-- [end:trial]

/// The software reset after an update closes the lock, and the host still has to confirm the image.
#[test]
fn an_image_on_trial_opens_the_lock() {
    NOW_MS.set(0);
    let lock = NodeLock::new(now);
    on_start_with_updates(&lock, AccessMode::Locked, ResetCause::Software, true);
    assert_eq!(lock.mode(), AccessMode::Locked);
    NOW_MS.set(u64::from(TRIAL_WINDOW.get()) - 1);
    assert!(lock.permits_lasting_change());
    NOW_MS.set(TRIAL_WINDOW.get().into());
    assert!(!lock.permits_lasting_change());

    // the start after the confirm
    on_start_with_updates(&lock, AccessMode::Locked, ResetCause::Software, false);
    assert!(!lock.permits_lasting_change());
}

#[test]
fn a_firmware_opens_its_lock_with_a_button() {
    on_start(AccessMode::Locked, ResetCause::Software);
    assert_eq!(on_mode(AccessMode::Open), Err(LockClosed));
    assert!(!LOCK.permits_lasting_change());
    on_button();
    assert_eq!(on_mode(AccessMode::Open), Ok(()));
    assert_eq!(LOCK.mode(), AccessMode::Open);
}

impl Board for LockedBoard {
    const TABLE: &'static ww_chorus::Table = &TABLE;

    fn show(&self, _seen: &mut Seen, _now: u64) {}

    fn owes_an_answer(&self) -> bool {
        false
    }

    async fn answer_later(&mut self, _out: &mut impl EventOut) {}

    fn config() -> LinkConfig<'static> {
        link_config()
    }
}

fn link_config() -> LinkConfig<'static> {
    LinkConfig::new(
        chorus_node_api::locked_board::LOCKED_BOARD_FULL_GID,
        chorus_node_api::locked_board::LOCKED_BOARD_WIRE_VERSION,
        locked_board::api_impl::api_hash(),
        locked_board::api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    )
}

async fn serve_blocking(bus: Bus, mut board: BlockingLockedBoard) {
    let id = node_id(BOARD);
    let sim = controller(&bus, id, MAILBOXES);
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MESSAGE + 8]);
    let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
    let mut node = Node::<8, 4, 64, 2>::new(&TABLE);
    let mut server = Server::on_bus::<_, 3>(
        link_config(),
        CanSink::<_, CanFraming>::new(Driver::new(sim.clone()), id),
        CanSource::<(), 64, 3, CanFraming>::new((), id).with_groups(),
        &mut frame,
        &mut assembly,
        &mut scratch,
        &mut event_scratch,
    )
    .with_chorus(&mut node, shared_time(bus.clone()));
    let mut turns = SuperLoop::new(Driver::new(sim), BusClock(bus));
    loop {
        turns.turn(&mut server, &mut board, None).await;
    }
}

struct Client {
    cmd: Commander,
}

impl WwClient for Client {
    fn default_config() -> ClientConfig {
        ClientConfig::default()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Client { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        chorus_node_api :: locked_board :: LockedBoard for super::Client,
        client = "std_client",
    );
}

/// What became of a request: `None` when it ran.
type Outcome = Option<CallErrorKind>;

fn outcome<T>(result: Result<T, wire_weaver_client::Error>) -> Outcome {
    result.err().map(|e| e.call_kind())
}

/// A board with a lock, a host with a session and one that speaks Chorus.
struct Bench {
    bus: Bus,
    ran: Ran,
    client: Client,
    host: Host,
    _can: CanBus,
}

impl Bench {
    async fn new(served: Served, lock: &'static NodeLock) -> Self {
        let bus = Bus::new(BusConfig::classic(BitRate::M1));
        let ran = Ran::default();
        let shown = Rc::clone(&ran);
        match served {
            Served::Async => {
                let board = LockedBoard::new(lock, shown);
                let seen = Rc::default();
                let board = serve::<2, _>(bus.clone(), BOARD, |_| {}, board, seen);
                tokio::task::spawn_local(board);
            }
            Served::Blocking | Served::Owned => {
                let board = BlockingLockedBoard::new(lock, shown);
                tokio::task::spawn_local(serve_blocking(bus.clone(), board));
            }
        }
        let node = bus.attach(NodeConfig {
            rx_fifo_len: 32,
            ..NodeConfig::default()
        });
        // one name per bench: a test has several
        static BENCHES: AtomicU32 = AtomicU32::new(0);
        let name = format!("lock {}", BENCHES.fetch_add(1, Ordering::Relaxed));
        let interface = HostInterface(node, Switches::default());
        let can = CanBus::attach(&name, interface, CanBusConfig::new()).unwrap();
        let config = Client::config(|c| {
            c.can(&name, node_id(BOARD))
                .resolver(tests_common::resolver())
        });
        let client = config.connect().await.expect("connect");
        let host = Host::new(&bus, HOST);
        Bench {
            bus,
            ran,
            client,
            host,
            _can: can,
        }
    }

    /// Asks for every item in the session, and says what became of each.
    async fn in_session(&self) -> Vec<Outcome> {
        let valve = self.client.valve();
        vec![
            outcome(valve.write_setpoint(true).write().await),
            outcome(valve.stop().call().await),
            outcome(valve.save().call().await),
            outcome(valve.erase().call().await),
            outcome(valve.burn().call().await),
            outcome(valve.restart().call().await),
            outcome(valve.write_reversed(true).write().await),
            outcome(valve.publish().call().await),
            outcome(valve.measure().call().await),
            outcome(valve.lift().call().await),
        ]
    }

    /// Asks for every item on the bus, and says what became of each.
    async fn on_bus(&mut self) -> Vec<Outcome> {
        let mut outcomes = vec![];
        for (name, id, is_write, _) in ITEMS {
            let answers = self.host.ask(BOARD, request(7, id, is_write)).await;
            let [(BOARD, answer)] = &answers[..] else {
                panic!("not one answer to {name}: {answers:?}");
            };
            outcomes.push(match answer {
                ChorusMessageOwned::Value { .. } => None,
                ChorusMessageOwned::Refused {
                    error: ChorusErrorOwned::Request(error),
                    ..
                } => {
                    assert_eq!(error.err_seq.0, err_seq::REQUEST_DENIED, "{name}");
                    let ErrorKindOwned::Denied { reason: Some(why) } = &error.kind else {
                        panic!("{name}: {error:?}");
                    };
                    assert!(why.contains("locked"), "{why}");
                    Some(CallErrorKind::Denied)
                }
                other => panic!("{name}: {other:?}"),
            });
        }
        outcomes
    }

    /// Both ways to the board: each lasting change is refused or taken, the rest always runs.
    async fn check(&mut self, takes_lasting: bool) {
        let expected: Vec<Outcome> = ITEMS
            .iter()
            .map(|(.., lasting)| (*lasting && !takes_lasting).then_some(CallErrorKind::Denied))
            .collect();
        let runs: Vec<&str> = ITEMS
            .iter()
            .filter(|(.., lasting)| !lasting || takes_lasting)
            .map(|(name, ..)| *name)
            .collect();
        assert_eq!(self.in_session().await, expected, "Data0");
        assert_eq!(self.ran.take(), runs, "Data0");
        assert_eq!(self.on_bus().await, expected, "Data1");
        assert_eq!(self.ran.take(), runs, "Data1");
    }

    /// Sends a message that nobody answers, and returns what ran.
    async fn silent(&mut self, to: u8, message: ChorusMessage<'_>) -> Vec<&'static str> {
        let answers = self.host.ask(to, message).await;
        assert!(answers.is_empty(), "{answers:?}");
        self.ran.take()
    }
}

fn request(seq: u32, id: u32, is_write: bool) -> ChorusMessage<'static> {
    if is_write {
        return write(seq, item(VALVE, id), ON);
    }
    ChorusMessage::Call {
        seq: UNib32(seq),
        target: item(VALVE, id),
        args: TailBytes(&[]),
    }
}

async fn on_both(scenario: impl AsyncFn(Served)) {
    for served in [Served::Async, Served::Blocking] {
        println!("board: {served:?}");
        LocalSet::new().run_until(scenario(served)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_locked_board_refuses_lasting_changes_alone() {
    on_both(async |served| {
        let lock = lock(AccessMode::Locked, ResetCause::Software);
        let mut bench = Bench::new(served, lock).await;
        bench.check(false).await;

        // reads are free, also of what is kept
        let valve = bench.client.valve();
        assert!(valve.read_setpoint().read().await.unwrap());
        assert!(valve.read_reversed().read().await.unwrap());
        for id in [0, 6] {
            let answers = bench.host.ask(BOARD, read(3, item(VALVE, id))).await;
            let [(BOARD, ChorusMessageOwned::Value { data, .. })] = &answers[..] else {
                panic!("not one value: {answers:?}");
            };
            assert_eq!(data.0, ON);
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_open_board_takes_everything_as_before() {
    on_both(async |served| {
        let lock = lock(AccessMode::Open, ResetCause::Software);
        Bench::new(served, lock).await.check(true).await;
    })
    .await;
}

/// The button opens the lock for its time, on the lock's own clock.
#[tokio::test(start_paused = true)]
async fn the_button_opens_the_lock_for_its_time() {
    on_both(async |served| {
        let lock = lock(AccessMode::Locked, ResetCause::Software);
        let mut bench = Bench::new(served, lock).await;
        lock.open_for(BUTTON_WINDOW_DEFAULT);
        bench.check(true).await;
        NOW_MS.set(u64::from(BUTTON_WINDOW_DEFAULT.get()) - 1);
        bench.check(true).await;
        NOW_MS.set(BUTTON_WINDOW_DEFAULT.get().into());
        bench.check(false).await;
    })
    .await;
}

/// Power-on opens the lock for its window. A request can bring on a software reset, so that opens nothing.
#[tokio::test(start_paused = true)]
async fn only_power_on_opens_the_lock_by_itself() {
    on_both(async |served| {
        let powered = lock(AccessMode::Locked, ResetCause::PowerOn);
        let mut bench = Bench::new(served, powered).await;
        bench.check(true).await;
        NOW_MS.set(START_WINDOW_DEFAULT.get().into());
        bench.check(false).await;

        for cause in [
            ResetCause::Software,
            ResetCause::Watchdog,
            ResetCause::Fault,
            ResetCause::Pin,
            ResetCause::BrownOut,
            ResetCause::Unknown,
        ] {
            let restarted = lock(AccessMode::Locked, cause);
            assert!(!restarted.is_open(), "{cause:?}");
            Bench::new(served, restarted).await.check(false).await;
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn another_mode_needs_the_open_lock() {
    on_both(async |served| {
        let lock = lock(AccessMode::Locked, ResetCause::Software);
        let mut bench = Bench::new(served, lock).await;
        assert_eq!(lock.set_mode(AccessMode::Open), Err(LockClosed));
        bench.check(false).await;
        lock.open_for(BUTTON_WINDOW_DEFAULT);
        assert_eq!(lock.set_mode(AccessMode::Open), Ok(()));
        lock.close();
        bench.check(true).await;
        // nor does a program lock a board that is open
        assert_eq!(lock.set_mode(AccessMode::Locked), Err(LockClosed));
        bench.check(true).await;
    })
    .await;
}

/// A lasting change that asks for no reply is ignored in both modes; to all boards at once it needs none.
#[tokio::test(start_paused = true)]
async fn a_lasting_change_to_one_board_needs_a_reply() {
    on_both(async |served| {
        let lock = lock(AccessMode::Open, ResetCause::Software);
        let mut bench = Bench::new(served, lock).await;
        for (name, id, is_write, lasting) in ITEMS {
            let ran = bench.silent(BOARD, request(0, id, is_write)).await;
            assert_eq!(ran.is_empty(), lasting, "{name}: {ran:?}");
            let ran = bench.silent(ALL, request(0, id, is_write)).await;
            assert_eq!(ran, [name], "to all");

            // also when it comes in a request for a later time
            let inner = request(0, id, is_write);
            let t = crate::bus::EPOCH + BusClock(bench.bus.clone()).now().as_micros() + 5_000;
            let ran = bench.silent(BOARD, at(0, t, &inner)).await;
            assert_eq!(ran.is_empty(), lasting, "{name} later: {ran:?}");
        }

        // locked, the request to all is refused as well
        lock.open_for(BUTTON_WINDOW_DEFAULT);
        lock.set_mode(AccessMode::Locked).unwrap();
        lock.close();
        for (name, id, is_write, lasting) in ITEMS {
            let ran = bench.silent(ALL, request(0, id, is_write)).await;
            assert_eq!(ran.is_empty(), lasting, "{name}: {ran:?}");
        }
    })
    .await;
}

fn is_denied(error: &StreamError) -> bool {
    matches!(error, StreamError::Other(e) if e.call_kind() == CallErrorKind::Denied)
}

/// The lock is asked when the session of a credit sink starts: the transfer then finishes, also when
/// another program takes it up. The next one is refused at its open, which the host hears at once.
#[tokio::test(start_paused = true)]
async fn a_transfer_finishes_after_the_lock_closed() {
    on_both(async |served| {
        let lock = lock(AccessMode::Locked, ResetCause::Software);
        let bench = Bench::new(served, lock).await;
        let mut image = bench.client.image().await.unwrap();
        let refused = image.open().await.expect_err("the lock is closed");
        assert!(is_denied(&refused), "{refused:?}");

        lock.open_for(BUTTON_WINDOW_DEFAULT);
        image.send_bytes(&[1; 40]).await.unwrap();
        image.flush().await.unwrap();
        assert_eq!(bench.ran.take(), ["image"]);

        NOW_MS.set(BUTTON_WINDOW_DEFAULT.get().into());
        assert!(!lock.permits_lasting_change());
        for _ in 0..3 {
            image.send_bytes(&[2; 40]).await.unwrap();
        }
        image.flush().await.unwrap();
        assert_eq!(bench.ran.take(), ["image"; 3]);

        let cursor = image.cursor().expect("a session");
        drop(image);
        let (mut image, at) = bench.client.image_resume(cursor).await.unwrap();
        assert_eq!(at, 160);
        image.send_bytes(&[3; 40]).await.unwrap();
        image.flush().await.unwrap();
        assert_eq!(bench.ran.take(), ["image"]);

        // the end of the transfer ends what the lock let in, also for who knows its session
        image.close().await.unwrap();
        let refused = image.open().await.expect_err("another transfer");
        assert!(is_denied(&refused), "{refused:?}");
        let refused = image.resume(cursor).await.expect_err("it ended");
        assert!(is_denied(&refused), "{refused:?}");
        assert_eq!(bench.ran.take(), [""; 0]);
    })
    .await;
}

/// The frames of a [CanSource], as if they came from an anonymous address. A CAN receiver keeps such frames only when
/// they go to the allocator, so the simulated bus brings none to a board.
struct FromAnonymous<S>(S);

impl<S> PacketSource for FromAnonymous<S>
where
    S: PacketSource<Framing = CanFraming, Key = CanSender>,
{
    type Error = S::Error;
    type Framing = CanFraming;
    type Key = CanSender;

    fn max_packet_len(&self) -> usize {
        self.0.max_packet_len()
    }

    async fn read_packet(&mut self, buf: &mut [u8]) -> Result<(usize, CanSender), S::Error> {
        let frame = self.read_frame(buf).await?;
        Ok((frame.len, frame.key))
    }

    async fn read_frame(
        &mut self,
        buf: &mut [u8],
    ) -> Result<ReceivedFrame<CanSender, CanHeadBits>, S::Error> {
        let mut frame = self.0.read_frame(buf).await?;
        frame.key.source = SourceId::Anonymous(AnonymousId::from_bits(3));
        Ok(frame)
    }

    fn addressed(&self) -> Addressed {
        self.0.addressed()
    }

    async fn wait_connected(&mut self) {
        self.0.wait_connected().await;
    }
}

/// An async server whose senders all are anonymous. The blocking one has the same code behind its receiver.
async fn serve_anonymous(bus: Bus, mut board: LockedBoard) {
    let id = node_id(BOARD);
    let sim = controller(&bus, id, NodeConfig::default().mailboxes);
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MESSAGE + 8]);
    let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
    let mut node = Node::<8, 4, 64, 2>::new(&TABLE);
    let source = CanSource::<_, 64, 3>::new(Driver::new(sim.clone()), id);
    let mut server = ww_device::Server::new(
        link_config(),
        FramedTx::new(
            CanSink::<_, CanFraming>::new(Driver::new(sim), id),
            &mut frame,
        ),
        FramedRx::<_, _, RxFramer<'_, CanFraming, CanSender, 3>>::with_slots(
            FromAnonymous(source),
            &mut assembly,
            MESSAGE,
        ),
        BusClock(bus.clone()),
        &mut scratch,
        &mut event_scratch,
    )
    .with_sessions::<0>()
    .with_chorus(&mut node, shared_time(bus));
    loop {
        let ready = server.wait().await;
        server.handle(ready, &mut board).await;
    }
}

/// The server tells its node that a sender has no node id: an open board ignores its lasting changes, reply asked for
/// or not.
#[tokio::test(start_paused = true)]
async fn a_server_takes_no_lasting_change_from_an_anonymous_sender() {
    let scenario = async {
        let bus = Bus::new(BusConfig::classic(BitRate::M1));
        let ran = Ran::default();
        let lock = lock(AccessMode::Open, ResetCause::Software);
        let board = LockedBoard::new(lock, Rc::clone(&ran));
        tokio::task::spawn_local(serve_anonymous(bus.clone(), board));
        let mut host = Host::new(&bus, HOST);
        for (name, id, is_write, lasting) in ITEMS {
            for seq in [0, 7] {
                let answers = host.ask(BOARD, request(seq, id, is_write)).await;
                assert!(answers.is_empty(), "{name}: {answers:?}");
                assert_eq!(ran.take().is_empty(), lasting, "{name} {seq}");
            }
            host.ask(ALL, request(0, id, is_write)).await;
            assert_eq!(ran.take(), [name], "to all");
        }
    };
    LocalSet::new().run_until(scenario).await;
}

/// A sender without a node id can't be told anything, whatever it asks for.
#[test]
fn an_anonymous_sender_leaves_no_lasting_change() {
    let mut node = Node::<1, 1, 64, 1>::new(&TABLE);
    let mut runs = |to: Destination, anonymous: bool, message: ChorusMessage<'_>| {
        let (mut buf, mut out) = ([0; 64], [0; 64]);
        let received = Received {
            from: NodeId(0x61),
            to,
            priority: Priority::URGENT,
            message: message.to_ww_bytes(&mut buf).unwrap(),
        };
        let shared = || SharedTime::Free;
        let answer = if anonymous {
            node.receive_anonymous(&received, shared, &mut out)
        } else {
            node.receive(&received, shared, &mut out)
        };
        assert!(answer.is_none(), "nothing is refused here");
        node.next_request().is_some()
    };
    for (name, id, is_write, lasting) in ITEMS {
        for seq in [0, 7] {
            let message = || request(seq, id, is_write);
            assert_eq!(runs(Destination::Node, true, message()), !lasting, "{name}");
            assert!(runs(Destination::All, true, message()), "{name}");
        }
        assert!(runs(Destination::Node, false, request(7, id, is_write)));
    }
    assert!(
        runs(Destination::Node, true, read(7, item(VALVE, 6))),
        "a read"
    );
}
