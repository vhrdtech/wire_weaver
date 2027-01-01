use std::boxed::Box;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::vec::Vec;

use ww_chorus::schedule::{BitRate, BitRates, Bytes, LATE_START, Plan, ResourceId, SlotItem};
use ww_chorus::time::{BusClock, Steer};
use ww_chorus::ww_chorus_api::TimeQuality;
use ww_client_server::ww_si::Ppb;
use ww_client_server::ww_si::origins::{DeviceMicros, UnixMicros};
use ww_link::{CanFdFraming, FramingTx};
use ww_version::GlobalTypeId;

use super::interrupt::READ_TAKES;
use super::*;
use crate::can::hold::{Arming, SlotCounts, TxFrame};
use wire_weaver::Priority;

mod armed;
#[cfg(feature = "slot-servo")]
mod servo;

/// UTC when the node's clock showed 0, the start of a cycle.
const EPOCH: u64 = 1_798_000_000_000_000;
const EVERY: u64 = 10_000;
const GID: GlobalTypeId = GlobalTypeId::new(7);

/// A property of 2 bytes that each of the 2 members of group 0 publishes.
const fn property(path: &'static [ResourceId], keep: bool) -> ScheduledItem<'static> {
    ScheduledItem {
        trait_gid: GID,
        path,
        message_len: Bytes::new(message::published_len(GID, path, 2) as u8),
        keep,
        first_group: GroupIndex::new(0),
        groups: 1,
        members: 2,
    }
}

const RATES: BusBitRates = BusBitRates {
    nominal: BitRate::new(500_000),
    data: Some(BitRate::new(2_000_000)),
};
const PLAN: Plan<'static> = Plan {
    every: Micros::new(EVERY as u32),
    at_least: BitRates {
        nominal: RATES.nominal,
        data: RATES.data,
    },
    items: &[
        property(&[ResourceId(0)], false),
        property(&[ResourceId(1)], true),
    ],
};
const SLOTS: [ww_chorus::schedule::Slot; PLAN.slots_len()] = PLAN.slots();
static TABLE: ScheduleTable<'static> = PLAN.table(&SLOTS);

/// The starts of the slots of rank 1, one for each property.
fn starts() -> [u64; 2] {
    let own = TABLE.slots.iter().filter(|slot| slot.rank.get() == 1);
    let starts: Vec<_> = own.map(|slot| u64::from(slot.start.get())).collect();
    starts.try_into().expect("two properties")
}

/// What the interrupt did, with the first byte of the value of a slot.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Did {
    Hold,
    /// It drops the waiting frames with these values
    Drop(Vec<u8>),
    Slot(u8),
    Close,
    Release,
}

type Log = Rc<RefCell<Vec<(u64, Did)>>>;
/// When blocks without a hold started and ended
type Blocks = Rc<RefCell<Vec<(u64, bool)>>>;
/// The identifiers and bytes of the frames that wait
type Waiting = Rc<RefCell<Vec<(u32, Vec<u8>)>>>;

/// How long it takes to take a frame back, in µs.
const MOVE_TAKES: u64 = 20;

/// The buses of the node.
const BUSES: usize = 2;

/// What becomes of a slot's frame on a bus.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Fate {
    Sent,
    /// It waits until the block is closed
    Waits,
    /// There is no memory for it
    Refused,
}

/// The controllers of the node, as far as the counts go.
struct Controllers {
    fates: Cell<[Fate; BUSES]>,
    waiting: Cell<[u32; BUSES]>,
    counts: Cell<[SlotCounts; BUSES]>,
    /// How long it takes to give them the frame of a slot, in µs
    takes: Cell<u64>,
    /// How long it takes to request it on each bus in turn, in µs, before that. Without it, no bus is told of by itself
    requests: Cell<Option<[u64; BUSES]>>,
    /// How long it takes to fill and prepare one before that
    prepares: Cell<u64>,
    /// How long it takes to read the counts of a bus, or the time of a start there, in µs
    looks: Cell<u64>,
    /// The frames that a hold still has to take back from each bus, 20 µs each, and when it did so
    left: Cell<[u32; BUSES]>,
    /// The buses that don't have the frame of the slot yet, as a frame to take back is in its place
    unprepared: Cell<[bool; BUSES]>,
    /// The buses whose next slot has its place free, as the frame there was taken back
    cleared: Cell<[bool; BUSES]>,
    /// The bus of each frame that was taken back
    taken_from: RefCell<Vec<usize>>,
    /// How many frames were taken back by each time a bus was armed
    armed_after: RefCell<Vec<usize>>,
    moves: RefCell<Vec<u64>>,
    /// When the interrupt made room for received frames
    reads: RefCell<Vec<u64>>,
    /// The received frames that wait in the controllers
    received: Cell<u32>,
    /// When a frame was prepared, with the first byte of its value
    prepared: RefCell<Vec<(u64, u8)>>,
    /// Starts the frames of slots, if there is any
    hardware: armed::Hardware,
    /// The frames of slots on the wire
    #[cfg(feature = "slot-servo")]
    wire: servo::Wire,
}

impl Controllers {
    fn count(&self, change: impl Fn(usize, &mut SlotCounts)) {
        let mut counts = self.counts.get();
        for (bus, counts) in counts.iter_mut().enumerate() {
            change(bus, counts);
        }
        self.counts.set(counts);
    }

    /// The node sends a stop on every bus.
    fn stop(&self) {
        self.count(|_, counts| add(&mut counts.stops, 1));
    }

    fn send(&self) {
        let fates = self.fates.get();
        self.count(|bus, counts| match fates[bus] {
            Fate::Sent => add(&mut counts.sent, 1),
            Fate::Refused => add(&mut counts.dropped, 1),
            Fate::Waits => {}
        });
        let mut waiting = self.waiting.get();
        for (waiting, fate) in waiting.iter_mut().zip(fates) {
            *waiting += u32::from(fate == Fate::Waits);
        }
        self.waiting.set(waiting);
    }

    /// `n` frames that wait on `bus` go out.
    fn deliver(&self, bus: usize, n: u32) {
        let mut waiting = self.waiting.get();
        waiting[bus] -= n;
        self.waiting.set(waiting);
        self.count(|of, counts| add(&mut counts.sent, if of == bus { n as usize } else { 0 }));
    }

    fn close(&self) {
        let waiting = self.waiting.replace([0; BUSES]);
        self.count(|bus, counts| add(&mut counts.dropped, waiting[bus] as usize));
    }
}

struct Can {
    now: Rc<Cell<u64>>,
    log: Log,
    blocks: Blocks,
    waiting: Waiting,
    controllers: Rc<Controllers>,
}

impl Can {
    fn did(&self, did: Did) {
        self.log.borrow_mut().push((self.now.get(), did));
    }
}

impl Can {
    /// Takes one frame back from `bus`, which makes the place for the frame of the slot. False without one.
    fn take_back(&self, bus: usize) -> bool {
        let controllers = &self.controllers;
        let mut left = controllers.left.get();
        let is_taken = left[bus] > 0;
        if is_taken {
            left[bus] -= 1;
            controllers.left.set(left);
            let now = self.now.get();
            controllers.moves.borrow_mut().push(now);
            controllers.taken_from.borrow_mut().push(bus);
            self.now.set(now + MOVE_TAKES);
        }
        let mut unprepared = controllers.unprepared.get();
        unprepared[bus] = false;
        controllers.unprepared.set(unprepared);
        is_taken
    }

    fn go_on_to_slot_on(&self, bus: usize) {
        while self.controllers.unprepared.get()[bus] && self.take_back(bus) {}
    }

    fn note_armed(&self) {
        let moves = self.controllers.moves.borrow().len();
        self.controllers.armed_after.borrow_mut().push(moves);
    }
}

impl CanHold for Can {
    const BUSES: usize = BUSES;
    #[cfg(feature = "slot-servo")]
    const STAMPS_SLOTS: bool = true;
    /// By default no bus of [armed::Hardware] has any: it says [Arming::Never] in each call.
    const ARMS_SLOTS: bool = true;
    const READS_RECEIVED: bool = true;

