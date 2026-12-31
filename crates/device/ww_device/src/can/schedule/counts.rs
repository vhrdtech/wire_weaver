//! What became of each slot of a node, for a firmware that shows it.
//!
//! The counts are a type parameter of the [Schedule], so a firmware that doesn't read them stores and runs nothing for
//! them: [NoSlotCounts] is the default, [EachSlot] keeps them.
//!
//! The controllers only tell how many of a node's slots they sent and dropped ([SlotCounts]). Which slot that was follows
//! from the order: the frames of slots leave a controller in the order they came, and those that are dropped are the
//! last ones. The timer interrupt therefore reads the counts after each frame that it sends.

use ww_client_server::ww_si::{Count, units};

use super::{Schedule, SlotStats, add};
use crate::can::hold::{CanHold, SlotCounts};
use sealed::{Changes, Counting};

/// Whether a [Schedule] counts for each slot: [NoSlotCounts] or [EachSlot].
pub trait SlotCounting: Counting {}

/// A [Schedule] with [stats](Schedule::stats) of all its slots together, and none of each.
#[derive(Debug)]
pub struct NoSlotCounts;

/// A [Schedule] with counts of each slot, on up to `BUSES` buses: `Schedule<4, EachSlot>`.
///
/// It takes about 32 bytes of RAM for each slot and 16 for each bus, and some more time in the timer interrupt.
/// [Schedule::slot_stats] reads them. It doesn't compile with a [CanHold] of more buses.
#[derive(Debug)]
pub struct EachSlot<const BUSES: usize = 1> {
    /// What the controllers said last
    seen: [SlotCounts; BUSES],
    /// The frames that each bus was told to send too late
    late: [Count<units::Frame, u32>; BUSES],
    /// The node sent a stop after its last slot in this block
    is_stop_before: bool,
}

/// What became of one slot of this node so far, from [Schedule::slot_stats]. The counts wrap.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct OwnSlotStats {
    /// The place of the slot in `ScheduleTable::slots`.
    pub index: usize,
    /// The slot there.
    #[cfg_attr(feature = "defmt", defmt(Debug2Format))]
    pub slot: &'static ww_chorus::schedule::Slot,
    /// Of this slot alone.
    pub stats: SlotStats,
    /// Those of [SlotStats::sent] that no controller sent: the block was over, or the bus was gone. With several buses a
    /// frame that one of them sent isn't among them.
    pub not_sent: Count<units::Frame, u32>,
    /// Those of [SlotStats::sent] that a stop may have delayed: the node sent one in the same block, between its slots
    /// before and after this one. It doesn't know of the stops of other nodes.
    pub delayed: Count<units::Frame, u32>,
}

pub(super) mod sealed {
    use super::{SlotCounts, SlotStats};

    /// What a controller did since the last look at it.
    pub struct Changes {
        pub(super) sent: u32,
        pub(super) dropped: u32,
        pub(super) has_stop: bool,
    }

    /// The part of a schedule that counts for each slot.
    pub trait Counting: Send + 'static {
        /// What it keeps for a slot.
        type Slot: Copy + Send + 'static;
        /// False when nothing is counted.
        const USED: bool;
        /// The most buses it can tell apart.
        const BUSES: usize;
        const NEW: Self;

        /// For the slot at `index` of the table.
        fn slot(index: usize) -> Self::Slot;

        /// Takes over what is known of `before`, when it is the same slot.
        fn keep(slot: &mut Self::Slot, before: &Self::Slot);

        /// Counts for a slot what is counted for all.
        fn note(slot: &mut Self::Slot, change: impl FnOnce(&mut SlotStats));

        /// A frame was sent, too late on each bus whose bit is set in `buses`.
        fn late(&mut self, buses: u32);

        /// The frame of the slot is with the driver now.
        fn given(&mut self, slot: &mut Self::Slot);

        /// The controller of `bus` has these counts now.
        fn changes(&mut self, bus: usize, counts: SlotCounts) -> Changes;

        /// Whether the controller of `bus`, which has these counts now, sent a stop since the last look. The rest of
        /// the counts is left for [changes](Self::changes).
        fn take_stop(&mut self, bus: usize, counts: SlotCounts) -> bool;

        /// The next slot is one with a stop shortly before it.
        fn stop_before(&mut self);

        /// A stop was sent after this slot, when it was the last one. False when its frame wasn't sent yet.
        fn stopped(slot: &mut Self::Slot) -> bool;

        /// To be called for each slot, the first one first: takes a frame that was sent.
        fn take_sent(slot: &mut Self::Slot, bus: usize, changes: &mut Changes);

        /// After that for each slot, the last one first: takes a frame that was dropped, and a stop.
        fn take_dropped(slot: &mut Self::Slot, bus: usize, changes: &mut Changes);

