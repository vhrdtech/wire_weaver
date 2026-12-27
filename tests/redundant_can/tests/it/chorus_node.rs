//! Chorus nodes with a server, on all buses or on one of them, and a host on one bus.

use std::cell::{Cell, RefCell};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::Duration;

use chorus::joint_board::{JointBoard, api_impl};
use chorus_node_api::joint_board as board_api;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::UNib32;
use ww_can_sim::{Bus, Crystal, Driver, Node as SimNode, NodeConfig as SimConfig};
use ww_chorus::discovery::{Event, IdPolicy, KeptId, NodeConfig, NodeDiscovery};
use ww_chorus::time::{BusClock, NodeTime, PERIOD, SlewClock, Steer, TimeSource};
use ww_chorus::ww_chorus_api::{BusBitRates, NodeId, TimeQuality, UniqueId};
use ww_chorus::{ChorusMessageOwned, Node};
use ww_client_server::held::SharedTime;
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::redundant::{CopyWindow, RedundantCan};
use ww_device::can::{CanRx, CanSink, CanSource, CanTx};
use ww_device::chorus::BusSyncs;
use ww_device::transport::RxFramer;
use ww_device::{Clock, FramedRx, FramedTx, LinkConfig, MessageRx, MessageTx, Server};
use ww_link::can::{ALL, AnonymousId, CanNodeId, CanSender, SourceId};
use ww_link::{CanFdFraming, CanForm, CanFraming, Kind};
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Millis, Ppb};
use ww_version::{Version, WireVersion};

use crate::station::{WINDOW, World, ms};

/// UTC when the buses were made, µs.
const EPOCH: u64 = 1_800_000_000_000_000;
const MESSAGE: usize = 256;
/// The longest frame.
const FRAME: usize = 64;
const M1: NonZeroU32 = NonZeroU32::new(1_000_000).unwrap();
const M2: NonZeroU32 = NonZeroU32::new(2_000_000).unwrap();

type Rx<'a, D, F> =
    FramedRx<'a, CanSource<D, 64, 3, F>, ww_tap::NoTap, RxFramer<'a, F, CanSender, 3>>;

pub fn node_id(id: u8) -> NodeId {
    NodeId(UNib32(id.into()))
}

fn micros(at: Duration) -> u64 {
    u64::try_from(at.as_micros()).expect("a short test")
}

/// A node's shared clock, as its firmware would have it.
#[derive(Clone)]
struct Shared {
    crystal: Crystal,
    slewed: Rc<Cell<SlewClock>>,
}

impl Shared {
    fn local(&self) -> DeviceMicros<u64> {
        DeviceMicros::from_raw(self.crystal.now().as_micros())
    }

    fn now(&self) -> SharedTime {
        match self.slewed.get().shared_at(self.local()) {
            Some(shared) => SharedTime::Locked(shared),
            None => SharedTime::Free,
        }
    }
}

impl BusClock for Shared {
    fn source(&self, now: DeviceMicros<u64>) -> Option<TimeSource> {
        self.slewed.get().source(now)
    }

    fn line_at(&self, local: DeviceMicros<u64>) -> Option<UnixMicros<u64>> {
        self.slewed.get().line_at(local)
    }

    fn steer(&mut self, steer: Steer) {
        let mut slewed = self.slewed.get();
        slewed.steer_from(TimeSource::Bus, steer);
        self.slewed.set(slewed);
    }
}

/// What a node is like.
#[derive(Copy, Clone)]
pub struct Board {
    pub id: u8,
    /// Each byte of its unique id.
    pub uid: u8,
    /// A person set its id, so it listens before it uses it.
    pub is_fixed: bool,
    /// How fast its crystal is.
    pub ppb: i32,
    pub can_run_at: fn(BusBitRates) -> bool,
}

impl Board {
    pub fn new(id: u8, ppb: i32) -> Self {
        Board {
            id,
            uid: id,
            is_fixed: false,
            ppb,
            can_run_at: |_| true,
        }
    }

    fn config(&self) -> NodeConfig<'static> {
        NodeConfig {
            unique_id: UniqueId([self.uid; 16]),
            api_hash: &[1, 2, 3, 4],
            bus_wire: WireVersion::new(1, 0),
            firmware: Version::new(1, 2, 3),
            groups: &[],
            serial: None,
            max_node_id: node_id(63),
            id_policy: IdPolicy::ByOrigin,
            heartbeat_period: Millis::new(1000),
            can_run_at: self.can_run_at,
        }
    }

    fn kept(&self) -> KeptId {
        match self.is_fixed {
            true => KeptId::set(node_id(self.id)),
            false => KeptId::allocated(node_id(self.id)),
        }
    }
}

