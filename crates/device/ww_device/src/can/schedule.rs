//! Sends a node's values in the slots of its bus's schedule (CBUS-23).
//!
//! The bus API gives each value of each node a slot in a cycle of the shared clock (`schedule!`). A timer interrupt sends
//! the frame there, so that neither the executor nor the ordinary messages move it. A firmware has these statics:
//!
//! ```ignore
//! static CLOCK: SlotClock = SlotClock::new();
//! static ANGLE: Slot<Angle> = Slot::new(JointBoard::SLOT_JOINT_ANGLE);
//! static SCHEDULE: Schedule = Schedule::new(JointBoard::CHORUS_SCHEDULE, &CLOCK, &[&ANGLE]);
//! // hands the interrupt over to its handler, once: `critical_section::Mutex` and `core::cell::Cell`
//! static INTERRUPT: Mutex<Cell<Option<SlotInterrupt<Can, Timer>>>> = Mutex::new(Cell::new(None));
//!
//! // at the start, and after each change of the bit rate
//! SCHEDULE.set_bus(rates, FrameFormat::FdSwitched);
//! let server = server
//!     .with_chorus(node, || CLOCK.shared_time(EmbassyClock.now()))
//!     .with_time(time, &CLOCK)
//!     .with_schedule(&SCHEDULE);
//! let mut interrupt = SCHEDULE.interrupt(can, timer);
//! interrupt.on_interrupt(); // sets the timer for the first time
//! critical_section::with(|cs| INTERRUPT.borrow(cs).set(Some(interrupt)));
//! // unmask TIM3 here
//!
//! #[interrupt]
//! fn TIM3() {
//!     // the handler's own: `cortex-m-rt` gives it as `&mut`, without a lock
//!     static mut OWN: Option<SlotInterrupt<Can, Timer>> = None;
//!     if OWN.is_none() {
//!         *OWN = critical_section::with(|cs| INTERRUPT.borrow(cs).take());
//!     }
//!     if let Some(interrupt) = OWN {
//!         interrupt.on_interrupt();
//!     }
//! }
//!
//! // any task, or an interrupt
//! ANGLE.set(encoder.read(), clock.now());
//! ```
//!
//! - [Slot]: the newest value of a property. [Slot::before] wakes a task shortly before the slot, to measure then.
//! - [SlotClock]: the shared clock, which knows how far it may be off.
//! - [Schedule]: the slots of this node, by the groups it is in.
//! - [SlotInterrupt]: the steps of the timer interrupt, over a [SlotTimer] and the driver's [CanHold].
//!
//! # When a node can't use its slots
//!
//! A node sends in its slots only while its clock is within [CLOCK_LIMIT] of the bus's time and the bus is as the table
//! needs it. Otherwise the server publishes the same values as ordinary messages, once in each period.
//! [Schedule::sending] tells which of the two it is, and why. It changes at the start of a cycle.
//!
//! A node that just started doesn't publish them before it has the bus's time, for [JOIN_MAX] at most: it would send into
//! the blocks of the others. [Schedule::is_joining] tells firmware to wait with messages of its own.
//!
//! No receiver gets an older value of a property after a newer one. An ordinary message with a value that still waits
//! when the slots begin is dropped, as the slot has the newest one. While the server is handing such a message to the
//! driver, the slots wait for a later cycle, and those before it in the driver are dropped to make room for it.
//!
//! # The time sync
//!
//! The node that gives the bus its time queues no sync from shortly before a hold until the block is over. One that still
//! waits in the controller goes out during the hold, which is long enough for it.
//!
//! # The interrupt
//!
//! In each cycle it runs once for the hold, twice for each slot of the node, and once for the release. A node that
//! knows the bus's time but doesn't use its slots runs it at the start and the end of the block. It waits only as
//! [SlotInterrupt::with_start] says, and has no code that panics. Give it the level above the CAN interrupt or the same one.
//!
//! The first run for a slot comes 300 µs before it ([SlotInterrupt::with_lead]): it takes the newest value and gives
//! the frame to the controller. The second one comes at the slot, and before all else it tells the controller to send
//! the frame. A value that is set in between goes out in the next cycle. A change of the shared clock in between moves
//! the slots after this one.
//!
//! The frame is on the bus only some time after the timer's match: the way into the interrupt and to the controller takes
//! more than 20 µs on a small chip. With [SlotInterrupt::with_start] the interrupt comes earlier by a fixed time and waits
//! for the moment to start the frame.
//!
//! With the feature `slot-servo`, that moment sets itself: the driver tells when the frames of slots started on the wire,
//! and the interrupt moves its start offset by that, see [SlotStart]. It needs a driver with timestamps of the frames it
//! sends. `Schedule::start_ahead_on` tells the present value of each bus.
//!
//! # Several buses
//!
//! A node on redundant buses sends each slot on all of them, with one timer. Its [CanHold] is
//! `&redundant::RedundantCan`, made with `with_slots`. The table and the rest of this page are the same.
//!
//! # Counts
//!
//! [Schedule::stats] counts what became of all slots of the node together. A `Schedule<4, EachSlot>` also counts for each
//! slot, see [Schedule::slot_stats].