        /// The cycle is over.
        fn end(&mut self);

        /// The cycle is over for this slot.
        fn end_slot(slot: &mut Self::Slot);
    }
}

impl SlotCounting for NoSlotCounts {}

impl Counting for NoSlotCounts {
    type Slot = ();
    const USED: bool = false;
    const BUSES: usize = usize::MAX;
    const NEW: Self = NoSlotCounts;

    fn slot(_index: usize) {}

    fn keep((): &mut (), (): &()) {}

    fn note((): &mut (), _change: impl FnOnce(&mut SlotStats)) {}

    fn late(&mut self, _buses: u32) {}

    fn given(&mut self, (): &mut ()) {}

    fn changes(&mut self, _bus: usize, _counts: SlotCounts) -> Changes {
        Changes {
            sent: 0,
            dropped: 0,
            has_stop: false,
        }
    }

    fn take_stop(&mut self, _bus: usize, _counts: SlotCounts) -> bool {
        false
    }

    fn stop_before(&mut self) {}

    fn stopped((): &mut ()) -> bool {
        false
    }

    fn take_sent((): &mut (), _bus: usize, _changes: &mut Changes) {}

    fn take_dropped((): &mut (), _bus: usize, _changes: &mut Changes) {}

    fn end(&mut self) {}

    fn end_slot((): &mut ()) {}
}

/// The frame of a slot in the current cycle.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Given {
    /// A bit for each bus whose controller still has it
    open: u8,
    is_given: bool,
    is_sent: bool,
    /// The node sent a stop shortly before or after it
    has_stop: bool,
}

impl Given {
    const NONE: Self = Given {
        open: 0,
        is_given: false,
        is_sent: false,
        has_stop: false,
    };
}

/// What [EachSlot] keeps for a slot.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SlotState {
    index: u16,
    stats: SlotStats,
    not_sent: Count<units::Frame, u32>,
    delayed: Count<units::Frame, u32>,
    now: Given,
}

impl<const BUSES: usize> SlotCounting for EachSlot<BUSES> {}

impl<const BUSES: usize> Counting for EachSlot<BUSES> {
    type Slot = SlotState;
    const USED: bool = true;
    const BUSES: usize = BUSES;
    const NEW: Self = {
        assert!(BUSES > 0, "one bus at least");
        assert!(BUSES <= 8, "8 buses at most");
        EachSlot {
            seen: [SlotCounts::NEW; BUSES],
            late: [Count::new(0); BUSES],
            is_stop_before: false,
        }
    };

    fn slot(index: usize) -> SlotState {
        SlotState {
            // a table has at most 255 items of 255 groups, far fewer in the period of a cycle
            index: index as u16,
            stats: SlotStats::NEW,
            not_sent: Count::new(0),
            delayed: Count::new(0),
            now: Given::NONE,
        }
    }

    fn keep(slot: &mut SlotState, before: &SlotState) {
        if slot.index == before.index {
            *slot = *before;
        }
    }

    fn note(slot: &mut SlotState, change: impl FnOnce(&mut SlotStats)) {
        change(&mut slot.stats);
    }

    fn late(&mut self, buses: u32) {
        for (bus, late) in self.late.iter_mut().enumerate() {
            add(late, usize::from(buses & 1 << bus != 0));
        }
    }

    fn given(&mut self, slot: &mut SlotState) {
        slot.now = Given {
            open: (1u16 << BUSES).wrapping_sub(1) as u8,
            is_given: true,
            is_sent: false,
            has_stop: core::mem::take(&mut self.is_stop_before),
        };
    }

    fn changes(&mut self, bus: usize, counts: SlotCounts) -> Changes {
        let Some(seen) = self.seen.get_mut(bus) else {
            return NoSlotCounts.changes(bus, counts);
        };
        let seen = core::mem::replace(seen, counts);
        let since = |now: Count<units::Frame, u32>, before: Count<units::Frame, u32>| {
            now.get().wrapping_sub(before.get())
        };
        let has_stop = since(counts.stops, seen.stops) > 0;
        self.is_stop_before |= has_stop;
        Changes {
            sent: since(counts.sent, seen.sent),
            dropped: since(counts.dropped, seen.dropped),
            has_stop,
        }
    }

    fn take_stop(&mut self, bus: usize, counts: SlotCounts) -> bool {
        let Some(seen) = self.seen.get_mut(bus) else {
            return false;
        };
        let has_stop = counts.stops != seen.stops;
        seen.stops = counts.stops;
        self.is_stop_before |= has_stop;
        has_stop
    }

    fn stop_before(&mut self) {
        self.is_stop_before = true;
    }

    fn stopped(slot: &mut SlotState) -> bool {
        slot.now.has_stop |= slot.now.is_given;
        slot.now.is_given
    }