/// What a test sees of a node.
#[derive(Clone)]
struct Shown {
    clock: Shared,
    events: Rc<RefCell<Vec<Event>>>,
    follows: Rc<Cell<Option<NodeId>>>,
    leads: Rc<Cell<bool>>,
}

/// A running node. It is switched off when dropped.
pub struct Running {
    board: Board,
    bus: Bus,
    /// Its controller on each bus it is on.
    pub nodes: Vec<SimNode>,
    shown: Shown,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Runs a node's server for ever: `$with` is how it takes part in the bus's time.
macro_rules! serve {
    ($form:ty, $board:expr, $shown:expr, $tx:expr, $rx:expr, $time:expr, $with:ident($($buses:expr)?)) => {{
        let (board, shown): (Board, Shown) = ($board, $shown);
        let (mut frame, mut assembly) = ([0; FRAME], [0; 3 * MESSAGE + FRAME]);
        let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
        let mut node = Node::<8, 4, 64, 2>::new(JointBoard::CHORUS);
        let clock = shown.clock.clone();
        let mut time = $time;
        let mut discovery =
            NodeDiscovery::new(board.config(), Some(board.kept()), None, board.uid.into());
        let pseudo = AnonymousId::from_bits(board.uid.into());
        let sink = CanSink::<_, $form>::anonymous($tx, pseudo);
        let source = CanSource::<_, 64, 3, $form>::unaddressed($rx).with_groups();
        let rx: Rx<'_, _, $form> = FramedRx::with_slots(source, &mut assembly, MESSAGE);
        let config = LinkConfig::new(
            board_api::JOINT_BOARD_FULL_GID,
            board_api::JOINT_BOARD_WIRE_VERSION,
            api_impl::api_hash(),
            api_impl::image_facts(),
            ww_client_server::COMPACT_VERSION,
        );
        let mut server = Server::new(
            config,
            FramedTx::new(sink, &mut frame[..<$form>::FRAME_LEN]),
            rx,
            shown.clock.crystal.clone(),
            &mut scratch,
            &mut event_scratch,
        )
        .with_sessions::<0>()
        .with_chorus(&mut node, move || clock.now())
        .$with(&mut time, shown.clock.clone() $(, $buses)?)
        .with_discovery(&mut discovery);
        let mut backend = JointBoard::new();
        loop {
            let ready = server.wait().await;
            server.handle(ready, &mut backend).await;
            while let Some(event) = server.bus_mut().take_event() {
                shown.events.borrow_mut().push(event);
            }
            let time = server.bus_mut().time();
            shown.follows.set(time.follows());
            shown.leads.set(time.is_leader());
        }
    }};
}

/// A node on one bus, without anything of redundancy.
async fn serve_one<F: CanForm>(board: Board, shown: Shown, tx: impl CanTx, rx: impl CanRx) {
    serve!(F, board, shown, tx, rx, NodeTime::new(PERIOD), with_time())
}

/// A node on `BUSES` buses.
async fn serve_all<F: CanForm, const BUSES: usize>(
    board: Board,
    shown: Shown,
    window: CopyWindow,
    tx: [Driver; BUSES],
    rx: [Driver; BUSES],
) {
    let syncs = BusSyncs::<NoopRawMutex, BUSES, F>::new();
    let crystal = shown.clock.crystal.clone();
    let can = RedundantCan::<NoopRawMutex, _, _, BUSES>::new(tx, crystal, window);
    let can = can.with_own_bytes(&syncs);
    let (tx, rx) = can.split::<_, 63, FRAME>(rx);
    let time = NodeTime::<BUSES>::on_buses(PERIOD);
    serve!(F, board, shown, tx, rx, time, with_time_on(&syncs))
}

impl Running {
    /// `board` on all buses.
    pub fn new(world: &World, board: Board) -> Self {
        Self::on(world, board, &world.buses)
    }

    /// `board` on bus `bus` only.
    pub fn single(world: &World, board: Board, bus: usize) -> Self {
        Self::on(world, board, &world.buses[bus..=bus])
    }