use core::cell::RefCell;
use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;

use critical_section::Mutex;
use ww_chorus::schedule::{CLOCK_LIMIT, GroupIndex, Micros, ScheduleTable, ScheduledItem, message};
use ww_chorus::time::{Divisor, PERIOD, Reading};
use ww_chorus::ww_chorus_api::{BusBitRates, GroupId};
use ww_client_server::ww_si::exact_units::fixed;
use ww_client_server::ww_si::{Count, units};
use ww_framer::can::CanHeadBits;
use ww_framer::traits::MessageKind;
use ww_link::Kind;
use ww_link::can::{ALL, CanId, CanNodeId, FD_FRAME_LEN, SourceId};
use ww_link::{CanForm, OutOfBand};

use super::hold::{ORDINARY_MAX, SLOT_PRIORITY, TxFrame};
use super::{BlockingCanTx, CanSink, CanTx, UrgentEvents};
use crate::chorus::SlotTx;
use crate::fmt::{info, warn};
use crate::time::Instant;

pub use super::hold::CanHold;
pub use clock::SlotClock;
pub use counts::{EachSlot, NoSlotCounts, OwnSlotStats, SlotCounting};
pub use interrupt::{LEAD_DEFAULT, SlotInterrupt, SlotStart, SlotTimer};
use value::{Message, Wanted};
pub use value::{Slot, SlotValue};

mod clock;
mod counts;
mod interrupt;
#[cfg(not(feature = "slot-servo"))]
mod no_servo;
mod report;
#[cfg(feature = "slot-servo")]
mod servo;
mod value;

/// The slots a [Schedule] has room for by default.
pub const OWN_DEFAULT: usize = 4;

/// What the frames on the bus are like.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum FrameFormat {
    /// Classic CAN.
    Classic,
    /// CAN FD, all of it at the nominal bit rate.
    Fd,
    /// CAN FD whose data phase has its own bit rate.
    FdSwitched,
}

/// How a node publishes the values that have a slot.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Sending {
    /// In its slots.
    Slots,
    /// As ordinary messages, once in each period.
    Ordinary(Cause),
}

/// Why a node doesn't send in its slots.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Cause {
    /// The timer interrupt has not run yet, the shared clock came, went or jumped, or the server is still handing an
    /// ordinary message with a value to the driver: a later cycle decides.
    Waiting,
    /// Nobody called [Schedule::set_bus].
    BusUnknown,
    /// The node has no node id.
    NoNodeId,
    /// The table is made for the other one of classic CAN and CAN FD.
    OtherFormat,
    /// The CAN FD frames stay at the nominal bit rate, and the slots are too short for that.
    NoRateSwitch,
    /// A bit rate is below those the table is made for.
    TooSlow,
    /// The node has more slots than its [Schedule] has room for. Those without room are not published at all.
    TooManySlots,
    /// The shared clock doesn't have the bus's time.
    NoClock,
    /// The shared clock may be further off than [CLOCK_LIMIT].
    ClockOff,
}

impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Cause::Waiting => "it waits for the start of a cycle",
            Cause::BusUnknown => "the bit rates of the bus are not known",
            Cause::NoNodeId => "the node has no node id",
            Cause::OtherFormat => "the frames are not of the format the schedule is made for",
            Cause::NoRateSwitch => "the CAN FD frames do not switch to the data bit rate",
            Cause::TooSlow => "the bus is slower than the schedule allows",
            Cause::TooManySlots => "the node has more slots than its `Schedule` has room for",
            Cause::NoClock => "the clock does not have the time of the bus",
            Cause::ClockOff => "the clock may be too far from the time of the bus",
        })
    }
}

