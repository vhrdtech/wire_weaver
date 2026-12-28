//! Nodes that send by the schedule of their bus (CBUS-23): the boards of `chorus_node_api` with crystals of their own, on
//! a bus that ordinary frames keep busy, seen by an observer with the right time.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chorus::joint_board::{JointBoard, api_impl};
use chorus_bus_api::Angle;
use chorus_node_api::joint_board as board_api;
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
use ww_chorus::time::{NodeTime, PERIOD, Steer, TimeSource};
use ww_chorus::ww_chorus_api::{
    ApiHashBits, BusBitRates, Health, Heartbeat, Mode, NodeId, TimeQuality, UidHash, UniqueId,
    Uptime,
};
use ww_chorus::{ChorusMessage, Node};
use ww_client_server::ww_si::{Micros, Millis, Ppb};
use ww_device::can::hold::SLOT_PRIORITY;
use ww_device::can::schedule::{
    Cause, FrameFormat, Schedule, Sending, Slot, SlotClock, SlotInterrupt, SlotTimer, SlotValue,
};
use ww_device::can::{CanQueue, CanSink, CanSource};
use ww_device::transport::RxFramer;
use ww_device::{Clock, FramedRx, FramedTx, Instant, LinkConfig, MessageTx, Server};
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
/// A frame of an angle. That of a time sync has 12 bytes.
const ANGLE_LEN: usize = 6;
/// Where the angle is in it, after the frame's head and that of the message
const VALUE_AT: usize = 4;
/// The time of the longest frame, µs.
const LONGEST: u64 = 452;
/// A destination that no node has: the frames only keep the bus busy.
const NOBODY: u8 = 62;

const RATES: BusBitRates = BusBitRates {
    nominal: schedule::BitRate::new(500_000),
    data: Some(schedule::BitRate::new(2_000_000)),
};

type Rx<'a> = FramedRx<
    'a,
    CanSource<Driver, 64, 3, CanFdFraming>,
    ww_tap::NoTap,
    RxFramer<'a, CanFdFraming, CanSender, 3>,
>;

fn leaked<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

/// A hardware timer: [Board::start] raises its interrupt.
struct Timer {
    crystal: Crystal,
    wake: Rc<Cell<Instant>>,
}

impl SlotTimer for Timer {
    // a cycle takes several waits
    const WAIT_MAX: Micros<u32> = Micros::new(3_000);

    fn now(&mut self) -> Instant {
        self.crystal.now()
    }

    fn wake_at(&mut self, at: Instant) {
        self.wake.set(at);
    }
}

/// A leg's joint: the nodes 1 to 3 are those of the first leg, 4 to 6 those of the second one.
struct Board {
    id: u8,
    ppb: i32,
    bus: Bus,
    crystal: Crystal,
    node: SimNode,
    hold: HoldDriver,
    clock: &'static SlotClock,
    schedule: &'static Schedule,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for Board {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

impl Board {
    fn new(bus: &Bus, id: u8, ppb: i32) -> Self {
        Self::with(bus, id, ppb, true, None)
    }

    /// Without timestamps the node never learns the time.
    fn without_stamps(bus: &Bus, id: u8, ppb: i32) -> Self {
        Self::with(bus, id, ppb, false, None)
    }

