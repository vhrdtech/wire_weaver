//! Nodes that send by the schedule of their bus (CBUS-23): the boards of `chorus_node_api` with crystals of their own, on
//! one, two and three buses that ordinary frames keep busy, seen by an observer with the right time on each.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::ops::RangeInclusive;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chorus::blocking_board::{BlockingBoard, BlockingJointBoard};
use chorus::joint_board::{JointBoard, api_impl};
use chorus_bus_api::Angle;
use chorus_node_api::joint_board as board_api;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, spawn_local};
use wire_weaver::Priority;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::shrink_wrap::un::U23;
use ww_can_sim::{
    BitRate, Bus, BusConfig, Crystal, Driver, Fault, Field, HoldDriver, Node as SimNode, NodeConfig,
};
use ww_chorus::discovery::{IdPolicy, KeptId, NodeDiscovery};
use ww_chorus::schedule::{self, CLOCK_LIMIT, LATE_START, ScheduleTable};
use ww_chorus::time::{HOLD, NodeTime, PERIOD, Steer, TimeSource};
use ww_chorus::ww_chorus_api::{
    ApiHashBits, BusBitRates, Health, Heartbeat, Mode, NodeId, TimeQuality, UidHash, UniqueId,
    Uptime,
};
use ww_chorus::{ChorusMessage, Node};
use ww_client_server::ww_si::{Micros, Millis, Ppb};
use ww_device::can::hold::{CanStop, SLOT_PRIORITY, TxFrame};
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::redundant::{BusHealth, CopyWindow, Own, RedundantCan, RedundantTx, Slots};
use ww_device::can::schedule::{
    Cause, EachSlot, FrameFormat, JOIN_MAX, Schedule, Sending, Slot, SlotClock, SlotStart,
    SlotTimer, SlotValue,
};
use ww_device::can::{CanQueue, CanRx, CanRxFrame, CanSink, CanSource, CanTx, TxStamp};
use ww_device::chorus::BusSyncs;
use ww_device::transport::RxFramer;
use ww_device::{Clock, FramedRx, FramedTx, Instant, LinkConfig, MessageTx, Server, blocking};
use ww_framer::can::CanHeadBits;
use ww_link::can::{ALL, CanNodeId, CanSender};
use ww_link::{CanFdFraming, CanId, Kind};
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_version::{Version, WireVersion};

use crate::station::{ms, run, us};

/// UTC when the bus was made, µs: the start of a cycle.
const EPOCH: u64 = 1_800_000_000_000_000;
const MESSAGE: usize = 256;
const FRAME: usize = 64;
const TABLE: &ScheduleTable<'static> = JointBoard::CHORUS_SCHEDULE;
/// Blocks longer than the time after which a bus is stuck, and than the one for which a receiver knows a copy.
const LONG: [&ScheduleTable<'static>; 2] = [
    &ScheduleTable {
        close: Micros::new(4_600),
        ..*TABLE
    },
    &ScheduleTable {
        close: Micros::new(7_800),
        ..*TABLE
    },
];
const K500: NonZeroU32 = NonZeroU32::new(500_000).unwrap();
const M2: NonZeroU32 = NonZeroU32::new(2_000_000).unwrap();
/// 3.5 ms
const WINDOW: CopyWindow = CopyWindow::fd(K500, M2);
/// A frame of an angle. That of a time sync has 12 bytes.
const ANGLE_LEN: usize = 6;
/// Where the angle is in it, after the frame's head and that of the message
const VALUE_AT: usize = 4;
/// The time of the longest frame, µs.
const LONGEST: u64 = 452;
/// How late an interrupt starts.
const DELAY: Duration = us(10);
/// The start of a slot on a board whose frames start some time after their request.
const WAITS: SlotStart = SlotStart {
    wake_ahead: Micros::new(30),
    start_ahead: Micros::new(0),
};
/// A destination that no node has: the frames only keep the bus busy.
const NOBODY: u8 = 62;

const RATES: BusBitRates = BusBitRates {
    nominal: schedule::BitRate::new(500_000),
    data: Some(schedule::BitRate::new(2_000_000)),
};

type Rx<'a, D> = FramedRx<
    'a,
    CanSource<D, 64, 3, CanFdFraming>,
    ww_tap::NoTap,
    RxFramer<'a, CanFdFraming, CanSender, 3>,
>;

/// The schedule of a node on up to three buses, which counts each of its slots.
type Counted = Schedule<4, EachSlot<3>>;

type Syncs<const BUSES: usize> = BusSyncs<NoopRawMutex, BUSES, CanFdFraming>;

/// The buses of a node.
type Can<const BUSES: usize> =
    RedundantCan<NoopRawMutex, HoldDriver, Crystal, BUSES, Own<&'static Syncs<BUSES>>, Slots>;

type CanHalf<const BUSES: usize> = RedundantTx<
    'static,
    NoopRawMutex,
    HoldDriver,
    Crystal,
    BUSES,
    Own<&'static Syncs<BUSES>>,
    Slots,
>;

/// Queues an ordinary frame of 64 bytes with an identifier, false without room for it.
type Filler = Box<dyn FnMut(u32) -> bool>;

fn leaked<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

/// A hardware timer: [Board::start] raises its interrupt.
struct Timer {
    crystal: Crystal,
    wake: Rc<Cell<Instant>>,
    /// How long after its request a frame starts, in µs. The simulated controller starts it at once, so this is how far
    /// the timer is behind the crystal, which is what the interrupt sees of it.
    lag: u64,
}

impl SlotTimer for Timer {
    // a cycle takes several waits
    const WAIT_MAX: Micros<u32> = Micros::new(3_000);

    fn now(&mut self) -> Instant {
        Instant::from_micros(self.crystal.now().as_micros() - self.lag)
    }

    fn wake_at(&mut self, at: Instant) {
        self.wake
            .set(Instant::from_micros(at.as_micros() + self.lag));
    }

    /// [on_timer] waited already: the time stands still in an interrupt.
    fn wait_until(&mut self, at: Instant) {
        assert!(self.now() >= at, "{at:?} is not over");
    }
}

/// Sends through a [RedundantCan] that has a second sender: it takes one frame at a time, so they take turns.
struct Turns<const BUSES: usize> {
    tx: CanHalf<BUSES>,
    turn: Rc<tokio::sync::Mutex<()>>,
}

impl<const BUSES: usize> CanTx for Turns<BUSES> {
    type Error = <CanHalf<BUSES> as CanTx>::Error;
    const IS_SCHEDULED: bool = <CanHalf<BUSES> as CanTx>::IS_SCHEDULED;

    async fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), Self::Error> {
        let _turn = self.turn.lock().await;
        self.tx.send(id, data, mark).await
    }

    fn stamps_tx(&self) -> bool {
        self.tx.stamps_tx()
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        self.tx.take_tx_stamp()
    }
}

/// A frame that a node got, once from all its buses.
#[derive(Copy, Clone, Debug)]
struct Heard {
    id: u32,
    /// `None` for a frame without an angle or the time
    seen: Option<Seen>,
}

/// Notes the frames that `rx` passes on to the server.
struct Listener<R> {
    rx: R,
    bus: Bus,
    heard: Rc<RefCell<Vec<Heard>>>,
    /// It reads nothing until then
    stalled: Rc<Cell<Duration>>,
}

impl<R: CanRx> CanRx for Listener<R> {
    type Error = R::Error;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Self::Error> {
        let stalled = self.stalled.get().saturating_sub(self.bus.now());
        if !stalled.is_zero() {
            self.bus.sleep(stalled).await;
        }
        let frame = self.rx.receive(buf).await?;
        self.heard.borrow_mut().push(Heard {
            id: frame.id,
            seen: Seen::of(frame.id, &buf[..frame.len], self.bus.now()),
        });
        Ok(frame)
    }

    fn take_rx_overflows(&mut self) -> u32 {
        self.rx.take_rx_overflows()
    }
}

/// What a test asks of the buses of a node, however many they are.
trait AllBuses {
    fn bus_health(&self) -> Vec<BusHealth>;
    fn stop_all(&self, frame: TxFrame<'_>) -> bool;
}

impl<const BUSES: usize> AllBuses for Can<BUSES> {
    fn bus_health(&self) -> Vec<BusHealth> {
        self.health().to_vec()
    }

    fn stop_all(&self, frame: TxFrame<'_>) -> bool {
        let mut can = self;
        can.send_stop(frame)
    }
}

/// On more than one bus.
struct Redundant {
    can: &'static dyn AllBuses,
    /// Ordinary frames to send
    orders: mpsc::Sender<u32>,
}

/// A leg's joint: the nodes 1 to 3 are those of the first leg, 4 to 6 those of the second one.
struct Board {
    id: u8,
    ppb: i32,
    sync_period: Millis<u16>,
    bus: Bus,
    crystal: Crystal,
    /// Its controller on each bus, and what holds the frames of that
    nodes: Vec<SimNode>,
    holds: Vec<HoldDriver>,
    redundant: Option<Redundant>,
    clock: &'static SlotClock,
    schedule: &'static Counted,
    heard: Rc<RefCell<Vec<Heard>>>,
    /// Until when its server reads no frame
    stalled: Rc<Cell<Duration>>,
    tasks: Vec<JoinHandle<()>>,
}

/// What a board is like.
struct Setup {
    id: u8,
    ppb: i32,
    /// Without timestamps the node never learns the time.
    stamps: bool,
    /// Its server takes part in discovery, with a node id of its own that it can lose.
    has_discovery: bool,
    /// Its firmware has no async runtime. On one bus only.
    is_blocking: bool,
    /// The interrupt comes before its slot and waits, as the frames start so many µs after their request.
    lag: Option<u64>,
}

impl Setup {
    fn new(id: u8, ppb: i32) -> Self {
        Setup {
            id,
            ppb,
            stamps: true,
            has_discovery: false,
            is_blocking: false,
            lag: None,
        }
    }