/// What became of a node's slots so far. The counts wrap.
///
/// A frame that was sent into its slot can still be dropped by the controller:
/// [SlotCounts](super::hold::SlotCounts) of the driver tells those.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct SlotStats {
    /// Given to the driver.
    pub sent: Count<units::Frame, u32>,
    /// Those among them that a bus was told to send later than [LATE_START](ww_chorus::schedule::LATE_START) after the
    /// start of the slot, each bus by its own time. [Schedule::late_on] tells the buses apart. So is one that wasn't prepared in time, see [SlotInterrupt::with_lead].
    pub late: Count<units::Frame, u32>,
    /// Left empty: when the frame was prepared there was no new value, or it was older than one period.
    pub empty: Count<units::Frame, u32>,
    /// Not sent, because the interrupt came after the end of the block, or the node lost its id or clock or changed its
    /// groups in it. When the interrupt missed whole cycles, each slot counts once for all of them.
    pub skipped: Count<units::Frame, u32>,
}

impl SlotStats {
    const NEW: Self = SlotStats {
        sent: Count::new(0),
        late: Count::new(0),
        empty: Count::new(0),
        skipped: Count::new(0),
    };
}

fn add(count: &mut Count<units::Frame, u32>, frames: usize) {
    *count = Count::new(count.get().wrapping_add(frames as u32));
}

/// A slot of this node.
#[derive(Copy, Clone)]
struct Own<S> {
    start: Micros<u32>,
    /// The number of the value that went out last
    sent: u32,
    item: &'static ScheduledItem<'static>,
    /// In [Schedule::values]
    value: u8,
    counts: S,
}

/// What the firmware and the server tell about the node and its bus.
#[derive(Copy, Clone)]
struct Facts {
    bus: Option<(BusBitRates, FrameFormat)>,
    source: Option<CanNodeId>,
    /// The form of the frames the server sends
    is_fd: bool,
    has_too_many: bool,
}

impl Facts {
    /// Why the node can't use the slots of `table`, whatever its clock shows.
    fn cause(&self, table: &ScheduleTable<'_>) -> Option<Cause> {
        let Some((rates, format)) = self.bus else {
            return Some(Cause::BusUnknown);
        };
        if self.source.is_none() {
            return Some(Cause::NoNodeId);
        }
        let is_fd = table.at_least.data.is_some();
        if self.is_fd != is_fd || (format != FrameFormat::Classic) != is_fd {
            return Some(Cause::OtherFormat);
        }
        if format == FrameFormat::Fd {
            return Some(Cause::NoRateSwitch);
        }
        if !ww_chorus::schedule::runs_at(table, rates) {
            return Some(Cause::TooSlow);
        }
        self.has_too_many.then_some(Cause::TooManySlots)
    }
}

/// How long a node that starts keeps its values back while it doesn't have the time of the bus, see
/// [Schedule::is_joining]. It learns the time from five syncs, within 1.25 s at the default [PERIOD], and this leaves room
/// for three lost ones. On a bus without a time leader the values then go out as ordinary messages.
pub const JOIN_MAX: Micros<u32> = fixed!(2 s);
const _: () = assert!(
    JOIN_MAX.get() >= 8 * PERIOD.get() as u32 * 1_000,
    "a node that joins learns the time first"
);

/// How long a node whose clock took it out of its slots counts as [joining](Schedule::is_joining) again. A new time
/// leader waits for 3.2 s until the others have its time.
pub const REJOIN_MAX: Micros<u32> = fixed!(5 s);

/// Why a node waits for its slots.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Wait {
    /// It started
    Start,
    /// Its clock took it out of them. Its values go out as ordinary messages.
    Clock,
}

#[derive(Copy, Clone)]
enum Joining {
    /// The time doesn't run yet
    From(Wait),
    Until(Instant, Wait),
    /// It sends in its slots, or waited for the longest time
    Over,
}

struct State<const OWN: usize, K: SlotCounting> {
    /// The first `len`, by their start
    own: [Option<Own<K::Slot>>; OWN],
    facts: Facts,
    sending: Sending,
    /// The shared time when the current cycle started, in µs
    cycle_start: u64,
    /// `own` changed in this cycle: it counts from the next one on, so that no value goes out twice in a cycle
    is_own_new: bool,
    ordinary: OrdinaryState,
    joining: Joining,
    stats: SlotStats,
    counting: K,
}