    fn read_received(&mut self) -> bool {
        self.controllers.reads.borrow_mut().push(self.now.get());
        let left = self.controllers.received.get().checked_sub(1);
        self.controllers.received.set(left.unwrap_or_default());
        left.is_some()
    }

    #[cfg(feature = "slot-servo")]
    fn take_slot_start(&mut self, bus: usize) -> Option<crate::can::TxStamp> {
        self.now.set(self.now.get() + self.controllers.looks.get());
        self.controllers.wire.take(bus, self.now.get())
    }

    fn go_on(&mut self) -> bool {
        let bus = (0..BUSES).find(|bus| self.controllers.left.get()[*bus] > 0);
        bus.is_some_and(|bus| self.take_back(bus))
    }

    fn go_on_to_slot(&mut self) {
        (0..BUSES).for_each(|bus| self.go_on_to_slot_on(bus));
    }

    fn clear_way(&mut self) -> bool {
        let mut cleared = self.controllers.cleared.get();
        let left = self.controllers.left.get();
        let bus = (0..BUSES).find(|bus| left[*bus] > 0 && !cleared[*bus]);
        bus.is_some_and(|bus| {
            cleared[bus] = true;
            self.controllers.cleared.set(cleared);
            self.take_back(bus)
        })
    }

    fn go_on_and_arm(&mut self, at: Instant) -> Arming {
        for bus in 0..BUSES {
            self.go_on_to_slot_on(bus);
            self.note_armed();
        }
        self.controllers.hardware.arm(at, self.now.get())
    }

    fn hold(&mut self) {
        self.did(Did::Hold);
    }

    fn block_starts(&mut self) {
        self.blocks.borrow_mut().push((self.now.get(), true));
    }

    fn block_ends(&mut self) {
        self.blocks.borrow_mut().push((self.now.get(), false));
    }

    fn prepare_slot(&mut self, frame: TxFrame<'_>) {
        let now = self.now.get();
        let mut prepared = self.controllers.prepared.borrow_mut();
        prepared.push((now, frame.data[3]));
        let left = self.controllers.left.get();
        let cleared = self.controllers.cleared.take();
        let is_in_the_way = |bus: usize| left[bus] > 0 && !cleared[bus];
        let unprepared = std::array::from_fn(is_in_the_way);
        self.controllers.unprepared.set(unprepared);
        self.now.set(now + self.controllers.prepares.get());
    }

    fn arm_slot(&mut self, at: Instant) -> Arming {
        assert_eq!(self.controllers.unprepared.get(), [false; BUSES]);
        (0..BUSES).for_each(|_| self.note_armed());
        self.controllers.hardware.arm(at, self.now.get())
    }

    fn is_slot_started(&mut self) -> bool {
        self.controllers.hardware.is_started(self.now.get())
    }

    fn start_slot_on_each(&mut self, frame: TxFrame<'_>, mut started: impl FnMut(usize)) {
        if self.is_slot_started() {
            return self.enter_started(frame, started);
        }
        let Some(requests) = self.controllers.requests.get() else {
            #[cfg(feature = "slot-servo")]
            (0..BUSES).for_each(|bus| self.starts(bus, frame));
            self.start_slot(frame);
            return (0..BUSES).for_each(started);
        };
        for (bus, takes) in requests.into_iter().enumerate() {
            self.now.set(self.now.get() + takes);
            #[cfg(feature = "slot-servo")]
            self.starts(bus, frame);
            started(bus);
        }
        self.start_slot(frame);
    }

    fn send_slot(&mut self, frame: TxFrame<'_>) {
        let id = CanId::from_raw(frame.id).expect("a frame of the link");
        assert_eq!((id.source, id.destination), (5, ALL));
        assert_eq!(id.priority, SLOT_PRIORITY);
        // the head, then 2 bytes in front of the value
        assert_eq!(usize::from(frame.data[0] & 0xf), 4);
        self.did(Did::Slot(frame.data[3]));
        self.controllers.send();
        self.now.set(self.now.get() + self.controllers.takes.get());
    }

    fn close(&mut self) {
        self.did(Did::Close);
        self.controllers.close();
    }

    fn release(&mut self) {
        self.did(Did::Release);
        self.controllers.close();
    }

    fn drop_held(&mut self, mut is: impl FnMut(TxFrame<'_>) -> bool) -> bool {
        let mut dropped = Vec::new();
        self.waiting.borrow_mut().retain(|(id, data)| {
            let is_dropped = is(TxFrame {
                id: *id,
                data,
                mark: None,
            });
            dropped.extend(is_dropped.then(|| data[3]));
            !is_dropped
        });
        self.did(Did::Drop(dropped));
        false
    }

    fn is_held(&mut self) -> bool {
        false
    }

    fn slots(&mut self, bus: usize) -> SlotCounts {
        self.now.set(self.now.get() + self.controllers.looks.get());
        self.controllers.counts.get()[bus]
    }
}

struct Timer {
    now: Rc<Cell<u64>>,
    wake: Rc<Cell<u64>>,
    /// How long it takes to read the time, in µs
    reads: Rc<Cell<u64>>,
}

impl SlotTimer for Timer {
    // shorter than a cycle
    const WAIT_MAX: Micros<u32> = Micros::new(3_000);

    fn now(&mut self) -> Instant {
        let now = self.now.get();
        self.now.set(now + self.reads.get());
        Instant::from_micros(now)
    }

    fn wake_at(&mut self, at: Instant) {
        self.wake.set(at.as_micros());
    }
}

struct Rig<K: SlotCounting = NoSlotCounts> {
    now: Rc<Cell<u64>>,
    wake: Rc<Cell<u64>>,
    reads: Rc<Cell<u64>>,
    log: Log,
    blocks: Blocks,
    waiting: Waiting,
    clock: &'static SlotClock,
    controllers: Rc<Controllers>,
    schedule: &'static Schedule<2, K>,
    angle: &'static Slot<u16>,
    kept: &'static Slot<u16>,
    interrupt: SlotInterrupt<Can, Timer, 2, K>,
}

impl Rig {
    /// Node 5 with rank 1, on the bus the table is made for, without the time.
    fn new() -> Self {
        Self::of(Schedule::new)
    }

    fn with_time() -> Self {
        let rig = Self::new();
        rig.steer(0, 0);
        rig
    }
}

/// [Schedule::new] or [Schedule::new_counting].
type Make<K> = fn(
    &'static ScheduleTable<'static>,
    &'static SlotClock,
    &'static [&'static dyn SlotValue],
) -> Schedule<2, K>;

impl<K: SlotCounting> Rig<K> {
    fn of(make: Make<K>) -> Self {
        let clock: &'static SlotClock = Box::leak(Box::new(SlotClock::new()));
        let angle: &'static Slot<u16> = Box::leak(Box::new(Slot::new(SlotItem::new(&TABLE, 0))));
        let kept: &'static Slot<u16> = Box::leak(Box::new(Slot::new(SlotItem::new(&TABLE, 1))));
        let values: &'static [&'static dyn SlotValue] =
            Box::leak(Box::new([angle as &dyn SlotValue, kept]));
        let schedule: &'static Schedule<2, K> = Box::leak(Box::new(make(&TABLE, clock, values)));
        schedule.set_bus(RATES, FrameFormat::FdSwitched);
        schedule.set_node(CanNodeId::new(5), true);
        schedule.set_ranks(|group| (group == GroupId(0)).then_some(1));
        let (now, wake, log) = (Rc::default(), Rc::default(), Log::default());
        let reads = Rc::default();
        let waiting: Rc<RefCell<Vec<_>>> = Rc::default();
        let blocks = Blocks::default();
        let controllers = Rc::new(Controllers {
            fates: Cell::new([Fate::Sent; BUSES]),
            waiting: Cell::new([0; BUSES]),
            counts: Cell::default(),
            takes: Cell::new(0),
            requests: Cell::new(None),
            prepares: Cell::new(0),
            looks: Cell::new(0),
            left: Cell::default(),
            unprepared: Cell::default(),
            cleared: Cell::default(),
            taken_from: RefCell::default(),
            armed_after: RefCell::default(),
            moves: RefCell::default(),
            reads: RefCell::default(),
            received: Cell::default(),
            prepared: RefCell::default(),
            hardware: armed::Hardware::default(),
            #[cfg(feature = "slot-servo")]
            wire: servo::Wire::default(),
        });
        let can = Can {
            now: Rc::clone(&now),
            log: Rc::clone(&log),
            blocks: Rc::clone(&blocks),
            waiting: Rc::clone(&waiting),
            controllers: Rc::clone(&controllers),
        };
        let timer = Timer {
            now: Rc::clone(&now),
            wake: Rc::clone(&wake),
            reads: Rc::clone(&reads),
        };
        Rig {
            now,
            wake,
            reads,
            log,
            blocks,
            waiting,
            clock,
            controllers,
            schedule,
            angle,
            kept,
            interrupt: schedule.interrupt(can, timer),
        }
    }

    /// The bus's time is `off` µs more than the node's own one and [EPOCH].
    fn steer(&self, local: u64, off: u64) {
        let mut clock = self.clock;
        clock.steer(Steer {
            local: DeviceMicros::from_raw(local),
            shared: UnixMicros::from_raw(EPOCH + local + off),
            rate: Ppb::new(0),
            error: Micros::new(1),
            quality: TimeQuality::LINE,
        });
    }

    /// Runs the interrupt whenever it is due before `end`, each time `late` µs late. What it did.
    fn run(&mut self, end: u64, late: u64) -> Vec<(u64, Did)> {
        while self.wake.get() < end {
            self.now.set(self.wake.get().max(self.now.get()) + late);
            self.interrupt.on_interrupt();
        }
        self.log.take()
    }
}