    fn slot_start(&self) -> SlotStart {
        match self.lag {
            Some(_) => WAITS,
            None => SlotStart::AT_SLOT,
        }
    }

    fn discovery(&self) -> Option<NodeDiscovery<'static>> {
        let about = ww_chorus::discovery::NodeConfig {
            unique_id: UniqueId([self.id; 16]),
            api_hash: &[1, 2, 3, 4],
            bus_wire: WireVersion::new(1, 0),
            firmware: Version::new(1, 2, 3),
            groups: &[],
            serial: None,
            max_node_id: node_id(63),
            id_policy: IdPolicy::ByOrigin,
            heartbeat_period: Millis::new(1000),
            can_run_at: |_| true,
        };
        let kept = KeptId::allocated(node_id(self.id));
        (self.has_discovery).then(|| NodeDiscovery::new(about, Some(kept), None, self.id.into()))
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

/// What the server of a board runs with.
struct Parts {
    id: u8,
    /// Between two syncs of a leader
    sync_period: Millis<u16>,
    crystal: Crystal,
    clock: &'static SlotClock,
    schedule: &'static Counted,
    discovery: Option<NodeDiscovery<'static>>,
}

impl Board {
    fn new(rig: &Rig, id: u8, ppb: i32) -> Self {
        Self::with(rig, Setup::new(id, ppb))
    }

    fn without_stamps(rig: &Rig, id: u8, ppb: i32) -> Self {
        let setup = Setup {
            stamps: false,
            ..Setup::new(id, ppb)
        };
        Self::with(rig, setup)
    }

    fn with_discovery(rig: &Rig, id: u8, ppb: i32) -> Self {
        let setup = Setup {
            has_discovery: true,
            ..Setup::new(id, ppb)
        };
        Self::with(rig, setup)
    }

    fn with(rig: &Rig, setup: Setup) -> Self {
        let is_redundant = rig.buses.len() > 1;
        let attach = |bus: &Bus| {
            let node = bus.attach(NodeConfig {
                // no more than that without timestamps on redundant buses
                rx_fifo_len: if is_redundant { 31 } else { 64 },
                cancel_at_bus_off: is_redundant,
                ..NodeConfig::default()
            });
            // an interrupt starts late, by less than `LATE_START`
            node.set_interrupt_delay(DELAY);
            node
        };
        let nodes: Vec<_> = rig.buses.iter().map(attach).collect();
        let Setup { id, ppb, .. } = setup;
        let crystal = Crystal::new(&rig.bus, ms(u64::from(id) * 777), ppb);
        let clock = leaked(SlotClock::new());
        let angle: &'static Slot<Angle> = leaked(Slot::new(JointBoard::SLOT_JOINT_ANGLE));
        let values: &'static [&'static dyn SlotValue; 1] = leaked([angle as &dyn SlotValue]);
        let schedule: &'static Counted = leaked(Schedule::new_counting(rig.table, clock, values));
        schedule.set_bus(RATES, FrameFormat::FdSwitched);
        let mut board = Board {
            id,
            ppb,
            sync_period: rig.sync_period,
            bus: rig.bus.clone(),
            crystal: crystal.clone(),
            holds: Vec::new(),
            nodes,
            redundant: None,
            clock,
            schedule,
            heard: Rc::default(),
            stalled: Rc::default(),
            tasks: vec![spawn_local(measure(angle, crystal))],
        };
        match rig.buses.len() {
            1 => board.start(&setup),
            2 => board.start_redundant::<2>(&setup),
            3 => board.start_redundant::<3>(&setup),
            _ => panic!("1 to 3 buses"),
        }
        let runs = board.holds.iter().map(|hold| hold.clone().run());
        board.tasks.extend(runs.map(spawn_local));
        board
    }

    fn driver(&self, node: &SimNode, stamps: bool) -> Driver {
        let driver = Driver::fd(node.clone(), true);
        match stamps {
            true => driver.with_crystal(self.crystal.clone()),
            false => driver,
        }
    }

    fn timer(&self, setup: &Setup) -> Timer {
        Timer {
            crystal: self.crystal.clone(),
            wake: Rc::new(Cell::new(self.crystal.now())),
            lag: setup.lag.unwrap_or(0),
        }
    }

    /// How long the interrupt waits for a slot, by the start offset that the schedule has now.
    fn waits(&self, setup: &Setup) -> impl Fn() -> Duration + use<> {
        let SlotStart {
            wake_ahead,
            start_ahead,
        } = setup.slot_start();
        let (schedule, buses) = (self.schedule, self.nodes.len());
        move || {
            let on = |bus| schedule.start_ahead_on(bus).unwrap_or(start_ahead);
            let ahead = (0..buses).map(on).min().expect("a bus").get();
            us(u64::from(wake_ahead.get() - ahead)).saturating_sub(DELAY)
        }
    }

    fn parts(&self, setup: &Setup) -> Parts {
        Parts {
            id: self.id,
            sync_period: self.sync_period,
            crystal: self.crystal.clone(),
            clock: self.clock,
            schedule: self.schedule,
            discovery: setup.discovery(),
        }
    }

    fn listener<R>(&self, rx: R) -> Listener<R> {
        Listener {
            rx,
            bus: self.bus.clone(),
            heard: Rc::clone(&self.heard),
            stalled: Rc::clone(&self.stalled),
        }
    }

    /// Starts it on its only bus, without anything of redundancy.
    fn start(&mut self, setup: &Setup) {
        let driver = || self.driver(&self.nodes[0], setup.stamps);
        let hold = HoldDriver::new(driver()).in_pieces();
        let timer = self.timer(setup);
        let wake = Rc::clone(&timer.wake);
        let interrupt = self.schedule.interrupt(hold.clone(), timer);
        let mut interrupt = interrupt.with_start(setup.slot_start());
        let node = self.nodes[0].clone();
        let on_interrupt = move || interrupt.on_interrupt();
        let crystal = self.crystal.clone();
        let timer = on_timer(node, crystal, wake, self.waits(setup), on_interrupt);
        let (parts, rx) = (self.parts(setup), self.listener(driver()));
        let server = match setup.is_blocking {
            true => spawn_local(serve_blocking(parts, hold.clone(), rx)),
            false => spawn_local(serve_one(parts, hold.clone(), rx)),
        };
        self.tasks.extend([spawn_local(timer), server]);
        self.holds.push(hold);
    }

    fn start_redundant<const BUSES: usize>(&mut self, setup: &Setup) {
        let drivers = || -> [Driver; BUSES] {
            std::array::from_fn(|bus| self.driver(&self.nodes[bus], setup.stamps))
        };
        let holds = drivers().map(|driver| HoldDriver::one_of(driver).in_pieces());
        let syncs: &'static Syncs<BUSES> = leaked(BusSyncs::new());
        let can = RedundantCan::<NoopRawMutex, _, _, BUSES>::new(
            holds.clone(),
            self.crystal.clone(),
            WINDOW,
        )
        // one test lets no ordinary frame out for 200 ms
        .with_send_timeout(ms(500))
        .with_slots()
        .with_own_bytes(syncs);
        let can: &'static Can<BUSES> = leaked(can);
        let timer = self.timer(setup);
        let wake = Rc::clone(&timer.wake);
        let interrupt = self.schedule.interrupt(can, timer);
        let mut interrupt = interrupt.with_start(setup.slot_start());
        let node = self.nodes[0].clone();
        let on_interrupt = move || interrupt.on_interrupt();
        let crystal = self.crystal.clone();
        let timer = on_timer(node, crystal, wake, self.waits(setup), on_interrupt);
        let (tx, rx) = can.split::<_, 63, FRAME>(drivers());
        // the transmit half alone is used
        let (other_tx, _) = can.split::<_, 63, FRAME>(drivers());
        let turn = Rc::<tokio::sync::Mutex<()>>::default();
        let tx = Turns {
            tx,
            turn: Rc::clone(&turn),
        };
        let load = Turns { tx: other_tx, turn };
        let (orders, taken) = mpsc::channel(1);
        let server = serve_all(self.parts(setup), tx, self.listener(rx), syncs);
        self.tasks.extend([
            spawn_local(timer),
            spawn_local(server),
            spawn_local(send_orders(load, taken)),
        ]);
        self.redundant = Some(Redundant { can, orders });
        self.holds.extend(holds);
    }

    /// Sends ordinary frames as its server does.
    fn filler(&self) -> Filler {
        let mut holds = self.holds.clone();
        let Some(redundant) = &self.redundant else {
            return filler_of(holds.remove(0));
        };
        let orders = redundant.orders.clone();
        Box::new(move |id| {
            // a bus that is broken has none
            let has_room = holds.iter_mut().any(has_room);
            has_room && orders.try_send(id).is_ok()
        })
    }