impl<const OWN: usize, K: SlotCounting> State<OWN, K> {
    /// What the node waits for, see [Schedule::is_joining].
    fn waits(&mut self, now: Instant, table: &ScheduleTable<'_>) -> Option<Wait> {
        // no time brings such a node into its slots
        if self.facts.cause(table).is_some() {
            return None;
        }
        let (until, wait) = match self.joining {
            Joining::Over => return None,
            Joining::Until(until, wait) => (until, wait),
            Joining::From(wait) => {
                let max = match wait {
                    Wait::Start => JOIN_MAX,
                    Wait::Clock => REJOIN_MAX,
                };
                let until = now + Duration::from_micros(max.get().into());
                self.joining = Joining::Until(until, wait);
                (until, wait)
            }
        };
        if now >= until {
            self.joining = Joining::Over;
            return None;
        }
        Some(wait)
    }
}

/// What became of the values in ordinary messages.
#[derive(Copy, Clone)]
struct OrdinaryState {
    /// The server has one that it didn't hand to the driver yet
    is_in_hand: bool,
    /// The driver got some since the last time that it dropped those that wait
    may_wait: bool,
    /// Only one in hand keeps the node from its slots: no further ones
    is_over: bool,
    /// None before this time: the slots of a cycle that was broken off have sent them
    from: Instant,
}

/// The slots of a node, a `static` of the firmware: the server, the timer interrupt and the firmware's tasks share it.
///
/// `OWN` is how many slots a node can have, and each takes 16 bytes. A node has one for each scheduled property of each
/// of its groups. `K` is [EachSlot] to count what became of each.
pub struct Schedule<const OWN: usize = OWN_DEFAULT, K: SlotCounting = NoSlotCounts> {
    table: &'static ScheduleTable<'static>,
    /// The period, computed once as the next one: a division takes long on a small CPU
    period: Divisor,
    sync_guard: Micros<u32>,
    clock: &'static SlotClock,
    values: &'static [&'static dyn SlotValue],
    state: Mutex<RefCell<State<OWN, K>>>,
    /// The frame filled last may go out: the node has the id and the slots it had then. Beside the state, so that the
    /// start of a slot takes no critical section.
    may_start: AtomicBool,
    #[cfg(feature = "slot-servo")]
    starts: servo::Shown,
}

/// What [Schedule::ordinary] found.
pub(crate) enum Ordinary {
    /// A message of this length is to be sent, with a value of this age.
    Message(usize, Duration),
    /// Nothing new for this slot.
    Nothing,
    /// There is no such slot, or the node sends in its slots.
    Over,
}

/// What goes out in a slot.
#[derive(Copy, Clone, Debug)]
enum Filled {
    Frame {
        id: u32,
        len: usize,
        /// The number of its value
        number: u32,
    },
    /// Nothing: there is no value to send
    Empty,
    /// Nothing: the node has no id, or other slots from the next cycle on
    Lost,
}

impl<const OWN: usize> Schedule<OWN> {
    /// The schedule `table` of the bus, `Server::CHORUS_SCHEDULE`, by `clock`. `values` are the [Slot]s of the firmware. A
    /// slot of the table without one of them stays empty.
    pub const fn new(
        table: &'static ScheduleTable<'static>,
        clock: &'static SlotClock,
        values: &'static [&'static dyn SlotValue],
    ) -> Self {
        Self::with_counts(table, clock, values)
    }
}

impl<const OWN: usize, const BUSES: usize> Schedule<OWN, EachSlot<BUSES>> {
    /// [Schedule::new] with counts of each slot, for [slot_stats](Self::slot_stats):
    ///
    /// ```ignore
    /// static SCHEDULE: Schedule<4, EachSlot> = Schedule::new_counting(TABLE, &CLOCK, &[&ANGLE]);
    /// ```
    pub const fn new_counting(
        table: &'static ScheduleTable<'static>,
        clock: &'static SlotClock,
        values: &'static [&'static dyn SlotValue],
    ) -> Self {
        Self::with_counts(table, clock, values)
    }
}