    /// Its server takes part in discovery, with a node id of its own that it can lose.
    fn with_discovery(bus: &Bus, id: u8, ppb: i32) -> Self {
        let about = ww_chorus::discovery::NodeConfig {
            unique_id: UniqueId([id; 16]),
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
        let kept = KeptId::allocated(node_id(id));
        let discovery = NodeDiscovery::new(about, Some(kept), None, id.into());
        Self::with(bus, id, ppb, true, Some(discovery))
    }

    fn with(
        bus: &Bus,
        id: u8,
        ppb: i32,
        stamps: bool,
        discovery: Option<NodeDiscovery<'static>>,
    ) -> Self {
        let node = bus.attach(NodeConfig {
            rx_fifo_len: 64,
            ..NodeConfig::default()
        });
        // an interrupt starts late, by less than `LATE_START`
        node.set_interrupt_delay(us(10));
        let crystal = Crystal::new(bus, ms(u64::from(id) * 777), ppb);
        let driver = || {
            let driver = Driver::fd(node.clone(), true);
            match stamps {
                true => driver.with_crystal(crystal.clone()),
                false => driver,
            }
        };
        let hold = HoldDriver::new(driver());
        let clock = leaked(SlotClock::new());
        let angle: &'static Slot<Angle> = leaked(Slot::new(JointBoard::SLOT_JOINT_ANGLE));
        let values: &'static [&'static dyn SlotValue; 1] = leaked([angle as &dyn SlotValue]);
        let schedule: &'static Schedule = leaked(Schedule::new(TABLE, clock, values));
        schedule.set_bus(RATES, FrameFormat::FdSwitched);
        let wake = Rc::new(Cell::new(crystal.now()));
        let timer = Timer {
            crystal: crystal.clone(),
            wake: Rc::clone(&wake),
        };
        let interrupt = schedule.interrupt(hold.clone(), timer);
        let tasks = vec![
            spawn_local(hold.clone().run()),
            spawn_local(on_timer(node.clone(), crystal.clone(), wake, interrupt)),
            spawn_local(measure(angle, crystal.clone())),
            spawn_local(serve(
                id,
                hold.clone(),
                driver(),
                crystal.clone(),
                clock,
                schedule,
                discovery,
            )),
        ];
        Board {
            id,
            ppb,
            bus: bus.clone(),
            crystal,
            node,
            hold,
            clock,
            schedule,
            tasks,
        }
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

/// The interrupt of the timer, late by the node's interrupt delay.
async fn on_timer(
    node: SimNode,
    crystal: Crystal,
    wake: Rc<Cell<Instant>>,
    mut interrupt: SlotInterrupt<HoldDriver, Timer>,
) {
    loop {
        crystal.wait_until(wake.get()).await;
        node.interrupt().await;
        interrupt.on_interrupt();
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

/// The node's server, for ever.
async fn serve(
    id: u8,
    tx: HoldDriver,
    rx: Driver,
    crystal: Crystal,
    clock: &'static SlotClock,
    schedule: &'static Schedule,
    discovery: Option<NodeDiscovery<'static>>,
) {
    let own = CanNodeId::new(id).expect("a node id");
    let (mut frame, mut assembly) = ([0; FRAME], [0; 3 * MESSAGE + FRAME]);
    let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
    let mut node = Node::<8, 4, 64, 2>::new(JointBoard::CHORUS);
    let (leg, rank) = place_of(id);
    let leg = JointBoard::CHORUS_LEG.first.0 + leg;
    node.join(ww_chorus::GroupId(leg), rank).expect("a joint");
    let mut time = NodeTime::new(PERIOD);
    let sink = CanSink::<_, CanFdFraming>::new(tx, own);
    let source = CanSource::<_, 64, 3, CanFdFraming>::new(rx, own).with_groups();
    let rx: Rx<'_> = FramedRx::with_slots(source, &mut assembly, MESSAGE);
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
    .with_time(&mut time, clock)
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
}

/// Ordinary frames of 64 bytes from each of `senders` in turn, as many as the bus takes. They leave one of the three
/// places of a controller to its server: in a firmware that alone sends, and needn't race another task for room.
async fn fill(
    bus: Bus,
    priority: Priority,
    mut senders: Vec<(u8, impl CanQueue<Error = ww_can_sim::SendError>)>,
) {
    for count in (0..64).cycle() {
        for (source, tx) in &mut senders {
            let id = CanId {
                priority,
                head: CanHeadBits::default(),
                packed: true,
                destination: NOBODY,
                source: *source,
                count,
            };
            let mut is_queued = false;
            while !is_queued {
                if tx.state().waiting < 2 {
                    let queued = tx.try_send(id.to_raw(), &[0; FRAME], None);
                    is_queued = queued.expect("a frame of the bus's form");
                }
                if !is_queued {
                    // the frames that wait take the bus longer than that
                    bus.sleep(us(400)).await;
                }
            }
        }
    }
}

/// A frame with an angle, or with the time.
#[derive(Copy, Clone, Debug)]
struct Seen {
    from: u8,
    priority: Priority,
    is_angle: bool,
    /// Of an angle, 1 more than the last one of the node
    value: i16,
    /// When it started, since the bus was made
    started: Duration,
}

impl Seen {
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

/// The bus with an observer, whose clock is the right time.
struct Rig {
    bus: Bus,
    observer: SimNode,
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
    fn new() -> Self {
        let bus = Bus::new(BusConfig::fd(BitRate::K500, BitRate::M2));
        let observer = bus.attach(NodeConfig {
            rx_fifo_len: 100_000,
            ..NodeConfig::default()
        });
        Rig {
            bus,
            observer,
            load: RefCell::default(),
        }
    }

    /// Four joints up to 100 ppm apart; a host gave the first one the time.
    fn boards(&self) -> Vec<Board> {
        let ppb = [50_000, -50_000, 20_000, -30_000];
        let ids = 1..=4;
        let boards: Vec<_> = ids
            .zip(ppb)
            .map(|(id, ppb)| Board::new(&self.bus, id, ppb))
            .collect();
        boards[0].set_time(TimeSource::Host, TimeQuality::HOST, 0);
        boards
    }

    /// The nodes themselves fill the bus, so their frames wait for their holds.
    fn load(&self, boards: &[Board]) {
        let senders = boards
            .iter()
            .map(|board| (board.id + 40, board.hold.clone()));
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

    /// The angles and syncs of the next `time`.
    async fn watch(&self, time: Duration) -> Vec<Seen> {
        while self.observer.try_recv().is_some() {}
        self.bus.sleep(time).await;
        let received = std::iter::from_fn(|| self.observer.try_recv());
        let seen: Vec<_> = received
            .filter_map(|received| {
                let id = CanId::from_raw(received.frame.id().raw())?;
                let is_mine = id.destination == ALL && id.head.channel == 1;
                let data = received.frame.data();
                is_mine.then(|| Seen {
                    from: id.source,
                    priority: id.priority,
                    is_angle: data.len() == ANGLE_LEN,
                    value: i16::from_le_bytes([data[VALUE_AT], data[VALUE_AT + 1]]),
                    started: received.started,
                })
            })
            .collect();
        // whatever happens on the bus: no value twice, and none after a newer one
        for id in 1..=6 {
            let of_node = seen.iter().filter(|seen| seen.is_angle && seen.from == id);
            let of_node: Vec<_> = of_node.collect();
            for pair in of_node.windows(2) {
                assert!(pair[0].value < pair[1].value, "{pair:?}");
            }
        }
        seen
    }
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

#[tokio::test(start_paused = true)]
async fn every_slot_starts_in_time_on_a_full_bus() {
    run(async {
        let rig = Rig::new();
        let boards = rig.boards();
        until_in_slots(&rig, &boards).await;
        rig.load(&boards);
        rig.bus.sleep(ms(100)).await;
        let before: Vec<_> = boards.iter().map(stats).collect();
        let seen = rig.watch(ms(3_000)).await;
        for board in &boards {
            let (slots, ordinary) = count(&seen, board.id);
            assert!((299..=301).contains(&slots), "{slots} of node {}", board.id);
            assert_eq!(ordinary, 0, "of node {}", board.id);
        }
        for slot in seen.iter().filter(|seen| seen.is_slot()) {
            assert!(slot.is_in_time(0, 0), "{slot:?} at {}", slot.offset(0));
        }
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

#[tokio::test(start_paused = true)]
async fn the_nodes_get_into_their_slots_on_a_full_bus() {
    run(async {
        let rig = Rig::new();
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

#[tokio::test(start_paused = true)]
async fn a_damaged_frame_is_sent_again_in_the_block() {
    run(async {
        let rig = Rig::new();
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

#[tokio::test(start_paused = true)]
async fn a_leader_with_another_time_takes_the_slots_along() {
    /// How far its time is from that of the leader before, in µs.
    const OFF: u64 = 1_000;
    run(async {
        let rig = Rig::new();
        let mut boards = rig.boards();
        until_in_slots(&rig, &boards).await;
        rig.load(&boards);
        rig.bus.sleep(ms(20)).await;
        // a better clock joins, with its slot in the next leg
        let other = Board::new(&rig.bus, 5, 10_000);
        other.set_time(TimeSource::Line, TimeQuality::LINE, OFF);
        boards.push(other);
        let mut seen = Vec::new();
        let mut seconds = 0;
        // until all have left their slots and are back in them with the new leader
        while seconds == 0
            || !(boards.iter()).all(|board| board.schedule.sending() == Sending::Slots)
        {
            assert!(seconds < 20, "not back in their slots");
            seen.extend(rig.watch(ms(1_000)).await);
            seconds += 1;
        }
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
            let wanted = 100 * seconds;
            assert!(
                (wanted - 20..=wanted + 3).contains(&all),
                "{all} of {wanted} of node {}",
                board.id
            );
        }
        let seen = rig.watch(ms(1_000)).await;
        for board in &boards {
            let (slots, ordinary) = count(&seen, board.id);
            assert!((99..=101).contains(&slots), "{slots} of node {}", board.id);
            assert_eq!(ordinary, 0, "of node {}", board.id);
        }
        for slot in seen.iter().filter(|seen| seen.is_slot()) {
            assert!(slot.is_in_time(OFF, 0), "{slot:?} at {}", slot.offset(OFF));
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_node_that_starts_late_disturbs_no_slot() {
    run(async {
        let rig = Rig::new();
        let mut boards = rig.boards();
        until_in_slots(&rig, &boards).await;
        rig.load(&boards);
        rig.bus.sleep(ms(20)).await;
        boards.push(Board::new(&rig.bus, 5, 45_000));
        let seen = rig.watch(ms(5_000)).await;
        assert_eq!(boards[4].schedule.sending(), Sending::Slots);
        for slot in seen.iter().filter(|seen| seen.is_slot()) {
            assert!(slot.is_in_time(0, 0), "{slot:?} at {}", slot.offset(0));
        }
        for board in &boards[..4] {
            let (slots, ordinary) = count(&seen, board.id);
            assert!((499..=501).contains(&slots), "{slots} of node {}", board.id);
            assert_eq!(ordinary, 0, "of node {}", board.id);
        }
        // ordinary messages until it has the time, then slots only
        let own = seen.iter().filter(|seen| seen.is_angle && seen.from == 5);
        let mut own = own.skip_while(|seen| !seen.is_slot());
        assert!(own.all(|seen| seen.is_slot()));
        let (slots, ordinary) = count(&seen, 5);
        assert!(slots > 100, "{slots}");
        assert!(ordinary > 50, "{ordinary}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_node_without_a_clock_publishes_ordinary_messages() {
    run(async {
        let rig = Rig::new();
        let boards = rig.boards();
        let blind = Board::without_stamps(&rig.bus, 5, 45_000);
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

#[tokio::test(start_paused = true)]
async fn a_node_without_the_schedule_delays_a_slot_by_one_frame() {
    run(async {
        let rig = Rig::new();
        let boards = rig.boards();
        // it knows of no hold and keeps the bus busy
        let other = rig.bus.attach(NodeConfig::default());
        let senders = vec![(50, Driver::fd(other, true))];
        rig.set_load(spawn_local(fill(
            rig.bus.clone(),
            Priority::LOWEST,
            senders,
        )));
        until_in_slots(&rig, &boards).await;
        rig.bus.sleep(ms(20)).await;
        let seen = rig.watch(ms(3_000)).await;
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
            assert!((299..=301).contains(&slots), "{slots} of node {}", board.id);
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_bus_the_table_is_not_made_for_has_no_slots() {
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
            let rig = Rig::new();
            let boards = rig.boards();
            until_in_slots(&rig, &boards).await;
            for board in &boards {
                board.schedule.set_bus(rates, format);
            }
            rig.bus.sleep(ms(30)).await;
            let seen = rig.watch(ms(1_000)).await;
            for board in &boards {
                assert_eq!(board.schedule.sending(), Sending::Ordinary(cause));
                assert!(board.node.waiting() < 3, "nothing is held");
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

#[tokio::test(start_paused = true)]
async fn a_node_that_loses_its_id_leaves_its_slots_at_once() {
    run(async {
        // the conflict comes at any time in a cycle, also shortly before a hold
        for wait in [5_500, 7_000, 8_500, 9_300] {
            let rig = Rig::new();
            // the first slot of the cycle is its own: no frame of another node wakes its server before
            assert!((2..=4).all(|id| slot_of(1) < slot_of(id)));
            // nor does its round of ordinary messages, which comes 5 ms after the start of a cycle
            rig.bus.sleep(ms(5)).await;
            let boards = [
                Board::with_discovery(&rig.bus, 1, 45_000),
                Board::new(&rig.bus, 2, -50_000),
                Board::new(&rig.bus, 3, 20_000),
            ];
            boards[1].set_time(TimeSource::Host, TimeQuality::HOST, 0);
            let other = Driver::fd(rig.bus.attach(NodeConfig::default()), true);
            until_in_slots(&rig, &boards).await;
            rig.watch(ms(100)).await;
            let passed = micros(rig.bus.now()) % u64::from(TABLE.every.get());
            rig.bus
                .sleep(us(u64::from(TABLE.every.get()) - passed + wait))
                .await;
            let heartbeat = ChorusMessage::Heartbeat(Heartbeat {
                fixed: true,
                uptime: Uptime::new(U23::new(1).unwrap()),
                health: Health::Nominal,
                mode: Mode::Operational,
                uid_hash: UidHash(1),
                api_hash: ApiHashBits(0),
            });
            let mut buf = [0; 16];
            let message = heartbeat.to_ww_bytes(&mut buf).unwrap();
            let sink = CanSink::<_, CanFdFraming>::new(other, CanNodeId::new(1).unwrap());
            let mut frame = [0; FRAME];
            let mut tx = FramedTx::new(sink, &mut frame);
            tx.write_message(Kind::Data1 as u8, Priority::NORMAL, message)
                .await
                .unwrap();
            tx.flush().await.unwrap();
            // its receivers have it
            rig.bus.sleep(us(LONGEST)).await;
            let seen = rig.watch(ms(100)).await;
            assert_eq!(count(&seen, 1), (0, 0), "{wait}");
            assert!(count(&seen, 2).0 >= 9, "the others go on");
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_slots_begin_on_a_bus_that_lets_no_ordinary_message_through() {
    run(async {
        let rig = Rig::new();
        let boards = rig.boards();
        until_in_slots(&rig, &boards).await;
        // urgent frames of others, from now on without a gap
        let other = || Driver::fd(rig.bus.attach(NodeConfig::default()), true);
        let senders = vec![(50, other()), (51, other())];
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
            assert_eq!(board.node.waiting(), 3);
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