fn at(micros: u64) -> Instant {
    Instant::from_micros(micros)
}

fn slots(did: Vec<(u64, Did)>) -> Vec<u8> {
    let slots = did.into_iter().filter_map(|(_, did)| match did {
        Did::Slot(value) => Some(value),
        _ => None,
    });
    slots.collect()
}

fn counts<K: SlotCounting>(schedule: &Schedule<2, K>) -> [u32; 4] {
    numbers(schedule.stats())
}

fn numbers(stats: SlotStats) -> [u32; 4] {
    [stats.sent, stats.late, stats.empty, stats.skipped].map(|count| count.get())
}

#[test]
fn a_cycle_is_a_hold_the_slots_and_a_release() {
    let mut rig = Rig::with_time();
    rig.angle.set(0x0101, at(0));
    rig.angle.set(0x0202, at(EVERY));
    rig.kept.set(0x0303, at(0));
    // it joins in the cycle that is on, and waits for the next one
    assert_eq!(rig.run(EVERY - 10, 0), []);
    assert_eq!(rig.schedule.sending(), Sending::Ordinary(Cause::Waiting));
    let ([first, second], close) = (starts(), u64::from(TABLE.close.get()));
    let expected = [
        (EVERY, Did::Hold),
        (EVERY + first, Did::Slot(2)),
        (EVERY + second, Did::Slot(3)),
        (EVERY + close, Did::Close),
        (EVERY + close, Did::Release),
    ];
    let near = |did: Vec<(u64, Did)>, expected: &[(u64, Did)]| {
        assert_eq!(did.len(), expected.len(), "{did:?}");
        for ((at, did), (due, expected)) in did.iter().zip(expected) {
            assert_eq!(did, expected);
            // the 2 µs a step may be early
            assert!(at.abs_diff(*due) <= 2, "{did:?} at {at}, due at {due}");
        }
    };
    near(rig.run(2 * EVERY - 10, 0), &expected);
    assert_eq!(rig.schedule.sending(), Sending::Slots);
    assert_eq!(counts(rig.schedule), [2, 0, 0, 0]);
    // no new values: one slot stays empty, the other one repeats
    let again = [0, 2, 3, 4].map(|n| &expected[n]);
    let again = again.map(|(at, did)| (at + EVERY, did.clone()));
    near(rig.run(3 * EVERY - 10, 0), &again);
    assert_eq!(counts(rig.schedule), [3, 0, 1, 0]);
}

#[test]
fn received_frames_are_read_between_the_steps() {
    let mut rig = Rig::with_time();
    rig.angle.set(0x0101, at(0));
    rig.run(EVERY - 10, 0);
    rig.controllers.reads.take();
    rig.angle.set(0x0202, at(EVERY));
    rig.run(2 * EVERY - 10, 0);
    let reads = rig.controllers.reads.take();
    let near = |due: u64| reads.iter().any(|read| read.abs_diff(due) <= 2);
    assert!(near(EVERY), "after the hold: {reads:?}");
    let close = EVERY + u64::from(TABLE.close.get());
    assert!(near(close), "after the release: {reads:?}");
}

#[test]
fn every_received_frame_that_waits_is_read() {
    let mut rig = Rig::with_time();
    rig.angle.set(0x0101, at(0));
    rig.run(EVERY - 10, 0);
    rig.controllers.received.set(3);
    // the hold is the only step until then
    rig.run(EVERY + 5, 0);
    assert_eq!(rig.controllers.received.get(), 0);
}

#[test]
fn received_frames_are_read_before_and_after_the_counts_of_a_slot() {
    let mut rig = Rig::of(Schedule::<2, EachSlot<BUSES>>::new_counting);
    rig.steer(0, 0);
    rig.kept.set(0x0202, at(0));
    let slot = EVERY + starts()[1];
    rig.run(slot - 5, 0);
    rig.controllers.looks.set(20);
    rig.controllers.reads.take();
    rig.run(slot + 5, 0);
    let end = rig.now.get();
    assert!(end >= slot + 20 * BUSES as u64, "the counts took no time");
    let reads = rig.controllers.reads.take();
    // the counts are the only thing that takes time here, so the first ones were before them
    assert!(
        reads.contains(&slot),
        "before the counts: {reads:?}, slot at {slot}"
    );
    assert_eq!(reads.last(), Some(&end), "after the counts, slot at {slot}");
}

#[test]
fn a_slot_comes_before_received_frames() {
    let mut rig = Rig::with_time();
    rig.angle.set(0x0101, at(0));
    rig.run(EVERY - 10, 0);
    rig.angle.set(0x0202, at(EVERY));
    // the preparation ends just before the slot, and no hardware starts it
    rig.controllers
        .prepares
        .set(u64::from(LEAD_DEFAULT.get()) - READ_TAKES);
    rig.controllers.reads.take();
    rig.run(2 * EVERY - 10, 0);
    let slot = EVERY + starts()[0];
    let is_close = |read: &u64| (slot - READ_TAKES - 2..slot).contains(read);
    let reads = rig.controllers.reads.take();
    assert!(!reads.iter().any(is_close), "{reads:?}, slot at {slot}");
}

#[test]
fn a_late_interrupt_is_counted() {
    let mut rig = Rig::with_time();
    rig.kept.set(1, at(0));
    rig.run(EVERY - 10, 0);
    rig.run(2 * EVERY - 10, u64::from(LATE_START.get()) + 5);
    assert_eq!(counts(rig.schedule), [1, 1, 1, 0]);
    // it sleeps through the whole block, then through its end
    rig.now.set(2 * EVERY + u64::from(TABLE.close.get()) + 1);
    rig.interrupt.on_interrupt();
    assert_eq!(rig.log.take(), []);
    assert_eq!(counts(rig.schedule), [1, 1, 1, 2]);
    rig.run(3 * EVERY + 10, 0);
    rig.now.set(3 * EVERY + u64::from(TABLE.close.get()) + 1);
    rig.interrupt.on_interrupt();
    let did: Vec<_> = rig.log.take().into_iter().map(|(_, did)| did).collect();
    assert_eq!(did, [Did::Close, Did::Release]);
    assert_eq!(counts(rig.schedule), [1, 1, 1, 4]);
}

#[test]
fn a_jump_of_the_clock_ends_the_block() {
    let mut rig = Rig::with_time();
    rig.kept.set(1, at(0));
    rig.run(EVERY + 100, 0);
    // beyond what a clock slews
    rig.steer(EVERY + 100, 5_000_000);
    rig.now.set(EVERY + 101);
    rig.interrupt.on_interrupt();
    let did: Vec<_> = rig.log.take().into_iter().map(|(_, did)| did).collect();
    assert_eq!(did, [Did::Release]);
    assert_eq!(rig.schedule.sending(), Sending::Ordinary(Cause::Waiting));
    assert_eq!(counts(rig.schedule), [0, 0, 0, 2]);
}