impl<const OWN: usize, K: SlotCounting> Schedule<OWN, K> {
    const fn with_counts(
        table: &'static ScheduleTable<'static>,
        clock: &'static SlotClock,
        values: &'static [&'static dyn SlotValue],
    ) -> Self {
        const { assert!(OWN > 0, "room for one slot at least") };
        const { assert!(OWN <= interrupt::OWN_MAX, "64 slots at most") };
        assert!(values.len() <= u8::MAX as usize, "255 values at most");
        Schedule {
            table,
            period: Divisor::new(table.every.get()),
            sync_guard: table.sync_guard(),
            clock,
            values,
            state: Mutex::new(RefCell::new(State {
                own: [None; OWN],
                facts: Facts {
                    bus: None,
                    source: None,
                    is_fd: false,
                    has_too_many: false,
                },
                sending: Sending::Ordinary(Cause::Waiting),
                cycle_start: 0,
                is_own_new: false,
                ordinary: OrdinaryState {
                    is_in_hand: false,
                    may_wait: false,
                    is_over: false,
                    from: Instant::from_micros(0),
                },
                joining: Joining::From(Wait::Start),
                stats: SlotStats::NEW,
                counting: K::NEW,
            })),
            may_start: AtomicBool::new(false),
            #[cfg(feature = "slot-servo")]
            starts: servo::Shown::new(),
        }
    }

    /// The bit rates of the bus and the format of its frames, at the start and after each change. A bus with a data bit
    /// rate in its schedule needs [FrameFormat::FdSwitched] of every node: a frame without the switch is longer than its
    /// slot. It counts from the next cycle on.
    pub fn set_bus(&self, rates: BusBitRates, format: FrameFormat) {
        self.with(|state| state.facts.bus = Some((rates, format)));
    }

    /// Whether the node sends in its slots at the moment, or why it doesn't.
    pub fn sending(&self) -> Sending {
        self.with(|state| state.sending)
            .unwrap_or(Sending::Ordinary(Cause::Waiting))
    }

    /// Whether the node waits for the time of the bus: after its start for [JOIN_MAX] at most, and when its clock took it
    /// out of its slots, as that of a new time leader does, for [REJOIN_MAX] at most. It doesn't keep to the blocks of the
    /// schedule then, so what it sends delays the slots of the others and fills their controllers while they send. `now` is
    /// the server's clock.
    ///
    /// After a start the server keeps the values of the schedule back meanwhile. Firmware that sends much by itself does the same, with
    /// all that can wait. A stop never waits.
    pub fn is_joining(&self, now: Instant) -> bool {
        self.with(|state| state.waits(now, self.table).is_some())
            .unwrap_or_default()
    }

    #[cfg(test)]
    fn end_joining(&self) {
        self.with(|state| state.joining = Joining::Over);
    }

    /// What became of the slots so far.
    pub fn stats(&self) -> SlotStats {
        self.with(|state| state.stats).unwrap_or_default()
    }

    /// How many slots the node has.
    pub fn own_slots(&self) -> usize {
        self.with(|state| state.own.iter().flatten().count())
            .unwrap_or_default()
    }

    /// The table of the bus.
    pub const fn table(&self) -> &'static ScheduleTable<'static> {
        self.table
    }

    /// The timer interrupt of this schedule, with the driver's hold and the timer.
    ///
    /// The driver has to hold frames back, which its [CanHold] says:
    ///
    /// ```
    /// use ww_device::can::schedule::{CanHold, Schedule, SlotInterrupt, SlotTimer};
    ///
    /// fn start<C: CanHold, T: SlotTimer>(of: &'static Schedule, can: C, timer: T) -> SlotInterrupt<C, T> {
    ///     of.interrupt(can, timer)
    /// }
    /// ```
    ///
    /// ```compile_fail,E0277
    /// use ww_device::can::schedule::{CanHold, Schedule, SlotInterrupt, SlotTimer};
    ///
    /// fn start<C, T: SlotTimer>(of: &'static Schedule, can: C, timer: T) -> SlotInterrupt<C, T> {
    ///     of.interrupt(can, timer)
    /// }
    /// ```
    pub const fn interrupt<C: CanHold, T: SlotTimer>(
        &'static self,
        can: C,
        timer: T,
    ) -> SlotInterrupt<C, T, OWN, K> {
        SlotInterrupt::new(self, can, timer)
    }

    /// `None` only from inside `f`, which nothing does: so that an interrupt has no way to panic.
    fn with<R>(&self, f: impl FnOnce(&mut State<OWN, K>) -> R) -> Option<R> {
        critical_section::with(|cs| {
            let mut state = self.state.borrow(cs).try_borrow_mut().ok()?;
            Some(f(&mut state))
        })
    }

    /// What the server knows of the node.
    pub(crate) fn set_node(&self, source: Option<CanNodeId>, is_fd: bool) {
        self.with(|state| {
            self.set_source(&mut state.facts, source);
            state.facts.is_fd = is_fd;
        });
    }

    /// The node has another id than `source`, or none: no slot goes out with it from now on.
    pub(crate) fn keep_node(&self, is_own: impl Fn(CanNodeId) -> bool) {
        self.with(|state| {
            let source = state.facts.source.filter(|source| is_own(*source));
            self.set_source(&mut state.facts, source);
        });
    }

    fn set_source(&self, facts: &mut Facts, source: Option<CanNodeId>) {
        if facts.source != source {
            facts.source = source;
            self.may_start.store(false, Ordering::Relaxed);
        }
    }

    /// Whether the frame filled last may still go out.
    fn may_start(&self) -> bool {
        self.may_start.load(Ordering::Relaxed)
    }

    /// The server handed the last message of [Self::ordinary] to the driver, or gave it up.
    pub(crate) fn ordinary_done(&self) {
        self.with(|state| {
            let ordinary = &mut state.ordinary;
            ordinary.may_wait |= core::mem::take(&mut ordinary.is_in_hand);
        });
    }

    /// The groups with a slot in the table, each once or more often.
    pub(crate) fn groups(&self) -> impl Iterator<Item = GroupId> {
        self.table.items.iter().flat_map(|item| {
            let first = item.first_group.get();
            (first..first.saturating_add(item.groups)).map(GroupId)
        })
    }

    /// Finds the slots of the node, `rank_of` tells its rank in a group it is in.
    pub(crate) fn set_ranks(&self, rank_of: impl Fn(GroupId) -> Option<u8>) {
        let mut own = [None; OWN];
        let mut places = own.iter_mut();
        let mut has_too_many = false;
        for (index, slot) in self.table.slots.iter().enumerate() {
            if rank_of(group_id(slot.group)) != Some(slot.rank.get()) {
                continue;
            }
            let Some(item) = self.table.item(slot) else {
                continue;
            };
            let mut values = self.values.iter();
            let Some(value) = values.position(|value| value.is(item)) else {
                continue;
            };
            let Some(place) = places.next() else {
                has_too_many = true;
                break;
            };
            *place = Some(Own {
                start: slot.start,
                sent: 0,
                item,
                value: value as u8,
                counts: K::slot(index),
            });
        }
        self.with(|state| {
            // the values that went out don't go out again
            for new in own.iter_mut().flatten() {
                let before = state.own.iter().flatten();
                let same = before.filter(|before| before.value == new.value);
                new.sent = same.map(|before| before.sent).max().unwrap_or_default();
                for before in state.own.iter().flatten() {
                    K::keep(&mut new.counts, &before.counts);
                }
            }
            state.is_own_new = true;
            self.may_start.store(false, Ordering::Relaxed);
            state.own = own;
            state.facts.has_too_many = has_too_many;
        });
    }

    /// The length of a cycle.
    pub(crate) const fn every(&self) -> Micros<u32> {
        self.table.every
    }

    /// The message that publishes the value of own slot `n` outside the slots, written into `out`. Call
    /// [Self::ordinary_done] once it was sent.
    pub(crate) fn ordinary(&self, n: usize, now: Instant, out: &mut [u8]) -> Ordinary {
        let message = self.with(|state| {
            let is_over = state.sending == Sending::Slots || state.ordinary.is_over;
            if is_over || state.facts.source.is_none() || now < state.ordinary.from {
                return None;
            }
            if state.waits(now, self.table) == Some(Wait::Start) {
                return None;
            }
            let own = state.own.get_mut(n)?.as_mut()?;
            let message = self.read(own, now, Micros::new(0), out);
            if let Some(message) = &message {
                own.sent = message.number;
                state.ordinary.is_in_hand = true;
            }
            Some(message)
        });
        match message.flatten() {
            None => Ordinary::Over,
            Some(None) => Ordinary::Nothing,
            Some(Some(message)) => {
                let age = Instant::from_micros(message.age.get());
                let age = age.saturating_duration_since(Instant::from_micros(0));
                Ordinary::Message(message.len, age)
            }
        }
    }

    /// The message for `own` at `now`, `late` after the time for it. `None` without a new value.
    fn read(
        &self,
        own: &Own<K::Slot>,
        now: Instant,
        late: Micros<u32>,
        out: &mut [u8],
    ) -> Option<Message> {
        let age_max = u64::from(self.table.every.get()) + u64::from(late.get());
        let wanted = match own.item.keep {
            true => Wanted::Any,
            false => Wanted::New {
                sent: own.sent,
                now,
                age_max: Micros::new(age_max),
            },
        };
        let value = self.values.get(usize::from(own.value))?;
        value.read(wanted, out)
    }

    /// Whether only a message that the server has in hand keeps the node from its slots.
    fn waits_for_server(&self) -> bool {
        let waits = self.with(|state| state.ordinary.is_over && state.ordinary.is_in_hand);
        waits.unwrap_or_default()
    }

    /// Whether the driver may still have ordinary messages with values. Then they are to be dropped.
    fn take_waiting(&self) -> bool {
        let waits = self.with(|state| core::mem::replace(&mut state.ordinary.may_wait, false));
        waits.unwrap_or_default()
    }

    /// Whether `frame` is an ordinary message with a value of one of the [Slot]s. The server gives each a frame of its own.
    fn is_ordinary(&self, frame: TxFrame<'_>) -> bool {
        let is_value = CanId::from_raw(frame.id).is_some_and(|id| {
            id.priority == ORDINARY_MAX
                && id.destination == ALL
                && id.head.kind == MessageKind::Full
                && id.head.channel == Kind::Data1 as u8
        });
        let rates = self.table.at_least;
        let mut items = self.table.items.iter();
        is_value
            && items.any(|item| {
                let message_len = usize::from(item.message_len.get());
                let (_, head_len) = message::frame_head(message_len, rates);
                let is_long = message::frame_len(message_len, rates) == Some(frame.data.len());
                let message = frame.data.get(head_len..).unwrap_or_default();
                let mut values = self.values.iter().filter(|value| value.is(item));
                is_long && values.any(|value| value.is_message(message))
            })
    }

    /// The earliest time from `at` on, on the server's clock, at which a time sync may be queued: not shortly before a
    /// cycle and not in its block. `now` is that clock now.
    pub(crate) fn sync_from(&self, now: Instant, at: Instant) -> Instant {
        let at = at.max(now);
        let start =
            self.with(|state| (state.sending == Sending::Slots).then_some(state.cycle_start));
        let (Some(start), Some(reading)) = (start.flatten(), self.clock.read(now)) else {
            return at;
        };
        let ahead = at.as_micros() - now.as_micros();
        let (every, close) = (self.table.every.get(), self.table.close.get());
        // a multiple of the period
        let since = (reading.shared.raw() + ahead).saturating_sub(start);
        let offset = self.period.remainder(since);
        let wait = if offset < close {
            close - offset
        } else if offset >= every - self.sync_guard.get() {
            every - offset + close
        } else {
            0
        };
        Instant::from_micros(at.as_micros().saturating_add(wait.into()))
    }

    /// Decides how the node sends in the cycle that starts at `start` on the clock of `reading`.
    fn begin(&self, start: u64, reading: Option<&Reading>) -> Sending {
        let changed = self.with(|state| {
            let sending = match (state.facts.cause(self.table), reading) {
                (Some(cause), _) => Sending::Ordinary(cause),
                (None, None) => Sending::Ordinary(Cause::NoClock),
                (None, Some(reading)) if reading.bound > CLOCK_LIMIT => {
                    Sending::Ordinary(Cause::ClockOff)
                }
                (None, Some(_)) if state.ordinary.is_in_hand => Sending::Ordinary(Cause::Waiting),
                (None, Some(_)) => Sending::Slots,
            };
            state.ordinary.is_over = sending == Sending::Ordinary(Cause::Waiting);
            state.is_own_new = false;
            let before = core::mem::replace(&mut state.sending, sending);
            match sending {
                Sending::Slots => state.joining = Joining::Over,
                Sending::Ordinary(_) if before == Sending::Slots => {
                    state.joining = Joining::From(Wait::Clock);
                }
                Sending::Ordinary(_) => {}
            }
            state.cycle_start = start;
            (sending, before != sending)
        });
        let (sending, is_new) = changed.unwrap_or((Sending::Ordinary(Cause::Waiting), false));
        if is_new {
            match sending {
                Sending::Slots => info!("the node sends in its slots"),
                Sending::Ordinary(cause) => warn!("the node can't use its slots: {:?}", cause),
            }
        }
        sending
    }

    /// The shared clock jumped, or went: the current cycle is over, which would have lasted until `end`.
    fn leave(&self, end: Instant) {
        self.with(|state| {
            if state.sending == Sending::Slots {
                state.ordinary.from = end;
                state.joining = Joining::From(Wait::Clock);
            }
            state.ordinary.is_over = false;
            state.sending = Sending::Ordinary(Cause::Waiting);
        });
    }

    /// The start of own slot `n` and its frame at `now`, in `data`, which is all zeros. `late` is by how much it is
    /// filled later than planned. Nothing is counted yet.
    fn fill(
        &self,
        n: usize,
        now: Instant,
        late: Micros<u32>,
        data: &mut [u8; FD_FRAME_LEN],
    ) -> Option<(Micros<u32>, Filled)> {
        self.with(|state| {
            let own = state.own.get(n)?.as_ref()?;
            let Some(source) = state.facts.source.filter(|_| !state.is_own_new) else {
                return Some((own.start, Filled::Lost));
            };
            let rates = self.table.at_least;
            let message_len = usize::from(own.item.message_len.get());
            let (head, head_len) = message::frame_head(message_len, rates);
            let (in_front, body) = data.split_at_mut_checked(head_len)?;
            let Some(message) = self.read(own, now, late, body) else {
                return Some((own.start, Filled::Empty));
            };
            for (byte, head) in in_front.iter_mut().zip(head) {
                *byte = head;
            }
            let id = CanId {
                priority: SLOT_PRIORITY,
                head: CanHeadBits {
                    kind: MessageKind::Full,
                    channel: Kind::Data1 as u8,
                },
                packed: rates.data.is_some(),
                destination: ALL,
                source: source.get(),
                count: 0,
            };
            let frame = Filled::Frame {
                id: id.to_raw(),
                len: message::frame_len(message_len, rates)?,
                number: message.number,
            };
            self.may_start.store(true, Ordering::Relaxed);
            Some((own.start, frame))
        })?
    }

    /// The driver of each bus has the frame for own slot `n`, with the value `number`. `late` has a bit for each bus
    /// that got it later than `LATE_START`.
    fn count_sent(&self, n: usize, number: u32, late: u32) {
        self.count(n, |stats| {
            add(&mut stats.sent, 1);
            add(&mut stats.late, usize::from(late != 0));
        });
        self.with(|state| {
            if let Some(Some(own)) = state.own.get_mut(n) {
                own.sent = number;
            }
            state.counting.late(late);
        });
    }

    /// There was no value for own slot `n`.
    fn count_empty(&self, n: usize) {
        self.count(n, |stats| add(&mut stats.empty, 1));
    }

    /// Counts for own slot `n`, and for all.
    fn count(&self, n: usize, change: impl Fn(&mut SlotStats)) {
        self.with(|state| {
            change(&mut state.stats);
            if let Some(Some(own)) = state.own.get_mut(n) {
                K::note(&mut own.counts, &change);
            }
        });
    }

    /// Wakes the task that waits for own slot `n`.
    fn ring(&self, n: usize) {
        let value = self.with(|state| Some(state.own.get(n)?.as_ref()?.value));
        let value = value
            .flatten()
            .and_then(|n| self.values.get(usize::from(n)));
        if let Some(value) = value {
            value.ring();
        }
    }

    /// Slots `lost` counts were not sent.
    fn skip(&self, lost: impl Fn(&Own<K::Slot>, usize) -> bool) {
        self.with(|state| {
            for (n, own) in state.own.iter_mut().flatten().enumerate() {
                if lost(own, n) {
                    add(&mut state.stats.skipped, 1);
                    K::note(&mut own.counts, |stats| add(&mut stats.skipped, 1));
                }
            }
        });
    }
}