    /// Sends a stop on every bus.
    fn stop(&self) {
        let id = CanId {
            priority: Priority::HIGHEST,
            head: CanHeadBits::default(),
            packed: true,
            destination: NOBODY,
            source: self.id,
            count: 0,
        };
        let frame = TxFrame {
            id: id.to_raw(),
            data: &[0; 8],
            mark: None,
        };
        let is_sent = match &self.redundant {
            Some(redundant) => redundant.can.stop_all(frame),
            None => {
                let mut hold = self.holds[0].clone();
                let is_sent = hold.send_stop(frame);
                while hold.move_one() {}
                is_sent
            }
        };
        assert!(is_sent, "each controller has room");
    }

    /// What it knows of its buses, nothing with a single one.
    fn health(&self) -> Vec<BusHealth> {
        let can = self.redundant.as_ref();
        can.map_or(Vec::new(), |redundant| redundant.can.bus_health())
    }

    /// Not sent and delayed, of its slot.
    fn troubles(&self) -> [u32; 2] {
        let own = self.schedule.slot_stats(0).expect("a slot");
        [own.not_sent.get(), own.delayed.get()]
    }

    /// [Self::troubles] after `before`.
    fn troubles_since(&self, before: [u32; 2]) -> [u32; 2] {
        let now = self.troubles();
        [now[0] - before[0], now[1] - before[1]]
    }

    fn set_connected(&self, bus: usize, is_connected: bool) {
        self.nodes[bus].set_connected(is_connected);
    }

    /// Gives it a time that is `off` µs more than the right one.
    fn set_time(&self, source: TimeSource, quality: TimeQuality, off: u64) {
        let now = self.bus.now();
        let steer = Steer {
            local: DeviceMicros::from_raw(self.crystal.now().as_micros()),
            shared: UnixMicros::from_raw(EPOCH + micros(now) + off),
            rate: Ppb::new(-self.ppb),
            error: Micros::new(1),
            quality,
        };
        assert!(self.clock.steer_from(source, steer));
    }
}

const fn place_of(id: u8) -> (u8, u8) {
    ((id - 1) / 3, (id - 1) % 3)
}

fn slot_of(id: u8) -> u64 {
    let (leg, rank) = place_of(id);
    let group = JointBoard::CHORUS_LEG.first.0 + leg;
    let is_own = |slot: &&schedule::Slot| slot.group.get() == group && slot.rank.get() == rank;
    let slot = TABLE.slots.iter().find(is_own);
    slot.expect("a joint of a leg").start.get().into()
}

fn micros(at: Duration) -> u64 {
    u64::try_from(at.as_micros()).expect("a short test")
}

/// The interrupt of the timer, late by the node's interrupt delay, and `waits` more for the slot it may be for.
async fn on_timer(
    node: SimNode,
    crystal: Crystal,
    wake: Rc<Cell<Instant>>,
    waits: impl Fn() -> Duration,
    mut on_interrupt: impl FnMut(),
) {
    loop {
        crystal.wait_until(wake.get()).await;
        node.interrupt().await;
        crystal.wait_until(crystal.now() + waits()).await;
        on_interrupt();
    }
}

/// A new value for each slot, just in time, each one more than the last.
async fn measure(angle: &'static Slot<Angle>, crystal: Crystal) {
    let mut value = 0;
    loop {
        angle.before(Micros::new(300)).await;
        angle.set(Angle::new(value), crystal.now());
        value += 1;
    }
}

fn node_id(id: u8) -> NodeId {
    NodeId(UNib32(id.into()))
}

/// Sends the ordinary frames of a test, one after the other.
async fn send_orders(mut tx: impl CanTx, mut orders: mpsc::Receiver<u32>) {
    while let Some(id) = orders.recv().await {
        // a node without a bus drops it
        let _ = tx.send(id, &[0; FRAME], None).await;
    }
}

/// Runs a node's server for ever: `$with` is how it takes part in the bus's time.
macro_rules! serve {
    ($parts:expr, $tx:expr, $rx:expr, $time:expr, $with:ident($($buses:expr)?)) => {{
        let Parts { id, crystal, clock, schedule, discovery, .. } = $parts;
        let own = CanNodeId::new(id).expect("a node id");
        let (mut frame, mut assembly) = ([0; FRAME], [0; 3 * MESSAGE + FRAME]);
        let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
        let mut node = Node::<8, 4, 64, 2>::new(JointBoard::CHORUS);
        let (leg, rank) = place_of(id);
        let leg = JointBoard::CHORUS_LEG.first.0 + leg;
        node.join(ww_chorus::GroupId(leg), rank).expect("a joint");
        let mut time = $time;
        let sink = CanSink::<_, CanFdFraming>::new($tx, own);
        let source = CanSource::<_, 64, 3, CanFdFraming>::new($rx, own).with_groups();
        let rx: Rx<'_, _> = FramedRx::with_slots(source, &mut assembly, MESSAGE);
        let config = LinkConfig::new(
            board_api::JOINT_BOARD_FULL_GID,
            board_api::JOINT_BOARD_WIRE_VERSION,
            api_impl::api_hash(),
            api_impl::image_facts(),
            ww_client_server::COMPACT_VERSION,
        );
        let shared = {
            let crystal = crystal.clone();
            move || clock.shared_time(crystal.now())
        };
        let server = Server::new(
            config,
            FramedTx::new(sink, &mut frame),
            rx,
            crystal,
            &mut scratch,
            &mut event_scratch,
        )
        .with_sessions::<0>()
        .with_chorus(&mut node, shared)
        .$with(&mut time, clock $(, $buses)?)
        .with_schedule(schedule);
        macro_rules! run {
            ($server:expr) => {{
                let (mut server, mut backend) = ($server, JointBoard::new());
                loop {
                    let ready = server.wait().await;
                    server.handle(ready, &mut backend).await;
                }
            }};
        }
        match discovery {
            Some(mut discovery) => run!(server.with_discovery(&mut discovery)),
            None => run!(server),
        }
    }};
}

/// A node on one bus, without anything of redundancy.
async fn serve_one(parts: Parts, tx: impl CanTx, rx: impl CanRx) {
    let time = NodeTime::new(parts.sync_period);
    serve!(parts, tx, rx, time, with_time())
}

/// A node on one bus whose firmware is a loop without an async runtime.
async fn serve_blocking(parts: Parts, tx: HoldDriver, mut rx: Listener<Driver>) {
    /// How long a turn of the loop takes at least, and how long it sleeps at most.
    const TURN: (Duration, Duration) = (us(20), ms(1));
    let Parts {
        id,
        sync_period,
        crystal,
        clock,
        schedule,
        ..
    } = parts;
    let own = CanNodeId::new(id).expect("a node id");
    let (mut frame, mut assembly) = ([0; FRAME], [0; 3 * MESSAGE + FRAME]);
    let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
    let mut node = Node::<8, 4, 64, 2>::new(BlockingJointBoard::CHORUS);
    let (leg, rank) = place_of(id);
    let leg = JointBoard::CHORUS_LEG.first.0 + leg;
    node.join(ww_chorus::GroupId(leg), rank).expect("a joint");
    let mut time = NodeTime::new(sync_period);
    let shared = {
        let crystal = crystal.clone();
        move || clock.shared_time(crystal.now())
    };
    let config = LinkConfig::new(
        board_api::JOINT_BOARD_FULL_GID,
        board_api::JOINT_BOARD_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let mut server = blocking::Server::on_bus::<_, 3>(
        config,
        CanSink::<_, CanFdFraming>::new(tx, own),
        CanSource::<(), 64, 3, CanFdFraming>::new((), own).with_groups(),
        &mut frame,
        &mut assembly,
        &mut scratch,
        &mut event_scratch,
    )
    .with_chorus(&mut node, shared)
    .with_time(&mut time, clock)
    .with_schedule(schedule);
    let mut board = BlockingJointBoard::new(JointBoard::new());
    loop {
        let now = crystal.now();
        if !server.is_transport_up() {
            server.on_transport_up(now);
        }
        let timers = [server.poll_timeout(), server.timed_timeout()];
        let wake = timers
            .into_iter()
            .flatten()
            .fold(now + TURN.1, Instant::min);
        let mut data = [0; FRAME];
        let received = tokio::select! {
            biased;
            received = rx.receive(&mut data) => Some(received.expect("it never fails")),
            () = crystal.wait_until(wake.max(now + TURN.0)) => None,
        };
        let lost = rx.take_rx_overflows();
        let now = crystal.now();
        server.source_mut().count_rx_lost(lost);
        if let Some(frame) = received {
            server.on_can_frame(now, frame, &data[..frame.len], &mut board);
        }
        server.poll(now);
        server.poll_timed(now, &mut board);
    }
}

/// A node on `BUSES` buses.
async fn serve_all<const BUSES: usize>(
    parts: Parts,
    tx: impl CanTx,
    rx: impl CanRx,
    syncs: &'static Syncs<BUSES>,
) {
    let time = NodeTime::<BUSES>::on_buses(parts.sync_period);
    serve!(parts, tx, rx, time, with_time_on(syncs))
}

/// One of the places of its controller is left to the server of the node.
fn has_room(tx: &mut impl CanQueue) -> bool {
    tx.state().waiting < 2 || tx.has_only_dropped()
}

/// The ordinary frames of a node that alone sends through `tx`.
fn filler_of(mut tx: impl CanQueue<Error = ww_can_sim::SendError> + 'static) -> Filler {
    Box::new(move |id| {
        has_room(&mut tx)
            && (tx.try_send(id, &[0; FRAME], None)).expect("a frame of the bus's form")
    })
}

/// The identifier of an ordinary frame to nobody.
fn ordinary_id(priority: Priority, source: u8, count: u8) -> u32 {
    let id = CanId {
        priority,
        head: CanHeadBits::default(),
        packed: true,
        destination: NOBODY,
        source,
        count,
    };
    id.to_raw()
}

/// Ordinary frames of 64 bytes from each of `senders` in turn, as many as the bus takes. They leave one of the three
/// places of a controller to its server: in a firmware that alone sends, and needn't race another task for room.
async fn fill(bus: Bus, priority: Priority, mut senders: Vec<(u8, Filler)>) {
    for count in (0..64).cycle() {
        for (source, send) in &mut senders {
            while !send(ordinary_id(priority, *source, count)) {
                // the frames that wait take the bus longer than that
                bus.sleep(us(400)).await;
            }
        }
    }
}

/// A frame with an angle, or with the time.
#[derive(Copy, Clone, Debug)]
struct Seen {
    /// Its identifier
    id: u32,
    from: u8,
    priority: Priority,
    is_angle: bool,
    /// Of an angle, 1 more than the last one of the node
    value: i16,
    /// When it started, since the bus was made
    started: Duration,
}

impl Seen {
    /// `None` for a frame of another kind.
    fn of(id: u32, data: &[u8], started: Duration) -> Option<Self> {
        let head = CanId::from_raw(id)?;
        let value = data.get(VALUE_AT..)?.first_chunk()?;
        (head.destination == ALL && head.head.channel == 1).then_some(Seen {
            id,
            from: head.source,
            priority: head.priority,
            is_angle: data.len() == ANGLE_LEN,
            value: i16::from_le_bytes(*value),
            started,
        })
    }

    fn is_slot(&self) -> bool {
        self.is_angle && self.priority == SLOT_PRIORITY
    }

    /// When it started in its cycle, µs, on a time `off` µs more than the right one.
    fn offset(&self, off: u64) -> u64 {
        (micros(self.started) + off) % u64::from(TABLE.every.get())
    }

    /// Whether it started within the bound of the table, and `more` µs, on a time that is `off` more than the right one.
    fn is_in_time(&self, off: u64, more: u64) -> bool {
        let start = slot_of(self.from);
        let clock = u64::from(CLOCK_LIMIT.get());
        let late = u64::from(LATE_START.get()) + clock + more;
        (start - clock..=start + late).contains(&self.offset(off))
    }
}

/// The buses with an observer on each, whose clock is the right time.
struct Rig {
    table: &'static ScheduleTable<'static>,
    sync_period: Millis<u16>,
    buses: Vec<Bus>,
    /// The first one, whose clock is that of all.
    bus: Bus,
    observers: Vec<SimNode>,
    load: RefCell<Option<JoinHandle<()>>>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(load) = self.load.take() {
            load.abort();
        }
    }
}

impl Rig {
    fn new(buses: usize) -> Self {
        Self::by(TABLE, buses)
    }