    fn take_sent(slot: &mut SlotState, bus: usize, changes: &mut Changes) {
        if changes.sent > 0 && slot.now.open & 1 << bus != 0 {
            changes.sent -= 1;
            slot.now.open &= !(1 << bus);
            slot.now.is_sent = true;
        }
    }

    fn take_dropped(slot: &mut SlotState, bus: usize, changes: &mut Changes) {
        if changes.dropped > 0 && slot.now.open & 1 << bus != 0 {
            changes.dropped -= 1;
            slot.now.open &= !(1 << bus);
        }
        if slot.now.is_given && core::mem::take(&mut changes.has_stop) {
            slot.now.has_stop = true;
        }
    }

    fn end(&mut self) {
        self.is_stop_before = false;
    }

    fn end_slot(slot: &mut SlotState) {
        let now = core::mem::replace(&mut slot.now, Given::NONE);
        if !now.is_given {
            return;
        }
        add(&mut slot.not_sent, usize::from(!now.is_sent));
        add(&mut slot.delayed, usize::from(now.has_stop));
    }
}

impl<const OWN: usize, const BUSES: usize> Schedule<OWN, EachSlot<BUSES>> {
    /// What became of own slot `n` so far, the first one being the earliest in a cycle. `None` from
    /// [own_slots](Self::own_slots) on. [OwnSlotStats::not_sent] and [OwnSlotStats::delayed] of a cycle are there when the
    /// next one starts.
    ///
    /// A slot that the node keeps through a change of its groups keeps its counts.
    pub fn slot_stats(&self, n: usize) -> Option<OwnSlotStats> {
        let of = self.with(|state| Some(state.own.get(n)?.as_ref()?.counts))??;
        let index = usize::from(of.index);
        Some(OwnSlotStats {
            index,
            slot: self.table.slots.get(index)?,
            stats: of.stats,
            not_sent: of.not_sent,
            delayed: of.delayed,
        })
    }
}

impl<const OWN: usize, const BUSES: usize> Schedule<OWN, EachSlot<BUSES>> {
    /// How many frames of all own slots `bus` was told to send later than
    /// [LATE_START](ww_chorus::schedule::LATE_START) after the start of the slot. `None` from `BUSES` on.
    pub fn late_on(&self, bus: usize) -> Option<Count<units::Frame, u32>> {
        self.with(|state| state.counting.late.get(bus).copied())?
    }
}

/// The steps of the timer interrupt that count. Each does nothing without [EachSlot].
impl<const OWN: usize, K: SlotCounting> Schedule<OWN, K> {
    /// Finds out what the controllers did with the slots since the last call.
    pub(super) fn count_slots(&self, can: &mut impl CanHold) {
        if !K::USED {
            return;
        }
        for bus in 0..buses(can) {
            let counts = can.slots(bus);
            self.with(|state| {
                let mut changes = state.counting.changes(bus, counts);
                for own in state.own.iter_mut().flatten() {
                    K::take_sent(&mut own.counts, bus, &mut changes);
                }
                for own in state.own.iter_mut().flatten().rev() {
                    K::take_dropped(&mut own.counts, bus, &mut changes);
                }
            });
        }
    }

    /// Finds out whether the node sent a stop since the last call. It is for the slot that was sent last and for the
    /// next one. Whether it did.
    pub(super) fn count_stops(&self, can: &mut impl CanHold) -> bool {
        let mut has_stop = false;
        if !K::USED {
            return has_stop;
        }
        for bus in 0..buses(can) {
            let counts = can.slots(bus);
            self.with(|state| {
                if state.counting.take_stop(bus, counts) {
                    has_stop = true;
                    let mut own = state.own.iter_mut().flatten().rev();
                    own.any(|own| K::stopped(&mut own.counts));
                }
            });
        }
        has_stop
    }

    /// The stop that [count_stops](Self::count_stops) found is for the slot after the last one too.
    pub(super) fn count_stop_before(&self) {
        self.with(|state| state.counting.stop_before());
    }

    /// The driver has the frame of own slot `n`.
    pub(super) fn count_given(&self, n: usize) {
        if !K::USED {
            return;
        }
        self.with(|state| {
            if let Some(Some(own)) = state.own.get_mut(n) {
                state.counting.given(&mut own.counts);
            }
        });
    }

    /// The cycle is over, and with it every attempt to send one of its slots.
    pub(super) fn count_cycle(&self, can: &mut impl CanHold) {
        if !K::USED {
            return;
        }
        self.count_slots(can);
        self.with(|state| {
            state.counting.end();
            for own in state.own.iter_mut().flatten() {
                K::end_slot(&mut own.counts);
            }
        });
    }
}

const fn buses<C: CanHold>(_of: &C) -> usize {
    C::BUSES
}