fn group_id(group: GroupIndex) -> GroupId {
    GroupId(group.get())
}

/// The node id frames go out from, `None` without one.
const fn node_of(source: SourceId) -> Option<CanNodeId> {
    match source {
        SourceId::Node(node) => Some(node),
        _ => None,
    }
}

impl<D: BlockingCanTx, F: CanForm, U: UrgentEvents> SlotTx<SourceId> for CanSink<D, F, U> {
    const IS_SCHEDULED: bool = D::IS_SCHEDULED;
    const IS_FD: bool = F::PACKED;

    fn slot_source(&mut self) -> Option<CanNodeId> {
        node_of(self.source())
    }

    fn set_age(&mut self, age: Duration) {
        self.driver_mut().set_age(age);
    }
}

impl<
    D: CanTx,
    F: CanForm,
    U: UrgentEvents,
    T: ww_tap::Tap,
    W: ww_framer::traits::FrameWriter<UserKind = u8, OutOfBand = OutOfBand<F>>,
> SlotTx<SourceId> for crate::FramedTx<'_, CanSink<D, F, U>, T, W>
{
    const IS_SCHEDULED: bool = D::IS_SCHEDULED;
    const IS_FD: bool = F::PACKED;

    fn slot_source(&mut self) -> Option<CanNodeId> {
        node_of(self.sink_mut().source())
    }

    fn set_age(&mut self, age: Duration) {
        self.sink_mut().driver_mut().set_age(age);
    }
}

#[cfg(test)]
mod tests;