    /// The leader sends its time as often as it may, so a node learns it soon: for a test that keeps the buses busy
    /// meanwhile, which takes a PC longer than the time they simulate.
    fn quick(buses: usize) -> Self {
        let mut rig = Self::new(buses);
        rig.sync_period = Millis::new(100);
        rig
    }

    fn by(table: &'static ScheduleTable<'static>, buses: usize) -> Self {
        let config = || BusConfig::fd(BitRate::K500, BitRate::M2);
        let bus = Bus::new(config());
        let more = (1..buses).map(|_| bus.beside(config()));
        let buses: Vec<_> = [bus.clone()].into_iter().chain(more).collect();
        let observe = |bus: &Bus| {
            bus.attach(NodeConfig {
                rx_fifo_len: 100_000,
                ..NodeConfig::default()
            })
        };
        Rig {
            table,
            sync_period: PERIOD,
            observers: buses.iter().map(observe).collect(),
            buses,
            bus,
            load: RefCell::default(),
        }
    }

    /// Four joints up to 100 ppm apart; a host gave the first one the time.
    fn boards(&self) -> Vec<Board> {
        let ppb = [50_000, -50_000, 20_000, -30_000];
        let ids = 1..=4;
        let boards: Vec<_> = ids
            .zip(ppb)
            .map(|(id, ppb)| Board::new(self, id, ppb))
            .collect();
        boards[0].set_time(TimeSource::Host, TimeQuality::HOST, 0);
        boards
    }

    /// The nodes themselves fill the buses, so their frames wait for their holds.
    fn load(&self, boards: &[Board]) {
        let senders = boards.iter().map(|board| (board.id + 40, board.filler()));
        self.set_load(spawn_local(fill(
            self.bus.clone(),
            Priority::LOWEST,
            senders.collect(),
        )));
    }

    fn set_load(&self, load: JoinHandle<()>) {
        if let Some(before) = self.load.replace(Some(load)) {
            before.abort();
        }
    }

    /// Controllers without a hold of their own, one on each bus.
    fn others(&self) -> Vec<Filler> {
        let attach = |bus: &Bus| Driver::fd(bus.attach(NodeConfig::default()), true);
        self.buses.iter().map(attach).map(filler_of).collect()
    }

    /// Until `offset` µs after the start of a cycle.
    async fn sleep_until(&self, offset: u64) {
        let every = u64::from(TABLE.every.get());
        let passed = micros(self.bus.now()) % every;
        let wait = (offset % every + every - passed) % every;
        self.bus.sleep(us(wait)).await;
    }

    /// The angles and syncs of the next `time` on the first bus.
    async fn watch(&self, time: Duration) -> Vec<Seen> {
        self.watch_all(time).await.swap_remove(0)
    }