#[test]
fn the_time_to_give_a_frame_to_the_buses_counts_as_late() {
    let limit = u64::from(LATE_START.get());
    for (takes, late) in [(limit - 10, 0), (limit + 5, 1)] {
        let mut rig = Rig::with_time();
        rig.controllers.takes.set(takes);
        rig.kept.set(1, at(0));
        rig.run(2 * EVERY - 10, 0);
        assert_eq!(counts(rig.schedule), [1, late, 1, 0], "{takes}");
    }
}

/// What the drivers do after the requests makes no slot late.
#[test]
fn a_bus_is_late_by_its_own_start() {
    let limit = u64::from(LATE_START.get());
    for (requests, late) in [
        ([2, 2], [0, 0]),
        ([2, limit + 5], [0, 1]),
        ([limit + 5, 2], [1, 1]),
    ] {
        let mut rig = Rig::of(Schedule::<2, EachSlot<BUSES>>::new_counting);
        rig.steer(0, 0);
        rig.controllers.requests.set(Some(requests));
        rig.controllers.takes.set(limit + 5);
        rig.kept.set(1, at(0));
        rig.run(2 * EVERY - 10, 0);
        let on = |bus| rig.schedule.late_on(bus).map(|count| count.get());
        assert_eq!([0, 1].map(on), late.map(Some), "{requests:?}");
        assert_eq!(on(BUSES), None);
        // a frame counts once, on however many buses it was late
        let is_late = u32::from(late.contains(&1));
        assert_eq!(counts(rig.schedule), [1, is_late, 1, 0]);
    }
}

/// When the slots of the second cycle started, with a new value for each. A frame takes `takes` µs to prepare.
fn started(takes: u64, lead: Micros<u32>) -> ([u64; 2], [u32; 4]) {
    let rig = Rig::with_time();
    let mut rig = Rig {
        interrupt: rig.interrupt.with_lead(lead),
        ..rig
    };
    rig.controllers.prepares.set(takes);
    rig.angle.set(0x0101, at(EVERY));
    rig.kept.set(0x0202, at(EVERY));
    let did = rig.run(2 * EVERY - 10, 0).into_iter();
    let slots = did.filter(|(_, did)| matches!(did, Did::Slot(_)));
    let slots: Vec<_> = slots.map(|(at, _)| at - EVERY).collect();
    let slots = slots.try_into().expect("two slots");
    (slots, counts(rig.schedule))
}

/// A task that sets the value of the first slot runs in between.
#[test]
fn a_hold_gives_way_between_the_frames_it_takes_back() {
    const LEAD: u64 = 100;
    let [first, _] = starts();
    let until = EVERY + first - LEAD;
    // some, and more than there is time for before the slot is prepared
    for (left, is_soon_done) in [(4, true), ((first / (2 * MOVE_TAKES)) as u32 + 4, false)] {
        let rig = Rig::with_time();
        let mut rig = Rig {
            interrupt: rig.interrupt.with_lead(Micros::new(LEAD as u32)),
            ..rig
        };
        rig.run(EVERY - 10, 0);
        rig.controllers.left.set([left, 0]);
        rig.angle.set(0x0101, at(EVERY));
        let (mut done, mut free) = (0, 0);
        while rig.wake.get() < until {
            free += rig.wake.get().saturating_sub(rig.now.get());
            rig.run(rig.wake.get() + 1, 0);
            let moves = rig.controllers.moves.borrow().len();
            assert!(moves <= done + 1, "one frame in an interrupt");
            done = moves;
        }
        assert!(
            free >= done as u64 * MOVE_TAKES,
            "{free} µs for others, {done} frames"
        );
        let did = rig.run(2 * EVERY - 10, 0);
        let slot = did.iter().find(|(_, did)| *did == Did::Slot(1));
        let start = slot.expect("the slot has a value").0;
        assert!(start.abs_diff(EVERY + first) <= 2, "{start}, of {left}");
        assert_eq!(rig.controllers.left.get(), [0; BUSES], "of {left}");
        let last = rig.controllers.moves.borrow().last().copied();
        let (prepared, _) = rig.controllers.prepared.borrow()[0];
        let is_done = last.is_some_and(|last| last < prepared);
        assert_eq!(is_done, is_soon_done, "before the slot, of {left}");
        assert_eq!(counts(rig.schedule), [1, 0, 1, 0]);
    }
}

/// As on two buses at full load: the slot is so close behind the hold that there is no time to take all frames back first.
#[test]
fn a_slot_needs_one_frame_taken_back_on_each_bus() {
    let [first, _] = starts();
    let rig = Rig::with_time();
    let mut rig = Rig {
        interrupt: rig.interrupt.with_lead(Micros::new(first as u32)),
        ..rig
    };
    rig.run(EVERY - 10, 0);
    rig.angle.set(0x0101, at(EVERY));
    rig.controllers.left.set([3; BUSES]);
    let did = rig.run(2 * EVERY - 10, 0);
    let start = EVERY + first;
    assert!(did.contains(&(start, Did::Slot(1))), "on time: {did:?}");
    let armed_after = rig.controllers.armed_after.borrow()[..BUSES].to_vec();
    assert_eq!(armed_after, [1, 2], "no bus waits for the next one");
    assert_eq!(
        rig.controllers.left.get(),
        [0; BUSES],
        "the rest comes later"
    );
    assert_eq!(rig.controllers.moves.borrow().len(), 3 * BUSES);
    assert_eq!(counts(rig.schedule), [1, 0, 1, 0]);
}

/// With time for two frames between the hold and the preparation, each bus has the place for the slot by then.
#[test]
fn each_bus_gets_the_place_for_its_slot_first() {
    let [first, _] = starts();
    let rig = Rig::with_time();
    let mut rig = Rig {
        // two frames with a pause as long after each, and a third one doesn't fit
        interrupt: rig.interrupt.with_lead(Micros::new((first - 200) as u32)),
        ..rig
    };
    rig.run(EVERY - 10, 0);
    rig.angle.set(0x0101, at(EVERY));
    rig.controllers.left.set([3; BUSES]);
    rig.run(2 * EVERY - 10, 0);
    let taken_from = rig.controllers.taken_from.borrow();
    assert_eq!(taken_from[..BUSES], [0, 1], "before the others of bus 0");
    assert_eq!(taken_from.len(), 3 * BUSES);
    let armed_after = rig.controllers.armed_after.borrow()[..BUSES].to_vec();
    let prepared = rig.controllers.prepared.borrow()[0].0;
    let moves = rig.controllers.moves.borrow();
    let before = moves.iter().filter(|at| **at < prepared).count();
    assert!(before >= BUSES, "{before} before the preparation");
    assert_eq!(armed_after, [before; BUSES], "none in the preparation");
}

#[test]
fn a_slot_starts_on_time_though_its_frame_takes_long() {
    let [first, second] = starts();
    let (slots, counts) = started(200, LEAD_DEFAULT);
    assert!(slots[0].abs_diff(first) <= 2, "{slots:?}");
    // prepared after the start of the first one at the earliest
    let second = second.max(first + 200);
    assert!(slots[1].abs_diff(second) <= 2, "{slots:?}");
    assert_eq!(counts[0], 2);
    let is_late = second > starts()[1] + u64::from(LATE_START.get());
    assert_eq!(counts[1], u32::from(is_late));
}

#[test]
fn a_slot_that_is_not_prepared_in_time_is_late() {
    let [first, second] = starts();
    // too long for the time between the two slots, not for the one before the first
    let takes = second - first + u64::from(LATE_START.get()) + 5;
    assert!(takes < first, "the table has room for that");
    let (slots, counts) = started(takes, Micros::new(5_000));
    assert!(slots[0].abs_diff(first) <= 2, "{slots:?}");
    assert!(slots[1].abs_diff(first + takes) <= 2, "{slots:?}");
    assert_eq!(counts, [2, 1, 0, 0]);
}

