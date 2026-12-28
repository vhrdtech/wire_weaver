use std::boxed::Box;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::vec::Vec;

use ww_chorus::schedule::{
    BitRate, BitRates, Bytes, Plan, ResourceId, SlotItem,
};
use ww_chorus::time::{BusClock, Steer};
use ww_chorus::ww_chorus_api::TimeQuality;
use ww_client_server::ww_si::Ppb;
use ww_client_server::ww_si::origins::{DeviceMicros, UnixMicros};
use ww_link::{CanFdFraming, FramingTx};
use ww_version::GlobalTypeId;

use super::*;
use crate::can::hold::TxFrame;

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
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Did {
    Hold,
    Slot(u8),
    Close,
    Release,
}

type Log = Rc<RefCell<Vec<(u64, Did)>>>;

struct Can {
    now: Rc<Cell<u64>>,
    log: Log,
}

impl Can {
    fn did(&self, did: Did) {
        self.log.borrow_mut().push((self.now.get(), did));
    }
}

impl CanHold for Can {
    fn hold(&mut self) {
        self.did(Did::Hold);
    }

    fn send_slot(&mut self, frame: TxFrame<'_>) {
        let id = CanId::from_raw(frame.id).expect("a frame of the link");
        assert_eq!((id.source, id.destination), (5, ALL));
        assert_eq!(id.priority, SLOT_PRIORITY);
        // the head, then 2 bytes in front of the value
        assert_eq!(usize::from(frame.data[0] & 0xf), 4);
        self.did(Did::Slot(frame.data[3]));
    }

    fn close(&mut self) {
        self.did(Did::Close);
    }

    fn release(&mut self) {
        self.did(Did::Release);
    }