    fn on(world: &World, board: Board, buses: &[Bus]) -> Self {
        let attach = |bus: &Bus| {
            bus.attach(SimConfig {
                rx_fifo_len: 31,
                cancel_at_bus_off: true,
                ..SimConfig::default()
            })
        };
        let nodes: Vec<_> = buses.iter().map(attach).collect();
        let boot = ms(u64::from(board.uid) * 777);
        let crystal = Crystal::new(&world.buses[0], boot, board.ppb);
        let shown = Shown {
            clock: Shared {
                crystal: crystal.clone(),
                slewed: Rc::default(),
            },
            events: Rc::default(),
            follows: Rc::default(),
            leads: Rc::default(),
        };
        let is_fd = world.is_fd;
        let driver = |node: &SimNode| {
            let driver = match is_fd {
                true => Driver::fd(node.clone(), true),
                false => Driver::new(node.clone()),
            };
            driver.with_crystal(crystal.clone())
        };
        let task = match &nodes[..] {
            [node] => {
                let (shown, tx, rx) = (shown.clone(), driver(node), driver(node));
                match is_fd {
                    true => {
                        tokio::task::spawn_local(serve_one::<CanFdFraming>(board, shown, tx, rx))
                    }
                    false => {
                        tokio::task::spawn_local(serve_one::<CanFraming>(board, shown, tx, rx))
                    }
                }
            }
            [a, b] => on_all(is_fd, board, &shown, [a, b], driver),
            [a, b, c] => on_all(is_fd, board, &shown, [a, b, c], driver),
            _ => panic!("1 to 3 buses"),
        };
        Running {
            board,
            bus: world.buses[0].clone(),
            nodes,
            shown,
            task,
        }
    }

    /// Gives it the right time, as a host would that steers it.
    pub fn set_time(&self) {
        self.steer(TimeSource::Host, TimeQuality::HOST);
    }

    /// Gives it the right time from a sync line of its own.
    pub fn set_line_time(&self) {
        self.steer(TimeSource::Line, TimeQuality::LINE);
    }

    fn steer(&self, source: TimeSource, quality: TimeQuality) {
        let clock = &self.shown.clock;
        let mut slewed = clock.slewed.get();
        let steer = Steer {
            local: clock.local(),
            shared: UnixMicros::from_raw(EPOCH + micros(self.bus.now())),
            rate: Ppb::new(-self.board.ppb),
            error: Micros::new(1),
            quality,
        };
        slewed.steer_from(source, steer);
        clock.slewed.set(slewed);
    }

    /// How far its shared time is from UTC, in µs. `None` without the time.
    pub fn off(&self) -> Option<i64> {
        let SharedTime::Locked(shared) = self.shown.clock.now() else {
            return None;
        };
        Some(shared.raw() as i64 - (EPOCH + micros(self.bus.now())) as i64)
    }

    pub fn follows(&self) -> Option<NodeId> {
        self.shown.follows.get()
    }

    pub fn leads(&self) -> bool {
        self.shown.leads.get()
    }

    /// What discovery told it so far.
    pub fn events(&self) -> Vec<Event> {
        self.shown.events.borrow().clone()
    }
}

fn on_all<const BUSES: usize>(
    is_fd: bool,
    board: Board,
    shown: &Shown,
    nodes: [&SimNode; BUSES],
    driver: impl Fn(&SimNode) -> Driver,
) -> tokio::task::JoinHandle<()> {
    let (shown, tx, rx) = (shown.clone(), nodes.map(&driver), nodes.map(&driver));
    match is_fd {
        true => {
            let window = CopyWindow::fd(M1, M2);
            tokio::task::spawn_local(serve_all::<CanFdFraming, BUSES>(
                board, shown, window, tx, rx,
            ))
        }
        false => {
            tokio::task::spawn_local(serve_all::<CanFraming, BUSES>(board, shown, WINDOW, tx, rx))
        }
    }
}

/// Sends `message` to every node from a host on `bus`, a classic one, and returns the replies.
pub async fn ask(bus: &Bus, message: &[u8]) -> Vec<ChorusMessageOwned> {
    let own = CanNodeId::new(0x30).expect("a node id");
    let sim = bus.attach(SimConfig {
        rx_fifo_len: 31,
        ..SimConfig::default()
    });
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MESSAGE + 8]);
    let sink = CanSink::<_, CanFraming>::new(Driver::new(sim.clone()), own);
    let mut tx = FramedTx::new(sink, &mut frame);
    let source = CanSource::<_, 64, 3, CanFraming>::new(Driver::new(sim), own);
    let mut rx: Rx<'_, _, CanFraming> = FramedRx::with_slots(source, &mut assembly, MESSAGE);
    let all = SourceId::new(ALL).expect("an address");
    tx.switch_to(all, Default::default());
    tx.write_message(Kind::Data1 as u8, Priority::URGENT, message)
        .await
        .expect("the bus works");
    tx.flush().await.expect("the bus works");
    let mut replies = vec![];
    let end = bus.sleep(ms(20));
    tokio::pin!(end);
    loop {
        tokio::select! {
            biased;
            received = rx.wait_message() => received.expect("a simulated driver doesn't fail"),
            () = &mut end => return replies,
        }
        let (_, _, message) = rx.message().expect("one was received");
        let message = ChorusMessageOwned::from_ww_bytes_owned(message).expect("a message");
        if matches!(
            message,
            ChorusMessageOwned::Value { .. } | ChorusMessageOwned::Refused { .. }
        ) {
            replies.push(message);
        }
        rx.consume();
    }
}