#[test]
fn an_interrupt_ahead_of_its_slot_waits_for_the_start() {
    for (late, start_ahead) in [(0, 0), (12, 0), (25, 0), (0, 13), (12, 13), (17, 13)] {
        let rig = Rig::with_time();
        let start = SlotStart {
            wake_ahead: Micros::new(30),
            start_ahead: Micros::new(start_ahead),
        };
        let mut rig = Rig {
            interrupt: rig.interrupt.with_start(start),
            ..rig
        };
        rig.reads.set(1);
        // on a bus that takes less, the servo would step back after the first slot
        #[cfg(feature = "slot-servo")]
        rig.controllers.wire.takes_on_each(start_ahead.into());
        rig.angle.set(0x0101, at(EVERY));
        rig.kept.set(0x0202, at(EVERY));
        let did = rig.run(2 * EVERY - 10, late).into_iter();
        let slots: Vec<_> = did
            .filter(|(_, did)| matches!(did, Did::Slot(_)))
            .map(|(at, _)| at - EVERY)
            .collect();
        assert_eq!(slots.len(), 2, "each once: {slots:?}");
        for (at, start) in slots.iter().zip(starts()) {
            let due = start - u64::from(start_ahead);
            assert!((due..=due + 2).contains(at), "{at}, due at {due}");
        }
        assert_eq!(counts(rig.schedule), [2, 0, 0, 0]);
    }
}

#[test]
fn an_interrupt_later_than_its_wait_starts_the_frame_at_once() {
    let rig = Rig::with_time();
    let start = SlotStart {
        wake_ahead: Micros::new(30),
        start_ahead: Micros::new(0),
    };
    let mut rig = Rig {
        interrupt: rig.interrupt.with_start(start),
        ..rig
    };
    rig.reads.set(1);
    rig.kept.set(0x0202, at(EVERY));
    let late = 30 + u64::from(LATE_START.get()) + 5;
    let did = rig.run(2 * EVERY - 10, late);
    assert_eq!(slots(did), [2]);
    // the empty slot has no frame to wait for
    assert_eq!(counts(rig.schedule), [1, 1, 1, 0]);
}

#[test]
fn a_value_set_after_the_preparation_goes_out_in_the_next_cycle() {
    let mut rig = Rig::with_time();
    let [first, _] = starts();
    let prepared = EVERY + first - u64::from(LEAD_DEFAULT.get());
    rig.angle.set(0x0101, at(EVERY));
    rig.run(prepared + 10, 0);
    let (at_time, value) = rig.controllers.prepared.borrow()[0];
    assert!(at_time.abs_diff(prepared) <= 2, "{at_time}");
    assert_eq!(value, 1);
    rig.angle.set(0x0202, at(prepared + 10));
    assert_eq!(slots(rig.run(2 * EVERY - 10, 0)), [1]);
    assert_eq!(slots(rig.run(3 * EVERY - 10, 0)), [2]);
    assert_eq!(counts(rig.schedule)[0], 2);
}

#[test]
fn a_prepared_frame_does_not_go_out_with_an_id_the_node_lost() {
    let mut rig = Rig::with_time();
    let [first, _] = starts();
    rig.angle.set(0x0101, at(EVERY));
    rig.kept.set(0x0202, at(EVERY));
    rig.run(EVERY + first - 100, 0);
    assert_eq!(rig.controllers.prepared.borrow().len(), 1);
    rig.schedule.keep_node(|_| false);
    assert_eq!(slots(rig.run(2 * EVERY - 10, 0)), Vec::<u8>::new());
    assert_eq!(counts(rig.schedule), [0, 0, 0, 2]);
}

#[test]
fn the_slots_of_missed_cycles_are_skipped_once() {
    let close = u64::from(TABLE.close.get());
    let [first, _] = starts();
    // after the block, and between the two slots
    for (last, sent) in [(2 * EVERY - 100, 1), (EVERY + first + 10, 0)] {
        for missed in [1, 2, 7] {
            let mut rig = Rig::with_time();
            rig.kept.set(1, at(0));
            rig.run(last, 0);
            assert_eq!(rig.schedule.sending(), Sending::Slots);
            assert_eq!(counts(rig.schedule), [sent, 0, 1, 0]);
            rig.now.set((2 + missed) * EVERY + close + 1);
            rig.interrupt.on_interrupt();
            let counted = counts(rig.schedule);
            assert_eq!(counted, [sent, 0, 1, 2], "{missed} from {last}");
            assert_eq!(rig.schedule.sending(), Sending::Ordinary(Cause::Waiting));
        }
    }
}

#[test]
fn a_jump_of_the_clock_after_the_block_skips_no_slot() {
    let mut rig = Rig::with_time();
    rig.kept.set(1, at(0));
    rig.run(2 * EVERY - 100, 0);
    rig.steer(2 * EVERY - 100, 5_000_000);
    rig.now.set(2 * EVERY - 99);
    rig.interrupt.on_interrupt();
    assert_eq!(rig.schedule.sending(), Sending::Ordinary(Cause::Waiting));
    assert_eq!(counts(rig.schedule), [1, 0, 1, 0]);
}

#[test]
fn a_node_that_starts_keeps_its_values_until_it_has_the_time() {
    let rig = Rig::new();
    let mut out = [0; 8];
    let mut is_sent = |now| {
        rig.kept.set(0x0606, at(now));
        matches!(
            rig.schedule.ordinary(1, at(now), &mut out),
            Ordinary::Message(..)
        )
    };
    let max = u64::from(JOIN_MAX.get());
    assert!(!is_sent(50));
    assert!(rig.schedule.is_joining(at(50 + max - 1)));
    assert!(!is_sent(50 + max - 1));
    // no leader gives the time
    assert!(is_sent(50 + max));
    assert!(!rig.schedule.is_joining(at(50 + max)));
}

#[test]
fn a_node_that_had_the_time_keeps_no_value() {
    let mut rig = Rig::new();
    assert!(rig.schedule.is_joining(at(0)));
    rig.steer(0, 0);
    rig.run(2 * EVERY - 10, 0);
    assert_eq!(rig.schedule.sending(), Sending::Slots);
    assert!(!rig.schedule.is_joining(at(2 * EVERY)));
}

#[test]
fn a_node_that_its_clock_takes_out_of_the_slots_waits_with_the_rest_only() {
    let mut rig = Rig::new();
    rig.steer(0, 0);
    rig.run(2 * EVERY - 10, 0);
    assert_eq!(rig.schedule.sending(), Sending::Slots);
    let left = 2 * EVERY;
    rig.schedule.leave(at(left));
    assert!(rig.schedule.is_joining(at(left)));
    rig.kept.set(0x0606, at(left));
    let mut out = [0; 8];
    let message = rig.schedule.ordinary(1, at(left), &mut out);
    assert!(matches!(message, Ordinary::Message(..)), "a value goes out");
    let max = u64::from(REJOIN_MAX.get());
    assert!(rig.schedule.is_joining(at(left + max - 1)));
    assert!(!rig.schedule.is_joining(at(left + max)));
}

#[test]
fn a_node_that_can_have_no_slots_keeps_no_value() {
    let rig = Rig::new();
    rig.schedule.set_node(None, false);
    assert!(!rig.schedule.is_joining(at(0)));
}

#[test]
fn without_a_clock_the_values_are_ordinary_messages() {
    let mut rig = Rig::new();
    rig.schedule.end_joining();
    rig.angle.set(0x0505, at(2 * EVERY));
    rig.kept.set(0x0606, at(0));
    assert_eq!(rig.run(2 * EVERY + 10, 0), []);
    assert_eq!(rig.schedule.sending(), Sending::Ordinary(Cause::NoClock));
    let mut out = [0; 8];
    let now = at(2 * EVERY + 10);
    let mut messages = |n| match rig.schedule.ordinary(n, now, &mut out) {
        Ordinary::Message(len, _) => Some(out[..len].to_vec()),
        Ordinary::Nothing => None,
        Ordinary::Over => panic!("two slots, and no block"),
    };
    let first = messages(0).expect("a new value");
    assert_eq!(first[first.len() - 2..], [5, 5]);
    assert_eq!(messages(0), None);
    assert!(messages(1).is_some());
    assert!(messages(1).is_some(), "it is repeated");
    assert!(matches!(
        rig.schedule.ordinary(2, now, &mut out),
        Ordinary::Over
    ));
    rig.schedule.ordinary_done();
    // with the time, a slot doesn't repeat what went out before
    rig.steer(2 * EVERY + 10, 0);
    rig.run(4 * EVERY - 10, 0);
    assert_eq!(rig.schedule.sending(), Sending::Slots);
    assert!(matches!(
        rig.schedule.ordinary(0, now, &mut out),
        Ordinary::Over
    ));
    assert_eq!(counts(rig.schedule)[2], 1);
}