    fn drop_held(&mut self, _is: impl FnMut(TxFrame<'_>) -> bool) {}

    fn is_held(&mut self) -> bool {
        false
    }
}

struct Timer {
    now: Rc<Cell<u64>>,
    wake: Rc<Cell<u64>>,
}

impl SlotTimer for Timer {
    // shorter than a cycle
    const WAIT_MAX: Micros<u32> = Micros::new(3_000);

    fn now(&mut self) -> Instant {
        Instant::from_micros(self.now.get())
    }

    fn wake_at(&mut self, at: Instant) {
        self.wake.set(at.as_micros());
    }
}

struct Rig {
    now: Rc<Cell<u64>>,
    wake: Rc<Cell<u64>>,
    log: Log,
    clock: &'static SlotClock,
    schedule: &'static Schedule<2>,
    angle: &'static Slot<u16>,
    kept: &'static Slot<u16>,
    interrupt: SlotInterrupt<Can, Timer, 2>,
}

impl Rig {
    /// Node 5 with rank 1, on the bus the table is made for, without the time.
    fn new() -> Self {
        let clock: &'static SlotClock = Box::leak(Box::new(SlotClock::new()));
        let angle: &'static Slot<u16> = Box::leak(Box::new(Slot::new(SlotItem::new(&TABLE, 0))));
        let kept: &'static Slot<u16> = Box::leak(Box::new(Slot::new(SlotItem::new(&TABLE, 1))));
        let values: &'static [&'static dyn SlotValue] = Box::leak(Box::new([angle as &dyn SlotValue, kept]));
        let schedule: &'static Schedule<2> =
            Box::leak(Box::new(Schedule::new(&TABLE, clock, values)));
        schedule.set_bus(RATES, FrameFormat::FdSwitched);
        schedule.set_node(CanNodeId::new(5), true);
        schedule.set_ranks(|group| (group == GroupId(0)).then_some(1));
        let (now, wake, log) = (Rc::default(), Rc::default(), Log::default());
        let can = Can {
            now: Rc::clone(&now),
            log: Rc::clone(&log),
        };
        let timer = Timer {
            now: Rc::clone(&now),
            wake: Rc::clone(&wake),
        };
        Rig {
            now,
            wake,
            log,
            clock,
            schedule,
            angle,
            kept,
            interrupt: schedule.interrupt(can, timer),
        }
    }

    fn with_time() -> Self {
        let rig = Self::new();
        rig.steer(0, 0);
        rig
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

fn counts(schedule: &Schedule<2>) -> [u32; 4] {
    let stats = schedule.stats();
    [stats.sent, stats.late, stats.empty, stats.skipped].map(|count| count.get())
}

#[test]
fn a_cycle_is_a_hold_the_slots_and_a_release() {
    let mut rig = Rig::with_time();
    rig.angle.set(0x0101);
    rig.angle.set(0x0202);
    rig.kept.set(0x0303);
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
    let again = [expected[0], expected[2], expected[3], expected[4]];
    let again = again.map(|(at, did)| (at + EVERY, did));
    near(rig.run(3 * EVERY - 10, 0), &again);
    assert_eq!(counts(rig.schedule), [3, 0, 1, 0]);
}

#[test]
fn a_late_interrupt_is_counted() {
    let mut rig = Rig::with_time();
    rig.kept.set(1);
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
    rig.kept.set(1);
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
fn without_a_clock_the_values_are_ordinary_messages() {
    let mut rig = Rig::new();
    rig.angle.set(0x0505);
    rig.kept.set(0x0606);
    assert_eq!(rig.run(2 * EVERY + 10, 0), []);
    assert_eq!(rig.schedule.sending(), Sending::Ordinary(Cause::NoClock));
    let mut out = [0; 8];
    let mut messages = |n| match rig.schedule.ordinary(n, &mut out) {
        Ordinary::Message(len) => Some(out[..len].to_vec()),
        Ordinary::Nothing => None,
        Ordinary::Over => panic!("two slots, and no block"),
    };
    let first = messages(0).expect("a new value");
    assert_eq!(first[first.len() - 2..], [5, 5]);
    assert_eq!(messages(0), None);
    assert!(messages(1).is_some());
    assert!(messages(1).is_some(), "it is repeated");
    assert!(matches!(
        rig.schedule.ordinary(2, &mut out),
        Ordinary::Over
    ));
    // with the time, a slot doesn't repeat what went out before
    rig.steer(2 * EVERY + 10, 0);
    rig.run(4 * EVERY - 10, 0);
    assert_eq!(rig.schedule.sending(), Sending::Slots);
    assert!(matches!(
        rig.schedule.ordinary(0, &mut out),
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
fn a_node_with_more_slots_than_room_uses_none() {
    let clock: &'static SlotClock = Box::leak(Box::new(SlotClock::new()));
    let angle: &'static Slot<u16> = Box::leak(Box::new(Slot::new(SlotItem::new(&TABLE, 0))));
    let kept: &'static Slot<u16> = Box::leak(Box::new(Slot::new(SlotItem::new(&TABLE, 1))));
    let values: &'static [&'static dyn SlotValue] = Box::leak(Box::new([angle as &dyn SlotValue, kept]));
    let schedule = Schedule::<1>::new(&TABLE, clock, values);
    schedule.set_ranks(|_| Some(1));
    assert_eq!(schedule.own_slots(), 1);
    assert_eq!(
        schedule.with(|state| state.facts.has_too_many),
        Some(true)
    );
    schedule.set_ranks(|_| None);
    assert_eq!(schedule.own_slots(), 0);
}

#[test]
fn no_sync_is_queued_around_a_block() {
    let mut rig = Rig::with_time();
    let at = Instant::from_micros;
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
    assert_eq!(from(EVERY + close, 6 * EVERY - guard - 1), 6 * EVERY - guard - 1);
}

#[test]
fn a_task_is_woken_before_its_slot() {
    use core::future::Future;
    use core::task::{Context, Poll, Waker};
    let mut rig = Rig::with_time();
    let [first, _] = starts();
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