    /// The angles and syncs of the next `time` on each bus.
    async fn watch_all(&self, time: Duration) -> Vec<Vec<Seen>> {
        for observer in &self.observers {
            while observer.try_recv().is_some() {}
        }
        self.bus.sleep(time).await;
        let seen_by = |observer: &SimNode| -> Vec<Seen> {
            let received = std::iter::from_fn(|| observer.try_recv());
            let seen = received.filter_map(|received| {
                let frame = received.frame;
                Seen::of(frame.id().raw(), frame.data(), received.started)
            });
            seen.collect()
        };
        let seen: Vec<_> = self.observers.iter().map(seen_by).collect();
        // whatever happens on a bus: no value twice, and none after a newer one
        seen.iter().for_each(|seen| assert_in_order(seen));
        seen
    }
}

/// Each angle of a node is newer than the one before.
fn assert_in_order(seen: &[Seen]) {
    for id in 1..=6 {
        let of_node = seen.iter().filter(|seen| seen.is_angle && seen.from == id);
        let of_node: Vec<_> = of_node.collect();
        for pair in of_node.windows(2) {
            assert!(pair[0].value < pair[1].value, "{pair:?}");
        }
    }
}

/// What `board` got since the last call, each frame once.
fn heard(board: &Board) -> Vec<Seen> {
    let heard = board.heard.take();
    let seen: Vec<_> = heard.iter().filter_map(|heard| heard.seen).collect();
    assert_in_order(&seen);
    seen
}

/// How many angles of node `id` were in slots, and how many ordinary messages.
fn count(seen: &[Seen], id: u8) -> (usize, usize) {
    let own = seen.iter().filter(|seen| seen.is_angle && seen.from == id);
    let slots = own.clone().filter(|seen| seen.is_slot()).count();
    (slots, own.count() - slots)
}

fn stats(board: &Board) -> [u32; 4] {
    let stats = board.schedule.stats();
    [stats.sent, stats.late, stats.empty, stats.skipped].map(|count| count.get())
}

/// Until every one of `boards` sends in its slots.
async fn until_in_slots(rig: &Rig, boards: &[Board]) {
    for _ in 0..200 {
        if (boards.iter()).all(|board| board.schedule.sending() == Sending::Slots) {
            return;
        }
        rig.bus.sleep(ms(100)).await;
    }
    let sending: Vec<_> = boards.iter().map(|b| b.schedule.sending()).collect();
    panic!("not in their slots after 20 s: {sending:?}");
}

/// The slots of every one of `boards`, as many as `wanted` and in time, and no ordinary messages.
fn assert_slots(boards: &[Board], seen: &[Seen], wanted: RangeInclusive<usize>, what: &str) {
    for board in boards {
        let (slots, ordinary) = count(seen, board.id);
        assert!(
            wanted.contains(&slots),
            "{what}: {slots} of node {}",
            board.id
        );
        assert_eq!(ordinary, 0, "{what}: of node {}", board.id);
    }
    for slot in seen.iter().filter(|seen| seen.is_slot()) {
        assert!(
            slot.is_in_time(0, 0),
            "{what}: {slot:?} at {}",
            slot.offset(0)
        );
    }
}

/// The frame of a slot has one identifier on all buses.
fn assert_same_ids(all: &[Vec<Seen>]) {
    let ids = |seen: &[Seen]| -> BTreeMap<(u8, i16), u32> {
        let slots = seen.iter().filter(|seen| seen.is_slot());
        slots
            .map(|slot| ((slot.from, slot.value), slot.id))
            .collect()
    };
    let first = ids(&all[0]);
    for seen in &all[1..] {
        let mut both = 0;
        for (slot, id) in ids(seen) {
            if let Some(first) = first.get(&slot) {
                assert_eq!(*first, id, "{slot:?}");
                both += 1;
            }
        }
        // but for those at the start and the end
        assert!(both + 8 >= first.len(), "{both} of {}", first.len());
    }
}

async fn every_slot_starts_in_time_on_a_full_bus(buses: usize) {
    run(async {
        let rig = Rig::new(buses);
        let boards = rig.boards();
        until_in_slots(&rig, &boards).await;
        rig.load(&boards);
        rig.bus.sleep(ms(100)).await;
        let before: Vec<_> = boards.iter().map(stats).collect();
        boards.iter().for_each(|board| drop(heard(board)));
        let troubles: Vec<_> = boards.iter().map(Board::troubles).collect();
        let all = rig.watch_all(ms(3_000)).await;
        for seen in &all {
            assert_slots(&boards, seen, 299..=301, "full");
        }
        for (board, before) in boards.iter().zip(troubles) {
            // once, however many buses brought it
            let heard = heard(board);
            for other in boards.iter().filter(|other| other.id != board.id) {
                let (slots, ordinary) = count(&heard, other.id);
                assert!((299..=301).contains(&slots), "{slots} of {}", other.id);
                assert_eq!(ordinary, 0, "of node {}", other.id);
            }
            assert_eq!(board.troubles_since(before), [0, 0], "node {}", board.id);
        }
        let seen = &all[0];
        assert_same_ids(&all);
        for (board, before) in boards.iter().zip(before) {
            let after = stats(board);
            assert_eq!(after[1..], before[1..], "none is late, empty or skipped");
        }
        // the leader's syncs keep out of the slots
        let syncs = seen.iter().filter(|seen| !seen.is_angle);
        assert!((10..=14).contains(&syncs.clone().count()));
        // the block ends for the leader when its own clock says so, which may be `CLOCK_LIMIT` before the observer's
        let close = TABLE.close.get() - CLOCK_LIMIT.get();
        let block = u64::from(TABLE.block_start.get())..u64::from(close);
        for sync in syncs {
            assert!(!block.contains(&sync.offset(0)), "{sync:?}");
        }
    })
    .await;
}

async fn the_nodes_get_into_their_slots_on_a_full_bus(buses: usize) {
    run(async {
        let rig = Rig::new(buses);
        let boards = rig.boards();
        rig.load(&boards);
        until_in_slots(&rig, &boards).await;
        rig.bus.sleep(ms(20)).await;
        let seen = rig.watch(ms(100)).await;
        for slot in seen.iter().filter(|seen| seen.is_slot()) {
            assert!(slot.is_in_time(0, 0), "{slot:?} at {}", slot.offset(0));
        }
        for board in &boards {
            let (slots, ordinary) = count(&seen, board.id);
            assert!((9..=11).contains(&slots), "{slots} of node {}", board.id);
            assert_eq!(ordinary, 0, "of node {}", board.id);
        }
    })
    .await;
}

async fn a_damaged_frame_is_sent_again_in_the_block(buses: usize) {
    run(async {
        let rig = Rig::new(buses);
        let boards = rig.boards();
        until_in_slots(&rig, &boards).await;
        rig.load(&boards);
        rig.bus.sleep(ms(20)).await;
        // the first slot of node 2 is damaged
        let damaged = Arc::new(Mutex::new(None));
        let at = Arc::clone(&damaged);
        rig.bus.set_faults(move |attempt| {
            let id = CanId::from_raw(attempt.frame.id().raw())?;
            let is_slot = id.priority == SLOT_PRIORITY && id.source == 2;
            let mut at = at.lock().unwrap();
            if !is_slot || at.is_some() {
                return None;
            }
            *at = Some(attempt.at);
            Some(Fault::Error(Field::Data))
        });
        let seen = rig.watch(ms(1_000)).await;
        let damaged = damaged.lock().unwrap().expect("node 2 has slots");
        let every = u64::from(TABLE.every.get());
        let cycle = |at: Duration| micros(at) / every;
        for board in &boards {
            let (slots, ordinary) = count(&seen, board.id);
            assert!((99..=101).contains(&slots), "{slots} of node {}", board.id);
            assert_eq!(ordinary, 0, "of node {}", board.id);
        }
        for slot in seen.iter().filter(|seen| seen.is_slot()) {
            if cycle(slot.started) == cycle(damaged) {
                let block = slot_of(1) - 20..u64::from(TABLE.close.get());
                assert!(block.contains(&slot.offset(0)), "{slot:?}");
            } else {
                assert!(slot.is_in_time(0, 0), "{slot:?} at {}", slot.offset(0));
            }
        }
        let again = seen
            .iter()
            .find(|seen| seen.is_slot() && seen.from == 2 && cycle(seen.started) == cycle(damaged));
        assert!(again.expect("sent again").started > damaged);
    })
    .await;
}

async fn a_leader_with_another_time_takes_the_slots_along(buses: usize) {
    /// How far its time is from that of the leader before, in µs.
    const OFF: u64 = 1_000;
    run(async {
        let rig = Rig::quick(buses);
        let mut boards = rig.boards();
        until_in_slots(&rig, &boards).await;
        // a better clock joins, with its slot in the next leg
        let other = Board::new(&rig, 5, 10_000);
        other.set_time(TimeSource::Line, TimeQuality::LINE, OFF);
        // the leader before keeps its place for so long, and nothing changes
        let mut passed = u64::from(HOLD.get()) / 1_000 - 100;
        let mut seen = rig.watch(ms(passed)).await;
        for board in &boards {
            assert_eq!(board.schedule.sending(), Sending::Slots);
        }
        // in its slots by the bus's time, its own beside it
        assert_eq!(other.schedule.sending(), Sending::Slots);
        rig.load(&boards);
        boards.push(other);
        while boards[4].schedule.sending() == Sending::Slots {
            assert!(passed < 20_000, "it doesn't take over");
            seen.extend(rig.watch(ms(100)).await);
            passed += 100;
        }
        // until all have left their slots and are back in them with the new leader
        while !(boards.iter()).all(|board| board.schedule.sending() == Sending::Slots) {
            assert!(passed < 20_000, "not back in their slots");
            seen.extend(rig.watch(ms(100)).await);
            passed += 100;
        }
        assert_in_order(&seen);
        let slots = seen.iter().filter(|seen| seen.is_slot());
        // a node that publishes ordinary messages keeps to no hold: one of its frames may be on the wire at a slot
        let ordinary = seen.iter().filter(|seen| seen.is_angle && !seen.is_slot());
        let last_ordinary = ordinary.map(|seen| seen.started).max();
        let last_ordinary = last_ordinary.expect("the new leader waits for the others");
        for slot in slots.clone() {
            let is_in_time = match slot.started < last_ordinary + us(LONGEST) {
                true => slot.is_in_time(0, LONGEST) || slot.is_in_time(OFF, LONGEST),
                false => slot.is_in_time(OFF, 0),
            };
            assert!(is_in_time, "{slot:?} at {}", slot.offset(0));
        }
        // the two times never share the bus
        let mut last_old = Duration::ZERO;
        let mut first_new = Duration::MAX;
        for slot in slots {
            match slot.is_in_time(OFF, LONGEST) {
                true => first_new = first_new.min(slot.started),
                false => last_old = last_old.max(slot.started),
            }
        }
        assert!(Duration::ZERO < last_old, "it started with the old time");
        assert!(last_old < first_new, "{last_old:?}, {first_new:?}");
        // in between they published as ordinary messages
        for board in &boards[..4] {
            let (slots, ordinary) = count(&seen, board.id);
            assert!(ordinary > 10, "{ordinary} of node {}", board.id);
            let all = slots + ordinary;
            let wanted = passed as usize / 10;
            assert!(
                (wanted - 20..=wanted + 3).contains(&all),
                "{all} of {wanted} of node {}",
                board.id
            );
        }
        let seen = rig.watch(ms(300)).await;
        for board in &boards {
            let (slots, ordinary) = count(&seen, board.id);
            assert!((29..=31).contains(&slots), "{slots} of node {}", board.id);
            assert_eq!(ordinary, 0, "of node {}", board.id);
        }
        for slot in seen.iter().filter(|seen| seen.is_slot()) {
            assert!(slot.is_in_time(OFF, 0), "{slot:?} at {}", slot.offset(OFF));
        }
    })
    .await;
}

async fn a_node_that_starts_late_disturbs_no_slot(buses: usize) {
    run(async {
        let rig = Rig::quick(buses);
        let mut boards = rig.boards();
        until_in_slots(&rig, &boards).await;
        rig.load(&boards);
        rig.bus.sleep(ms(20)).await;
        boards.push(Board::new(&rig, 5, 45_000));
        let (mut seen, mut passed) = (Vec::new(), 0);
        while boards[4].schedule.sending() != Sending::Slots {
            assert!(passed < 5_000, "not in its slots");
            seen.extend(rig.watch(ms(100)).await);
            passed += 100;
        }
        seen.extend(rig.watch(ms(500)).await);
        passed += 500;
        assert_in_order(&seen);
        let wanted = passed as usize / 10;
        for slot in seen.iter().filter(|seen| seen.is_slot()) {
            assert!(slot.is_in_time(0, 0), "{slot:?} at {}", slot.offset(0));
        }
        for board in &boards[..4] {
            let (slots, ordinary) = count(&seen, board.id);
            let is_each = (wanted - 1..=wanted + 1).contains(&slots);
            assert!(is_each, "{slots} of {wanted} of node {}", board.id);
            assert_eq!(ordinary, 0, "of node {}", board.id);
        }
        // nothing until it has the time, then slots only
        let (slots, ordinary) = count(&seen, 5);
        assert!(slots > 40, "{slots}");
        assert_eq!(ordinary, 0);
    })
    .await;
}

/// The leader sends its time at the default period, and the node starts at any moment between two of its syncs.
async fn a_node_that_starts_has_the_time_before_its_wait_ends(buses: usize) {
    for phase in [0, 125] {
        run(async {
            let rig = Rig::new(buses);
            let boards = rig.boards();
            until_in_slots(&rig, &boards).await;
            rig.bus.sleep(ms(phase)).await;
            let late = Board::new(&rig, 5, 45_000);
            let (mut seen, mut passed) = (Vec::new(), 0);
            while late.schedule.sending() != Sending::Slots {
                assert!(passed < 5_000, "not in its slots");
                seen.extend(rig.watch(ms(50)).await);
                passed += 50;
            }
            let (_, ordinary) = count(&seen, 5);
            assert_eq!(ordinary, 0, "it started {phase} ms later, {passed} ms");
        })
        .await;
    }
}

async fn a_node_without_a_clock_publishes_ordinary_messages(buses: usize) {
    run(async {
        let rig = Rig::new(buses);
        let boards = rig.boards();
        let blind = Board::without_stamps(&rig, 5, 45_000);
        until_in_slots(&rig, &boards).await;
        rig.bus.sleep(ms(20)).await;
        assert_eq!(blind.schedule.sending(), Sending::Ordinary(Cause::NoClock));
        let seen = rig.watch(ms(2_000)).await;
        let (slots, ordinary) = count(&seen, 5);
        assert_eq!(slots, 0);
        assert!((195..=201).contains(&ordinary), "{ordinary}");
        // it keeps to no hold: a short frame of it may be on the wire
        let short = schedule::frame_time::worst_case(true, ANGLE_LEN, TABLE.at_least);
        let short = short.get().div_ceil(1_000);
        for slot in seen.iter().filter(|seen| seen.is_slot()) {
            assert!(slot.is_in_time(0, short), "{slot:?} at {}", slot.offset(0));
        }
    })
    .await;
}

async fn a_node_without_the_schedule_delays_a_slot_by_one_frame(buses: usize) {
    run(async {
        let rig = Rig::new(buses);
        let boards = rig.boards();
        until_in_slots(&rig, &boards).await;
        // it knows of no hold and keeps each bus busy
        let senders = rig.others().into_iter().map(|other| (50, other)).collect();
        rig.set_load(spawn_local(fill(
            rig.bus.clone(),
            Priority::LOWEST,
            senders,
        )));
        rig.bus.sleep(ms(20)).await;
        let seen = rig.watch(ms(1_000)).await;
        let mut is_delayed = false;
        for slot in seen.iter().filter(|seen| seen.is_slot()) {
            assert!(
                slot.is_in_time(0, LONGEST),
                "{slot:?} at {}",
                slot.offset(0)
            );
            is_delayed |= !slot.is_in_time(0, 0);
        }
        assert!(is_delayed, "the other node keeps to no hold");
        for board in &boards {
            let (slots, _) = count(&seen, board.id);
            assert!((99..=101).contains(&slots), "{slots} of node {}", board.id);
        }
    })
    .await;
}

async fn a_bus_the_table_is_not_made_for_has_no_slots(buses: usize) {
    let slow = BusBitRates {
        nominal: schedule::BitRate::new(250_000),
        ..RATES
    };
    let cases = [
        (slow, FrameFormat::FdSwitched, Cause::TooSlow),
        (RATES, FrameFormat::Fd, Cause::NoRateSwitch),
    ];
    run(async {
        for (rates, format, cause) in cases {
            let rig = Rig::new(buses);
            let boards = rig.boards();
            until_in_slots(&rig, &boards).await;
            for board in &boards {
                board.schedule.set_bus(rates, format);
            }
            rig.bus.sleep(ms(30)).await;
            let seen = rig.watch(ms(1_000)).await;
            for board in &boards {
                assert_eq!(board.schedule.sending(), Sending::Ordinary(cause));
                let waits = board.nodes.iter().map(SimNode::waiting);
                assert!(waits.max() < Some(3), "nothing is held");
                let (slots, ordinary) = count(&seen, board.id);
                assert_eq!(slots, 0);
                assert!((98..=101).contains(&ordinary), "{ordinary}");
            }
            // with the right bus they go on
            for board in &boards {
                board.schedule.set_bus(RATES, FrameFormat::FdSwitched);
            }
            rig.bus.sleep(ms(30)).await;
            let seen = rig.watch(ms(100)).await;
            assert!(boards.iter().all(|board| count(&seen, board.id).0 >= 9));
        }
    })
    .await;
}

async fn a_node_that_loses_its_id_leaves_its_slots_at_once(buses: usize) {
    run(async {
        // the conflict comes at any time in a cycle, also shortly before a hold
        for wait in [5_500, 7_000, 8_500, 9_300] {
            let rig = Rig::new(buses);
            // the first slot of the cycle is its own: no frame of another node wakes its server before
            assert!((2..=4).all(|id| slot_of(1) < slot_of(id)));
            // nor does its round of ordinary messages, which comes 5 ms after the start of a cycle
            rig.bus.sleep(ms(5)).await;
            let boards = [
                Board::with_discovery(&rig, 1, 45_000),
                Board::new(&rig, 2, -50_000),
                Board::new(&rig, 3, 20_000),
            ];
            boards[1].set_time(TimeSource::Host, TimeQuality::HOST, 0);
            let other = Driver::fd(rig.bus.attach(NodeConfig::default()), true);
            until_in_slots(&rig, &boards).await;
            rig.watch(ms(100)).await;
            let sink = CanSink::<_, CanFdFraming>::new(other, CanNodeId::new(1).unwrap());
            let mut frame = [0; FRAME];
            let mut tx = FramedTx::new(sink, &mut frame);
            // the node keeps its id and its slots at the first heartbeat of the other board, and loses both at its next
            for uptime in [1, 2] {
                let passed = micros(rig.bus.now()) % u64::from(TABLE.every.get());
                rig.bus
                    .sleep(us(u64::from(TABLE.every.get()) - passed + wait))
                    .await;
                let heartbeat = ChorusMessage::Heartbeat(Heartbeat {
                    fixed: true,
                    uptime: Uptime::new(U23::new(uptime).unwrap()),
                    health: Health::Nominal,
                    mode: Mode::Operational,
                    uid_hash: UidHash(1),
                    api_hash: ApiHashBits(0),
                });
                let mut buf = [0; 16];
                let message = heartbeat.to_ww_bytes(&mut buf).unwrap();
                tx.write_message(Kind::Data1 as u8, Priority::NORMAL, message)
                    .await
                    .unwrap();
                tx.flush().await.unwrap();
                // its receivers have it
                rig.bus.sleep(us(LONGEST)).await;
                if uptime == 1 {
                    let seen = rig.watch(ms(100)).await;
                    assert!(count(&seen, 1).0 >= 9, "one heartbeat takes no slot");
                }
            }
            let seen = rig.watch(ms(100)).await;
            assert_eq!(count(&seen, 1), (0, 0), "{wait}");
            assert!(count(&seen, 2).0 >= 9, "the others go on");
        }
    })
    .await;
}

async fn the_slots_begin_on_a_bus_that_lets_no_ordinary_message_through(buses: usize) {
    run(async {
        let rig = Rig::new(buses);
        let boards = rig.boards();
        until_in_slots(&rig, &boards).await;
        // urgent frames of others, from now on without a gap
        let others = [50, 51].map(|id| rig.others().into_iter().map(move |other| (id, other)));
        let senders = others.into_iter().flatten().collect();
        let load = fill(rig.bus.clone(), Priority::saturating(5), senders);
        rig.set_load(spawn_local(load));
        for board in &boards {
            board.schedule.set_bus(RATES, FrameFormat::Fd);
        }
        // the old values fill the controllers, and the servers wait with one more
        rig.bus.sleep(ms(200)).await;
        for board in &boards {
            let cause = Sending::Ordinary(Cause::NoRateSwitch);
            assert_eq!(board.schedule.sending(), cause);
            for node in &board.nodes {
                assert_eq!(node.waiting(), 3);
            }
            board.schedule.set_bus(RATES, FrameFormat::FdSwitched);
        }
        let released = async {
            rig.bus.sleep(ms(60)).await;
            // whatever still waits can go out now
            rig.set_load(spawn_local(async {}));
        };
        let (seen, ()) = tokio::join!(rig.watch(ms(200)), released);
        for board in &boards {
            assert_eq!(board.schedule.sending(), Sending::Slots);
            let (slots, ordinary) = count(&seen, board.id);
            assert!((16..=20).contains(&slots), "{slots} of node {}", board.id);
            assert_eq!(ordinary, 0, "of node {}", board.id);
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn nodes_without_an_async_runtime_send_in_their_slots() {
    run(async {
        let rig = Rig::new(1);
        let board = |id, ppb, stamps| {
            let setup = Setup {
                stamps,
                is_blocking: true,
                ..Setup::new(id, ppb)
            };
            Board::with(&rig, setup)
        };
        let ppb = [50_000, -50_000, 20_000, -30_000];
        let boards: Vec<_> = (1..=4)
            .zip(ppb)
            .map(|(id, ppb)| board(id, ppb, true))
            .collect();
        boards[0].set_time(TimeSource::Host, TimeQuality::HOST, 0);
        until_in_slots(&rig, &boards).await;
        rig.load(&boards);
        rig.bus.sleep(ms(50)).await;
        let before: Vec<_> = boards.iter().map(stats).collect();
        let seen = rig.watch(ms(1_000)).await;
        assert_slots(&boards, &seen, 99..=101, "blocking");
        for (board, before) in boards.iter().zip(before) {
            assert_eq!(
                stats(board)[1..],
                before[1..],
                "none is late, empty or skipped"
            );
        }
        // one that never learns the time publishes the same values as ordinary messages
        rig.set_load(spawn_local(async {}));
        let blind = board(5, 45_000, false);
        rig.bus.sleep(ms(50)).await;
        assert_eq!(blind.schedule.sending(), Sending::Ordinary(Cause::NoClock));
        let joining = u64::from(JOIN_MAX.get()) / 1_000;
        let seen = rig.watch(ms(joining - 100)).await;
        assert_eq!(count(&seen, 5), (0, 0), "it waits for the time");
        rig.bus.sleep(ms(100)).await;
        let seen = rig.watch(ms(1_000)).await;
        let (slots, ordinary) = count(&seen, 5);
        assert_eq!(slots, 0);
        assert!((97..=101).contains(&ordinary), "{ordinary}");
        assert!(boards.iter().all(|board| count(&seen, board.id).0 >= 99));
    })
    .await;
}

/// How a bus breaks.
#[derive(Copy, Clone, Debug)]
enum Breaks {
    /// Its cable is cut at every node.
    Cut,
    /// Every frame on it is damaged.
    Disturbed,
}

impl Breaks {
    fn set(self, rig: &Rig, boards: &[Board], bus: usize, is_broken: bool) {
        match self {
            Breaks::Cut => {
                for board in boards {
                    board.set_connected(bus, !is_broken);
                }
            }
            Breaks::Disturbed if is_broken => {
                rig.buses[bus].set_faults(|_| Some(Fault::Error(Field::Data)));
            }
            Breaks::Disturbed => rig.buses[bus].clear_faults(),
        }
    }
}

/// One bus breaks before, during and after a block, and is repaired some cycles later at the same place in one.
async fn a_broken_bus_takes_no_slot_from_the_others(buses: usize) {
    let close = u64::from(TABLE.close.get());
    // shortly before the hold, in it, on the wire in the first slot, between two slots, in the reserve and after the block
    let places = [
        u64::from(TABLE.every.get()) - 200,
        100,
        slot_of(1) + 50,
        slot_of(2) - 5,
        close - 20,
        close + 300,
    ];
    run(async {
        for breaks in [Breaks::Cut, Breaks::Disturbed] {
            let rig = Rig::new(buses);
            let boards = rig.boards();
            until_in_slots(&rig, &boards).await;
            rig.load(&boards);
            rig.bus.sleep(ms(50)).await;
            let troubles: Vec<_> = boards.iter().map(Board::troubles).collect();
            for (n, place) in places.into_iter().enumerate() {
                let broken = n % buses;
                let what = format!("{breaks:?} bus {broken} at {place}");
                rig.sleep_until(5_000).await;
                boards.iter().for_each(|board| drop(heard(board)));
                let breaking = async {
                    rig.sleep_until(place).await;
                    breaks.set(&rig, &boards, broken, true);
                    rig.bus.sleep(ms(40)).await;
                    breaks.set(&rig, &boards, broken, false);
                };
                let (all, ()) = tokio::join!(rig.watch_all(ms(100)), breaking);
                for (bus, seen) in all.iter().enumerate() {
                    if bus != broken {
                        assert_slots(&boards, seen, 9..=11, &what);
                    }
                }
                let (left, _) = count(&all[broken], 1);
                assert!(left < 9, "{what}: {left} slots on a bus that is broken");
                for (board, before) in boards.iter().zip(&troubles) {
                    let heard = heard(board);
                    for other in boards.iter().filter(|other| other.id != board.id) {
                        let (slots, _) = count(&heard, other.id);
                        assert!((9..=11).contains(&slots), "{what}: {slots}");
                    }
                    // the other buses sent it
                    let since = board.troubles_since(*before);
                    assert_eq!(since, [0, 0], "{what}: node {}", board.id);
                }
                // it is one of them again
                let all = rig.watch_all(ms(100)).await;
                for seen in &all {
                    assert_slots(&boards, seen, 9..=11, &what);
                }
                assert_same_ids(&all);
                for board in &boards {
                    for (bus, health) in board.health().iter().enumerate() {
                        let works = health.tx.works && health.rx.works;
                        assert!(works, "{what}: bus {bus} of node {}", board.id);
                    }
                }
            }
        }
    })
    .await;
}

/// An ordinary frame goes out on the first bus at once. On the last one it waits for a frame of another node, and then for
/// the block: its copy comes later than a copy window. No bus is stuck by that, and no node gets the frame twice.
async fn a_block_longer_than_the_copy_window_loses_nothing(buses: usize) {
    /// Of the ordinary frames
    const SOURCE: u8 = 41;
    run(async {
        for table in LONG {
            let block = Duration::from_micros(table.close.get().into());
            assert!(block > WINDOW.sender());
            let rig = Rig::by(table, buses);
            let boards = rig.boards();
            until_in_slots(&rig, &boards).await;
            rig.bus.sleep(ms(100)).await;
            let mut blocker = rig.others().pop().expect("a bus");
            let mut sender = boards[0].filler();
            let health: Vec<_> = boards.iter().map(Board::health).collect();
            for observer in &rig.observers {
                while observer.try_recv().is_some() {}
            }
            boards.iter().for_each(|board| drop(board.heard.take()));
            for count in 0..20 {
                // so short before the hold that no other frame fits in
                rig.sleep_until(u64::from(table.every.get()) - 150).await;
                assert!(blocker(ordinary_id(Priority::saturating(5), 50, count)));
                rig.bus.sleep(us(10)).await;
                assert!(sender(ordinary_id(Priority::LOWEST, SOURCE, count)));
                rig.sleep_until(5_000).await;
            }
            rig.bus.sleep(ms(20)).await;
            let mut started = vec![BTreeMap::new(); buses];
            for (observer, started) in rig.observers.iter().zip(&mut started) {
                while let Some(received) = observer.try_recv() {
                    let id = received.frame.id().raw();
                    if CanId::from_raw(id).is_some_and(|id| id.source == SOURCE) {
                        let twice = started.insert(id, received.started);
                        assert_eq!(twice, None, "{id:#x}");
                    }
                }
                assert_eq!(started.len(), 20, "a frame is missing");
            }
            let (first, last) = (&started[0], &started[buses - 1]);
            for (id, first) in first {
                let late = last[id] - *first;
                // the frames are as late as this test wants them
                assert!(late > block, "{late:?}");
            }
            for (board, before) in boards.iter().zip(health) {
                let heard = board.heard.take();
                let ids = heard.iter().map(|heard| heard.id);
                let ids: Vec<_> = ids
                    .filter(|id| CanId::from_raw(*id).is_some_and(|id| id.source == SOURCE))
                    .collect();
                if board.id != boards[0].id {
                    let wanted: Vec<_> = first.keys().copied().collect();
                    assert_eq!(ids, wanted, "node {}: each frame once", board.id);
                }
                for (bus, (now, before)) in board.health().iter().zip(before).enumerate() {
                    let what = format!("bus {bus} of node {}", board.id);
                    assert!(now.rx.works, "{what}: {now:?}");
                    assert_eq!(now.tx.cancelled, before.tx.cancelled, "{what}");
                    assert_eq!(now.tx.skipped, before.tx.skipped, "{what}");
                    assert_eq!(now.rx.missing, before.rx.missing, "{what}");
                    assert_eq!(now.rx.late, before.rx.late, "{what}");
                }
            }
            let sender = boards[0].health();
            assert!(sender.iter().all(|bus| bus.tx.works), "{sender:?}");
            let seen = rig.watch_all(ms(100)).await;
            for seen in &seen {
                assert_slots(&boards, seen, 9..=11, "after it");
            }
        }
    })
    .await;
}

/// A server reads no frame for more cycles than the node remembers blocks. Then it gets every one that waited.
async fn a_server_that_was_busy_for_many_cycles_loses_nothing(buses: usize) {
    const CYCLES: usize = 8;
    run(async {
        let rig = Rig::by(LONG[0], buses);
        let boards = rig.boards();
        until_in_slots(&rig, &boards).await;
        rig.bus.sleep(ms(100)).await;
        // behind the slots of a cycle
        rig.sleep_until(8_000).await;
        let late = |board: &Board| -> Vec<_> {
            let health = board.health();
            health.iter().map(|bus| bus.rx.late).collect()
        };
        let (busy, others) = boards.split_first().expect("four boards");
        let before = late(busy);
        drop(heard(busy));
        let stall = ms(10 * CYCLES as u64);
        busy.stalled.set(rig.bus.now() + stall);
        let seen = rig.watch(stall).await;
        rig.bus.sleep(ms(1)).await;
        let heard = heard(busy);
        for other in others {
            assert_eq!(count(&seen, other.id), (CYCLES, 0));
            assert_eq!(count(&heard, other.id), (CYCLES, 0), "of {}", other.id);
        }
        assert_eq!(late(busy), before);
    })
    .await;
}

/// A node that knows the bus's time but can't use its slots gets a frame once, whose copy waited for the block on one bus
/// for longer than a receiver knows a frame.
async fn a_node_out_of_its_slots_gets_no_frame_twice(buses: usize) {
    /// Of the ordinary frames
    const SOURCE: u8 = 41;
    run(async {
        let table = LONG[1];
        let block = Duration::from_micros(table.close.get().into());
        assert!(block > 2 * WINDOW.sender());
        let rig = Rig::by(table, buses);
        let mut boards = rig.boards();
        boards.push(Board::new(&rig, 5, 45_000));
        until_in_slots(&rig, &boards).await;
        let other = &boards[4];
        other.schedule.set_bus(RATES, FrameFormat::Fd);
        rig.bus.sleep(ms(100)).await;
        let cause = Sending::Ordinary(Cause::NoRateSwitch);
        assert_eq!(other.schedule.sending(), cause);
        drop(other.heard.take());
        let sent = send_before_blocks(&rig, &boards[0], SOURCE).await;
        let heard = other.heard.take();
        assert_eq!(ids_of(heard.iter().map(|heard| heard.id), SOURCE), sent);
    })
    .await;
}

/// 20 ordinary frames of `source` through the buses of `board`, one right before each block. On the last bus each waits for a
/// frame of another node, and then for the block. Their identifiers.
async fn send_before_blocks(rig: &Rig, board: &Board, source: u8) -> Vec<u32> {
    let mut blocker = rig.others().pop().expect("a bus");
    let mut sender = board.filler();
    let mut sent = Vec::new();
    for count in 0..20 {
        // so short before the hold that no other frame fits in
        rig.sleep_until(u64::from(rig.table.every.get()) - 150)
            .await;
        assert!(blocker(ordinary_id(Priority::saturating(5), 50, count)));
        rig.bus.sleep(us(10)).await;
        let id = ordinary_id(Priority::LOWEST, source, count);
        assert!(sender(id));
        sent.push(id);
        rig.sleep_until(5_000).await;
    }
    rig.bus.sleep(ms(20)).await;
    sent
}

/// Those of `source`.
fn ids_of(ids: impl Iterator<Item = u32>, source: u8) -> Vec<u32> {
    ids.filter(|id| CanId::from_raw(*id).is_some_and(|id| id.source == source))
        .collect()
}

/// The identifiers of the frames that a receiver on all buses passes on, as a PC has it: without the schedule and the bus's
/// time.
fn receive_without_schedule<const BUSES: usize>(
    rig: &Rig,
) -> (JoinHandle<()>, Rc<RefCell<Vec<u32>>>) {
    let crystal = Crystal::new(&rig.bus, ms(333), 0);
    let nodes: [SimNode; BUSES] =
        std::array::from_fn(|bus| rig.buses[bus].attach(NodeConfig::default()));
    let drivers = || {
        nodes
            .each_ref()
            .map(|node| Driver::fd(node.clone(), true).with_crystal(crystal.clone()))
    };
    let can = RedundantCan::<NoopRawMutex, _, _, BUSES>::new(drivers(), crystal.clone(), WINDOW);
    let rx_drivers = drivers();
    let heard = Rc::<RefCell<Vec<u32>>>::default();
    let ids = Rc::clone(&heard);
    let task = spawn_local(async move {
        let (_tx, mut rx) = can.split::<_, 63, FRAME>(rx_drivers);
        let mut buf = [0; FRAME];
        loop {
            let frame = rx.receive(&mut buf).await.expect("it never fails");
            ids.borrow_mut().push(frame.id);
        }
    });
    (task, heard)
}

/// A receiver that knows nothing of the schedule gets each frame once too, although a copy waits for the block for longer than
/// it knows a frame.
async fn a_receiver_without_the_schedule_gets_no_frame_twice(buses: usize) {
    /// Of the ordinary frames
    const SOURCE: u8 = 41;
    run(async {
        for table in LONG {
            let rig = Rig::by(table, buses);
            let boards = rig.boards();
            until_in_slots(&rig, &boards).await;
            rig.bus.sleep(ms(100)).await;
            let (task, heard) = match buses {
                2 => receive_without_schedule::<2>(&rig),
                3 => receive_without_schedule::<3>(&rig),
                _ => panic!("2 or 3 buses"),
            };
            let sent = send_before_blocks(&rig, &boards[0], SOURCE).await;
            task.abort();
            assert_eq!(ids_of(heard.take().into_iter(), SOURCE), sent);
        }
    })
    .await;
}

async fn a_node_counts_what_became_of_its_slot(buses: usize) {
    run(async {
        let rig = Rig::new(buses);
        let boards = rig.boards();
        until_in_slots(&rig, &boards).await;
        rig.bus.sleep(ms(20)).await;
        let own = boards[1].schedule.slot_stats(0).expect("a slot");
        assert_eq!(u64::from(own.slot.start.get()), slot_of(2));
        assert_eq!(*own.slot, TABLE.slots[own.index]);
        let before: Vec<_> = boards.iter().map(Board::troubles).collect();
        let since = || -> Vec<_> {
            let boards = boards.iter().zip(&before);
            (boards.map(|(board, before)| board.troubles_since(*before))).collect()
        };
        // in three cycles no bus takes the frames of node 2
        rig.sleep_until(5_000).await;
        let set_connected = |is_connected| {
            for bus in 0..buses {
                boards[1].set_connected(bus, is_connected);
            }
        };
        set_connected(false);
        rig.bus.sleep(ms(30)).await;
        set_connected(true);
        rig.bus.sleep(ms(20)).await;
        assert_eq!(since(), [[0, 0], [3, 0], [0, 0], [0, 0]]);
        // node 3 stops before its slot
        rig.sleep_until(100).await;
        boards[2].stop();
        rig.bus.sleep(ms(20)).await;
        assert_eq!(since(), [[0, 0], [3, 0], [0, 1], [0, 0]]);
        let sent = |own: ww_device::can::schedule::OwnSlotStats| own.stats.sent.get();
        for board in &boards {
            let own = board.schedule.slot_stats(0).map(sent).expect("a slot");
            assert_eq!(own, board.schedule.stats().sent.get(), "its only slot");
        }
    })
    .await;
}

/// Each test on one, two and three buses.
macro_rules! on_buses {
    ($($test:ident: $($name:ident = $buses:literal),+;)+) => {
        $(
            mod $test {
                $(
                    #[tokio::test(start_paused = true)]
                    async fn $name() {
                        super::$test($buses).await;
                    }
                )+
            }
        )+
    };
}

on_buses! {
    every_slot_starts_in_time_on_a_full_bus: one = 1, two = 2, three = 3;
    the_nodes_get_into_their_slots_on_a_full_bus: one = 1, two = 2, three = 3;
    a_damaged_frame_is_sent_again_in_the_block: one = 1, two = 2, three = 3;
    a_leader_with_another_time_takes_the_slots_along: one = 1, two = 2, three = 3;
    a_node_that_starts_late_disturbs_no_slot: one = 1, two = 2, three = 3;
    a_node_that_starts_has_the_time_before_its_wait_ends: one = 1, two = 2, three = 3;
    a_node_without_a_clock_publishes_ordinary_messages: one = 1, two = 2, three = 3;
    a_node_without_the_schedule_delays_a_slot_by_one_frame: one = 1, two = 2, three = 3;
    a_bus_the_table_is_not_made_for_has_no_slots: one = 1, two = 2, three = 3;
    a_node_that_loses_its_id_leaves_its_slots_at_once: one = 1, two = 2, three = 3;
    the_slots_begin_on_a_bus_that_lets_no_ordinary_message_through: one = 1, two = 2, three = 3;
    a_node_counts_what_became_of_its_slot: one = 1, two = 2, three = 3;
    a_broken_bus_takes_no_slot_from_the_others: two = 2, three = 3;
    a_block_longer_than_the_copy_window_loses_nothing: two = 2, three = 3;
    a_server_that_was_busy_for_many_cycles_loses_nothing: two = 2, three = 3;
    a_node_out_of_its_slots_gets_no_frame_twice: two = 2, three = 3;
    a_receiver_without_the_schedule_gets_no_frame_twice: two = 2, three = 3;
}

mod servo;