#[test]
fn a_node_says_why_it_cannot_use_its_slots() {
    type Change = fn(&Rig);
    let cases: [(Change, Cause); 8] = [
        (
            |rig| rig.schedule.set_bus(RATES, FrameFormat::Fd),
            Cause::NoRateSwitch,
        ),
        (
            |rig| rig.schedule.set_bus(RATES, FrameFormat::Classic),
            Cause::OtherFormat,
        ),
        (
            |rig| rig.schedule.set_node(CanNodeId::new(5), false),
            Cause::OtherFormat,
        ),
        (
            |rig| {
                let slow = BusBitRates {
                    nominal: BitRate::new(250_000),
                    ..RATES
                };
                rig.schedule.set_bus(slow, FrameFormat::FdSwitched);
            },
            Cause::TooSlow,
        ),
        (|rig| rig.schedule.set_node(None, true), Cause::NoNodeId),
        (
            |rig| {
                rig.schedule.with(|state| state.facts.has_too_many = true);
            },
            Cause::TooManySlots,
        ),
        (
            |rig| {
                let mut clock = rig.clock;
                clock.doubt(Micros::new(CLOCK_LIMIT.get() + 1));
            },
            Cause::ClockOff,
        ),
        (
            |rig| {
                rig.schedule.with(|state| state.facts.bus = None);
            },
            Cause::BusUnknown,
        ),
    ];
    for (change, cause) in cases {
        let mut rig = Rig::with_time();
        rig.run(EVERY + 10, 0);
        assert_eq!(rig.schedule.sending(), Sending::Slots);
        change(&rig);
        rig.run(2 * EVERY + 10, 0);
        assert_eq!(rig.schedule.sending(), Sending::Ordinary(cause));
    }
}

#[test]
fn a_node_without_slots_knows_the_time_of_each_block() {
    let close = u64::from(TABLE.close.get());
    let mut rig = Rig::with_time();
    rig.schedule.keep_node(|_| false);
    assert_eq!(rig.run(3 * EVERY - 10, 0), [], "nothing is held");
    assert_eq!(rig.schedule.sending(), Sending::Ordinary(Cause::NoNodeId));
    let blocks = rig.blocks.take();
    // it joins in the block that is on
    let expected = [0, 1, 2].map(|n| [(n * EVERY, true), (n * EVERY + close, false)]);
    let expected = expected.as_flattened();
    assert_eq!(blocks.len(), expected.len(), "{blocks:?}");
    for ((at, is_start), (due, expected)) in blocks.iter().zip(expected) {
        assert_eq!(is_start, expected, "{blocks:?}");
        assert!(at.abs_diff(*due) <= 2, "{blocks:?}");
    }
    // the clock jumps in a block
    rig.run(3 * EVERY + 100, 0);
    rig.steer(3 * EVERY + 100, 5_000_000 + close);
    rig.now.set(3 * EVERY + 101);
    rig.interrupt.on_interrupt();
    let last = rig.blocks.take().last().copied();
    assert_eq!(last, Some((3 * EVERY + 101, false)));
    // without the bus's time it knows of none
    let mut rig = Rig::new();
    rig.run(3 * EVERY, 0);
    assert_eq!(*rig.blocks.borrow(), []);
}

#[test]
fn a_node_with_more_slots_than_room_uses_none() {
    let clock: &'static SlotClock = Box::leak(Box::new(SlotClock::new()));
    let angle: &'static Slot<u16> = Box::leak(Box::new(Slot::new(SlotItem::new(&TABLE, 0))));
    let kept: &'static Slot<u16> = Box::leak(Box::new(Slot::new(SlotItem::new(&TABLE, 1))));
    let values: &'static [&'static dyn SlotValue] =
        Box::leak(Box::new([angle as &dyn SlotValue, kept]));
    let schedule = Schedule::<1>::new(&TABLE, clock, values);
    schedule.set_ranks(|_| Some(1));
    assert_eq!(schedule.own_slots(), 1);
    assert_eq!(schedule.with(|state| state.facts.has_too_many), Some(true));
    schedule.set_ranks(|_| None);
    assert_eq!(schedule.own_slots(), 0);
}

#[test]
fn no_sync_is_queued_around_a_block() {
    let mut rig = Rig::with_time();
    // not in its slots yet
    assert_eq!(rig.schedule.sync_from(at(5), at(0)), at(5));
    rig.run(EVERY + 10, 0);
    let (close, guard) = (
        u64::from(TABLE.close.get()),
        u64::from(TABLE.sync_guard().get()),
    );
    let from = |now: u64, due: u64| rig.schedule.sync_from(at(now), at(due)).as_micros();
    assert_eq!(from(EVERY, 0), EVERY + close);
    assert_eq!(from(EVERY + close - 1, 0), EVERY + close);
    assert_eq!(from(EVERY + close, 0), EVERY + close);
    let last = 2 * EVERY - guard - 1;
    assert_eq!(from(last, 0), last);
    assert_eq!(from(last + 1, 0), 2 * EVERY + close);
    // a sync of a later cycle
    assert_eq!(from(EVERY + close, 5 * EVERY + 3), 5 * EVERY + close);
    assert_eq!(
        from(EVERY + close, 6 * EVERY - guard - 1),
        6 * EVERY - guard - 1
    );
}

#[test]
fn a_task_is_woken_before_its_slot() {
    use core::future::Future;
    use core::task::{Context, Poll, Waker};
    let mut rig = Rig::with_time();
    // the value has to be there when the frame is prepared
    let first = starts()[0].saturating_sub(LEAD_DEFAULT.get().into());
    let mut cx = Context::from_waker(Waker::noop());
    let angle = rig.angle;
    let mut from = 0;
    for lead in [300, first + 200, EVERY + 100] {
        let wait = || angle.before(Micros::new(lead as u32));
        let mut before = core::pin::pin!(wait());
        assert_eq!(before.as_mut().poll(&mut cx), Poll::Pending);
        // the first wait after a change may miss a cycle
        from += 2 * EVERY;
        rig.run(from, 0);
        assert_eq!(before.as_mut().poll(&mut cx), Poll::Ready(()));
        let mut before = core::pin::pin!(wait());
        assert_eq!(before.as_mut().poll(&mut cx), Poll::Pending);
        let due = from + (first + EVERY - lead % EVERY) % EVERY;
        rig.run(due, 0);
        assert_eq!(before.as_mut().poll(&mut cx), Poll::Pending, "{lead}");
        rig.run(due + 1, 0);
        assert_eq!(before.as_mut().poll(&mut cx), Poll::Ready(()), "{lead}");
        from += EVERY;
    }
}

/// The slot is sent before all else, and the wake-up that was due before it still comes.
#[test]
fn a_late_slot_takes_no_wake_up_from_a_task() {
    use core::future::Future;
    use core::task::{Context, Poll, Waker};
    let mut rig = Rig::with_time();
    let [first, second] = starts();
    let mut cx = Context::from_waker(Waker::noop());
    // due 20 µs before the first slot, for the second one of the next cycle
    let prepared = (second - u64::from(LEAD_DEFAULT.get())).max(first);
    let lead = Micros::new((EVERY + prepared - (first - 20)) as u32);
    let kept = rig.kept;
    let mut before = core::pin::pin!(kept.before(lead));
    assert_eq!(before.as_mut().poll(&mut cx), Poll::Pending);
    rig.run(2 * EVERY - 10, 0);
    rig.angle.set(0x0101, at(2 * EVERY));
    rig.run(2 * EVERY + first - 30, 0);
    // the wait may have ended in the cycle before
    let _ = before.as_mut().poll(&mut cx);
    let mut before = core::pin::pin!(kept.before(lead));
    assert_eq!(before.as_mut().poll(&mut cx), Poll::Pending);
    rig.now.set(2 * EVERY + first + 5);
    rig.interrupt.on_interrupt();
    assert_eq!(slots(rig.log.take()), [1]);
    assert_eq!(before.as_mut().poll(&mut cx), Poll::Ready(()));
}

#[test]
fn the_head_of_a_slot_is_the_one_the_framer_writes() {
    let rates = BitRates {
        nominal: RATES.nominal,
        data: RATES.data,
    };
    for len in [1, 4, 7, 8, 12, 60, 62] {
        let bytes: Vec<u8> = (0..len as u8).map(|n| n + 1).collect();
        let mut buf = [0; 64];
        let mut framer = FramingTx::<CanFdFraming>::new(&mut buf);
        assert!(framer.write(Kind::Data1 as u8, &bytes).expect("it fits"));
        let (frame_len, _) = framer.flush_frame().expect("a frame");
        let (head, head_len) = message::frame_head(len, rates);
        let mut expected = [0; 64];
        expected[..head_len].copy_from_slice(&head[..head_len]);
        expected[head_len..head_len + len].copy_from_slice(&bytes);
        assert_eq!(message::frame_len(len, rates), Some(frame_len));
        assert_eq!(framer.buf()[..frame_len], expected[..frame_len], "{len}");
    }
}

/// The frame of an ordinary message, as the server's framer and sink write it.
fn frame_of(message: &[u8], priority: Priority) -> (u32, Vec<u8>) {
    let mut buf = [0; 64];
    let mut framer = FramingTx::<CanFdFraming>::new(&mut buf);
    assert!(framer.write(Kind::Data1 as u8, message).expect("it fits"));
    let (len, _) = framer.flush_frame().expect("a frame");
    let id = CanId {
        priority,
        head: CanHeadBits {
            kind: MessageKind::Full,
            channel: Kind::Data1 as u8,
        },
        packed: true,
        destination: ALL,
        source: 5,
        count: 3,
    };
    (id.to_raw(), framer.buf()[..len].to_vec())
}

#[test]
fn the_slots_begin_without_an_older_value_that_waits() {
    let mut rig = Rig::with_time();
    rig.schedule.end_joining();
    rig.run(10, 0);
    rig.angle.set(0x0101, at(0));
    rig.kept.set(0x0202, at(0));
    let mut out = [0; 8];
    for n in 0..2 {
        let Ordinary::Message(len, age) = rig.schedule.ordinary(n, at(400), &mut out) else {
            panic!("a new value");
        };
        assert_eq!(age.as_micros(), [400, 0][n], "`keep` has no age");
        // the server hands the second one over until later
        if n == 0 {
            let first = frame_of(&out[..len], ORDINARY_MAX);
            rig.waiting.borrow_mut().push(first);
            rig.schedule.ordinary_done();
        }
    }
    let second = frame_of(&out[..4], ORDINARY_MAX);
    // the same bytes, but no value of a slot: an answer, another property, and one of another length
    let head = out[..2].to_vec();
    let other = [head[0], head[1] ^ 0x20, 7, 7];
    let long = [head[0], head[1], 8, 8, 8, 8];
    let others = [
        frame_of(&out[..4], Priority::saturating(3)),
        frame_of(&other, ORDINARY_MAX),
        frame_of(&long, ORDINARY_MAX),
    ];
    rig.waiting.borrow_mut().extend(others.clone());
    // the first one makes room for the second one
    let did = rig.run(2 * EVERY - 10, 0);
    let did: Vec<_> = did.into_iter().map(|(_, did)| did).collect();
    assert_eq!(did, [Did::Hold, Did::Drop([1].to_vec()), Did::Release]);
    assert_eq!(rig.schedule.sending(), Sending::Ordinary(Cause::Waiting));
    // no further one keeps it from its slots
    rig.angle.set(0x0303, at(2 * EVERY));
    let next = rig.schedule.ordinary(0, at(2 * EVERY), &mut out);
    assert!(matches!(next, Ordinary::Over));
    rig.waiting.borrow_mut().push(second);
    rig.schedule.ordinary_done();
    let did = rig.run(3 * EVERY - 10, 0);
    assert_eq!(did[1].1, Did::Drop([2].to_vec()));
    assert_eq!(slots(did), [3, 2]);
    assert_eq!(*rig.waiting.borrow(), others);
    // once is enough
    let did = rig.run(4 * EVERY - 10, 0);
    assert!(!did.iter().any(|(_, did)| matches!(did, Did::Drop(_))));
}

#[test]
fn a_change_of_the_ranks_sends_no_value_again() {
    let mut rig = Rig::with_time();
    let [first, _] = starts();
    // not too old in any of these cycles
    rig.angle.set(0x0101, at(9 * EVERY));
    rig.kept.set(0x0202, at(0));
    // the node gets the slots of rank 0 in the middle of the block
    assert_eq!(slots(rig.run(EVERY + first + 10, 0)), [1]);
    let as_rank = |rank| {
        let schedule = rig.schedule;
        schedule.set_ranks(move |group| (group == GroupId(0)).then_some(rank));
    };
    as_rank(0);
    let rest = rig.run(2 * EVERY - 10, 0);
    assert_eq!(
        slots(rest),
        Vec::<u8>::new(),
        "the new slots count from the next cycle on"
    );
    let did = rig.run(3 * EVERY - 10, 0);
    assert_eq!(slots(did), [2], "`keep` repeats, the other value went out");
    let schedule = rig.schedule;
    schedule.set_ranks(|group| (group == GroupId(0)).then_some(1));
    assert_eq!(slots(rig.run(4 * EVERY - 10, 0)), [2]);
}

#[test]
fn a_value_older_than_a_period_is_not_sent() {
    let [first, _] = starts();
    // when the frame is prepared
    let slot = EVERY + first - u64::from(LEAD_DEFAULT.get());
    let late = 7;
    for (measured, sent) in [
        // how late the interrupt is doesn't count
        (slot - EVERY, &[1, 2][..]),
        (slot - EVERY - 3, &[2]),
        (0, &[2]),
        // while the interrupt ran
        (slot + 100, &[1, 2]),
    ] {
        let mut rig = Rig::with_time();
        rig.schedule.end_joining();
        rig.angle.set(0x0101, at(measured));
        rig.kept.set(0x0202, at(0));
        assert_eq!(slots(rig.run(2 * EVERY - 10, late)), sent, "{measured}");
        assert_eq!(counts(rig.schedule)[2], u32::from(sent.len() == 1));
    }
    // the same for ordinary messages
    let mut out = [0; 8];
    for (now, is_sent) in [(100 + EVERY, true), (101 + EVERY, false)] {
        let rig = Rig::new();
        rig.schedule.end_joining();
        rig.angle.set(0x0101, at(100));
        let message = rig.schedule.ordinary(0, at(now), &mut out);
        assert_eq!(matches!(message, Ordinary::Message(..)), is_sent, "{now}");
    }
}

#[test]
fn a_node_that_loses_its_id_sends_in_no_further_slot() {
    let mut rig = Rig::with_time();
    let [first, _] = starts();
    rig.angle.set(0x0101, at(EVERY));
    rig.kept.set(0x0202, at(EVERY));
    assert_eq!(slots(rig.run(EVERY + first + 10, 0)), [1]);
    rig.schedule.keep_node(|source| source.get() != 5);
    assert_eq!(slots(rig.run(3 * EVERY - 10, 0)), Vec::<u8>::new());
    assert_eq!(rig.schedule.sending(), Sending::Ordinary(Cause::NoNodeId));
}

#[test]
fn a_cycle_that_was_broken_off_has_no_ordinary_messages() {
    let mut rig = Rig::with_time();
    rig.kept.set(0x0202, at(0));
    assert_eq!(slots(rig.run(2 * EVERY - 100, 0)), [2]);
    rig.steer(2 * EVERY - 100, 5_000_000);
    let now = 2 * EVERY - 99;
    rig.now.set(now);
    rig.interrupt.on_interrupt();
    let mut out = [0; 8];
    let mut ordinary = |now| rig.schedule.ordinary(1, at(now), &mut out);
    assert!(matches!(ordinary(now + EVERY - 1), Ordinary::Over));
    assert!(matches!(ordinary(now + EVERY), Ordinary::Message(..)));
}

/// A node that counts each of its two slots, shortly before its second cycle. In the first one both had a value, and
/// their frames had the `fates`.
fn counting(fates: [Fate; BUSES]) -> Rig<EachSlot<BUSES>> {
    let mut rig = Rig::of(Schedule::new_counting);
    rig.steer(0, 0);
    rig.kept.set(1, at(0));
    rig.angle.set(1, at(EVERY));
    rig.controllers.fates.set(fates);
    rig.run(2 * EVERY - 10, 0);
    rig
}

/// Those not sent and those delayed, of both slots.
fn troubles(rig: &Rig<EachSlot<BUSES>>) -> [[u32; 2]; 2] {
    [0, 1].map(|n| {
        let of = rig.schedule.slot_stats(n).expect("two slots");
        [of.not_sent.get(), of.delayed.get()]
    })
}

#[test]
fn a_nodes_api_shows_each_slot() {
    use ww_chorus::ww_chorus_api as api;
    let mut rig = counting([Fate::Waits; BUSES]);
    // no bus sends the first slot's frame until the block is over
    rig.run(2 * EVERY + 10, 0);
    let own = rig.schedule.slot_stats(1).expect("two slots");
    let report = api::SlotReport::from(own);
    assert_eq!(usize::from(report.slot.get()), own.index);
    assert_eq!(u64::from(report.start.get().0), starts()[1]);
    let counts = [report.sent, report.late, report.empty, report.skipped];
    assert_eq!(counts.map(|count| count.get().0), numbers(own.stats));
    assert_eq!(report.not_sent.get().0, own.not_sent.get());
    assert_eq!(report.delayed.get().0, own.delayed.get());
    assert!(own.not_sent.get() > 0, "it shows which count is which");
    assert_eq!(api::Sending::from(Sending::Slots), api::Sending::Slots);
    let ordinary = api::Sending::from(Sending::Ordinary(Cause::NoClock));
    assert_eq!(ordinary, api::Sending::Ordinary(api::Cause::NoClock));
}

#[test]
fn each_count_keeps_its_name_in_the_api() {
    use ww_chorus::ww_chorus_api::SlotReport;
    let own = OwnSlotStats {
        index: 2,
        slot: &TABLE.slots[2],
        stats: SlotStats {
            sent: Count::new(11),
            late: Count::new(12),
            empty: Count::new(13),
            skipped: Count::new(14),
        },
        not_sent: Count::new(15),
        delayed: Count::new(16),
    };
    let SlotReport {
        slot,
        start,
        sent,
        late,
        empty,
        skipped,
        not_sent,
        delayed,
    } = own.into();
    assert_eq!(slot.get(), 2);
    assert_eq!(start.get().0, TABLE.slots[2].start.get());
    let counts = [sent, late, empty, skipped, not_sent, delayed];
    assert_eq!(counts.map(|count| count.get().0), [11, 12, 13, 14, 15, 16]);
}

#[test]
fn each_slot_has_its_place_and_its_counts() {
    let mut rig = counting([Fate::Sent; BUSES]);
    // no new angle, then a late one
    rig.run(3 * EVERY - 10, 0);
    rig.angle.set(2, at(3 * EVERY));
    rig.run(4 * EVERY - 10, u64::from(LATE_START.get()) + 5);
    let own = [0, 1].map(|n| rig.schedule.slot_stats(n).expect("two slots"));
    for (own, start) in own.iter().zip(starts()) {
        assert_eq!(*own.slot, TABLE.slots[own.index]);
        assert_eq!(
            (own.slot.rank.get(), u64::from(own.slot.start.get())),
            (1, start)
        );
    }
    assert_eq!(
        own.map(|own| own.slot.item),
        [0, 1].map(|n| TABLE.slots[n * 2].item)
    );
    assert_eq!(
        own.map(|own| numbers(own.stats)),
        [[2, 1, 1, 0], [3, 1, 0, 0]]
    );
    assert_eq!(counts(rig.schedule), [5, 2, 1, 0], "the sum of both");
    assert_eq!(rig.schedule.slot_stats(2), None);
    // it sleeps through a block
    rig.now.set(4 * EVERY + u64::from(TABLE.close.get()) + 1);
    rig.interrupt.on_interrupt();
    let skipped = [0, 1].map(|n| rig.schedule.slot_stats(n).unwrap().stats.skipped.get());
    assert_eq!(skipped, [1, 1]);
}

#[test]
fn a_frame_that_no_bus_sent_is_counted_once() {
    use Fate::{Refused, Sent, Waits};
    for (fates, not_sent) in [
        ([Sent, Sent], 0),
        ([Sent, Waits], 0),
        ([Refused, Sent], 0),
        ([Waits, Waits], 1),
        ([Waits, Refused], 1),
        ([Refused, Refused], 1),
    ] {
        let mut rig = counting(fates);
        assert_eq!(troubles(&rig), [[0, 0]; 2], "the next cycle tells");
        rig.run(2 * EVERY + 10, 0);
        assert_eq!(troubles(&rig), [[not_sent, 0]; 2], "{fates:?}");
        // the angle has no new value, the other one repeats
        rig.run(3 * EVERY + 10, 0);
        assert_eq!(troubles(&rig), [[not_sent, 0], [2 * not_sent, 0]]);
    }
}

#[test]
fn frames_that_wait_leave_in_their_order() {
    let mut rig = Rig::of(Schedule::<2, EachSlot<BUSES>>::new_counting);
    rig.steer(0, 0);
    rig.kept.set(1, at(0));
    rig.angle.set(1, at(EVERY));
    rig.controllers.fates.set([Fate::Waits; BUSES]);
    let [_, second] = starts();
    rig.run(EVERY + second + 10, 0);
    // both wait on each bus, and one bus sends the first
    rig.controllers.deliver(1, 1);
    rig.run(2 * EVERY + 10, 0);
    assert_eq!(troubles(&rig), [[0, 0], [1, 0]]);
}

#[test]
fn a_stop_delays_the_slots_beside_it() {
    let [first, second] = starts();
    for (from, delayed) in [
        // before the first slot, between the two, and after the last one
        (10, [1, 0]),
        (first - 10, [1, 0]),
        (first + 10, [1, 1]),
        (second - 10, [1, 1]),
        (second + 10, [0, 1]),
    ] {
        let mut rig = counting([Fate::Sent; BUSES]);
        rig.angle.set(2, at(2 * EVERY));
        rig.run(2 * EVERY + from, 0);
        rig.controllers.stop();
        rig.run(3 * EVERY + 10, 0);
        assert_eq!(troubles(&rig), delayed.map(|n| [0, n]), "{from}");
    }
}

#[test]
fn a_slot_keeps_its_counts_through_a_change_of_the_ranks() {
    let mut rig = counting([Fate::Waits; BUSES]);
    rig.run(2 * EVERY + 10, 0);
    let before = [0, 1].map(|n| rig.schedule.slot_stats(n));
    let as_rank = |rank| {
        let schedule = rig.schedule;
        schedule.set_ranks(move |group| (group == GroupId(0)).then_some(rank));
    };
    as_rank(1);
    assert_eq!([0, 1].map(|n| rig.schedule.slot_stats(n)), before);
    // other slots begin at 0
    as_rank(0);
    let other = rig.schedule.slot_stats(0).expect("two slots");
    assert_eq!((numbers(other.stats), other.not_sent.get()), ([0; 4], 0));
    assert_ne!(Some(other.index), before[0].map(|before| before.index));
}

#[test]
fn a_schedule_without_counts_is_no_larger() {
    // three words of 4 bytes and a pointer: 16 bytes on a 32-bit controller
    assert_eq!(
        size_of::<Option<Own<()>>>(),
        16 + 2 * (size_of::<usize>() - 4)
    );
    assert_eq!(size_of::<NoSlotCounts>(), 0);
    let with = size_of::<Schedule<4, EachSlot>>();
    assert!(with > size_of::<Schedule<4>>(), "{with}");
}
