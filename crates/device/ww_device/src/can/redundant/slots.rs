//! Slots on redundant buses: what a node on several buses shares between them for its schedule (CBUS-23).
//!
//! The timer interrupt of a `Schedule` holds, sends and releases on all buses together. `&RedundantCan`
//! is its [CanHold](crate::can::hold::CanHold), from [with_slots](super::RedundantCan::with_slots):
//!
//! ```ignore
//! let can = CAN.init(RedundantCan::new([tx_1, tx_2], EmbassyClock, window).with_slots().with_own_bytes(&SYNCS));
//! let (tx, rx) = can.split::<_, 63, 64>([rx_1, rx_2]);
//! let interrupt = SCHEDULE.interrupt(&*can, timer);
//! ```
//!
//! # One identifier
//!
//! A slot's frame has the same transfer count on every bus, or its copies would be two messages. The time sync and a stop
//! share the counts of their level with other senders of the node, so they get theirs here too, when the first bus takes
//! them. A sync that finds no room on one bus until a slot went by is not sent there any more: its count would be older
//! than that of the slot. A slot that is prepared has its count already, so no sync goes out between that and its
//! start. A stop that is sent again while no bus delivered it keeps its count.
//!
//! # Time stands still in a block
//!
//! A frame that waits on a bus for a copy window longer than on the others shows that the bus is stuck. A block can be
//! longer than that window: 4.5 ms and 3.5 ms at 500 kbit/s and 2 Mbit/s. A block holds the ordinary frames, so one
//! that a bus sent just before it waits on the other bus until it is over. Both sides therefore go by a time without the
//! blocks: the sender, which takes frames back, and the receiver, which knows copies for two windows.
//!
//! A block stops the time for 1 s at most, the longest period of a schedule. A timer whose interrupt no longer comes
//! therefore stops no send timeout.
//!
//! The last blocks are remembered, for frames that waited to be read. When the server is busy for more cycles than that,
//! the frames from before are taken to follow each other closely, so none looks older than the one before it.
//!
//! The clock itself goes on: a received frame keeps its timestamp, and a stop, which no block holds, is given up a window
//! after another bus delivered it.
//!
//! A node that knows the bus's time leaves the blocks out also when it doesn't use its slots: without a node id, or while
//! its clock may be too far off.
//!
//! A receiver without the schedule or the bus's time gets such a copy a window and a block after the first one. It learns from
//! the frames of the bus how long the blocks are, see [ww_link::can::redundant]. With a [Majority](super::Majority) it
//! doesn't, and the frame can be lost when a third bus is broken.
//!
//! # After a restart of a sender
//!
//! The first frame that a node sends of a priority after a restart is lost when the last one before had the same count and
//! came less than two windows earlier, see [CopyMatcher](super::CopyMatcher). That time leaves the blocks out, so by the
//! clock it is longer by each block in it. It is so for all priorities, also for a stop, which no block holds.
//!
//! # A bus that is broken
//!
//! A slot is offered to every bus. A broken one keeps it until the end of the block and drops it, so nothing piles up, and
//! the bus is in the schedule again with the first block after it works.

use core::time::Duration;

use ww_link::can::FD_FRAME_LEN;

use super::{CameAt, Instant};
use crate::can::hold::{SlotNumbers, StopCount, TxFrame, is_slot_level};
use sealed::Sealed;

/// How many blocks are remembered, for received frames that waited to be read.
const BLOCKS: usize = 4;

/// A block is shorter than the longest period of a schedule. After that the time goes on: the timer's interrupt no longer
/// comes.
const BLOCK_MAX: Duration = Duration::from_secs(1);

/// A block that is over, or `from` and `to` 0.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Block {
    from: Instant,
    to: Instant,
    /// The time of all blocks before this one, in µs
    before: u64,
}

impl Block {
    const NONE: Self = Block {
        from: Instant::from_micros(0),
        to: Instant::from_micros(0),
        before: 0,
    };

    /// The time of all blocks up to this one, in µs.
    fn total(&self) -> u64 {
        self.before + self.to.as_micros().saturating_sub(self.from.as_micros())
    }
}

/// A copy of a stop.
pub(super) struct StopCopy {
    /// With its count
    id: u32,
    data: [u8; FD_FRAME_LEN],
    len: usize,
}

impl StopCopy {
    /// `data` is at most [FD_FRAME_LEN] long.
    pub(super) fn of(id: u32, data: &[u8]) -> Self {
        let mut stop = StopCopy {
            id,
            data: [0; FD_FRAME_LEN],
            len: data.len(),
        };
        if let Some(to) = stop.data.get_mut(..data.len()) {
            to.copy_from_slice(data);
        }
        stop
    }

    pub(super) const fn id(&self) -> u32 {
        self.id
    }

    pub(super) fn frame(&self, mark: Option<u8>) -> TxFrame<'_> {
        TxFrame {
            id: self.id,
            data: &self.data[..self.len],
            mark,
        }
    }

    /// Whether `frame` is the same stop, whatever its count is.
    fn is(&self, frame: TxFrame<'_>) -> bool {
        SlotNumbers::is_same(self.id, frame.id) && self.data.get(..self.len) == Some(frame.data)
    }
}

/// The part of a [RedundantCan](super::RedundantCan) that sends slots, from
/// [with_slots](super::RedundantCan::with_slots).
pub struct Slots {
    numbers: SlotNumbers,
    /// The last ones, the newest first
    blocks: [Block; BLOCKS],
    /// When the block that is on started
    since: Option<Instant>,
    /// The identifier of the frame that waits for the start of its slot
    prepared: Option<u32>,
    /// The last stop that a bus took
    last_stop: Option<StopCopy>,
}

const fn micros(time: Duration) -> u64 {
    // more than 500 000 years otherwise
    time.as_micros() as u64
}

fn less(at: Instant, micros: u64) -> Instant {
    Instant::from_micros(at.as_micros().saturating_sub(micros))
}

impl Slots {
    pub(super) const fn new() -> Self {
        Slots {
            numbers: SlotNumbers::new(),
            blocks: [Block::NONE; BLOCKS],
            since: None,
            prepared: None,
            last_stop: None,
        }
    }

    /// Queues the frame of a slot on all buses at once.
    pub(super) fn number_slot(&mut self, id: u32, queue: impl FnOnce(u32)) {
        self.numbers.number(id, |id| {
            queue(id);
            // used up also when no bus has room: the count is only skipped then
            true
        });
    }

    /// The identifier of a slot's frame that every bus prepares. It is used up also when the slot is never started.
    pub(super) fn prepare_slot(&mut self, id: u32) -> u32 {
        let mut with = id;
        self.number_slot(id, |id| with = id);
        self.prepared = Some(with);
        with
    }

    /// Starts the prepared frame on all buses that don't have it yet, or queues the frame `id` when there is none.
    pub(super) fn start_slot(&mut self, id: u32, start: impl FnOnce(u32)) {
        match self.prepared.take() {
            Some(id) => start(id),
            None => self.number_slot(id, start),
        }
    }

    /// The slots of the block are over.
    pub(super) fn drop_prepared(&mut self) {
        self.prepared = None;
    }

    /// A block starts. Does nothing in one.
    pub(super) fn stop_time(&mut self, now: Instant) {
        // the clock of an interrupt may be read before that of the last one
        let [last, ..] = self.blocks;
        self.since.get_or_insert(now.max(last.to));
    }

    /// The block is over.
    pub(super) fn start_time(&mut self, now: Instant) {
        let Some(from) = self.since.take() else {
            return;
        };
        // a hold that only makes room takes no time, and would take the place of a block here
        if now <= from {
            return;
        }
        let [last, ..] = self.blocks;
        self.blocks.rotate_right(1);
        let [newest, ..] = &mut self.blocks;
        *newest = Block {
            from,
            to: now.min(from + BLOCK_MAX),
            before: last.total(),
        };
    }

    /// The time `at` without the blocks before it, for a frame that came after one at `last_free`. That matters only when
    /// `at` is before all blocks that are remembered: the time is not known then, but frames of a bus keep their order.
    fn free_after(&self, at: Instant, last_free: Instant) -> Instant {
        let [last, ..] = &self.blocks;
        if let Some(since) = self.since.filter(|since| at >= *since) {
            let since = since.max(less(at, micros(BLOCK_MAX)));
            return less(since, last.total());
        }
        for block in &self.blocks {
            if at >= block.to {
                return less(at, block.total());
            }
            if at >= block.from {
                return less(block.from, block.before);
            }
        }
        // some of the blocks before the oldest one here may have come after `at`
        let oldest = self.blocks.last().map_or(0, |block| block.before);
        less(at, oldest).max(last_free)
    }
}

mod sealed {
    use super::{CameAt, Instant, StopCount, TxFrame};

    /// The steps of a [RedundantCan](crate::can::redundant::RedundantCan) that a schedule changes.
    pub trait Sealed: Sized {
        const USED: bool;
        /// The time a frame came, without the blocks.
        type Came: Copy;
        /// Of no frame at all.
        const NEVER: Self::Came;
        /// The identifier a frame got from the first bus that took it.
        type Given: Default;

        /// For a frame that came `at`, after one of the same bus that came at `last`.
        fn came(&self, at: CameAt, last: Self::Came) -> Self::Came;

        /// The time by which copies are told apart, `at` being the time by the clock.
        fn came_at(came: Self::Came, at: CameAt) -> CameAt;

        /// The time `at` without the blocks before it. It stands still in a block.
        fn free(&self, at: Instant) -> Instant;

        /// A time by the clock before which [free](Self::free) isn't `free`. In a block a later one than `now`.
        fn earliest(&self, free: Instant, now: impl FnOnce() -> Instant) -> Instant;

        /// Queues a frame on one more bus, with the identifier the others have.
        fn number<E>(
            &mut self,
            id: u32,
            given: &mut Self::Given,
            queue: impl FnOnce(u32) -> Result<bool, E>,
        ) -> Result<bool, E>;

        /// Whether a frame with a later count of the same level was queued since `given`.
        fn is_passed(&self, given: &Self::Given) -> bool;

        /// The identifier of a stop on all buses. A new count is used up by that. `delivered` is the last one that a bus
        /// delivered.
        fn number_stop(&mut self, frame: TxFrame<'_>, delivered: Option<StopCount>) -> u32;

        /// A bus took the stop that got `id`: it keeps that until a bus delivered it.
        fn stop_taken(&mut self, id: u32, data: &[u8]);

        /// No bus took the stop that got `id`.
        fn stop_refused(&mut self, id: u32);

        /// Every stop that waits was given up.
        fn drop_stop(&mut self);
    }
}

/// Whether a [RedundantCan](super::RedundantCan) sends slots: [Slots], or `()`, which costs nothing.
pub trait MaybeSlots: Sealed {}

impl MaybeSlots for () {}
impl MaybeSlots for Slots {}

impl Sealed for () {
    const USED: bool = false;
    type Came = ();
    const NEVER: () = ();
    type Given = ();

    #[inline(always)]
    fn came(&self, _at: CameAt, (): ()) {}

    #[inline(always)]
    fn came_at((): (), at: CameAt) -> CameAt {
        at
    }

    #[inline(always)]
    fn free(&self, at: Instant) -> Instant {
        at
    }

    #[inline(always)]
    fn earliest(&self, free: Instant, _now: impl FnOnce() -> Instant) -> Instant {
        free
    }

    #[inline(always)]
    fn number<E>(
        &mut self,
        id: u32,
        (): &mut (),
        queue: impl FnOnce(u32) -> Result<bool, E>,
    ) -> Result<bool, E> {
        queue(id)
    }

    #[inline(always)]
    fn is_passed(&self, (): &()) -> bool {
        false
    }

    #[inline(always)]
    fn number_stop(&mut self, frame: TxFrame<'_>, _delivered: Option<StopCount>) -> u32 {
        frame.id
    }

    #[inline(always)]
    fn stop_taken(&mut self, _id: u32, _data: &[u8]) {}

    #[inline(always)]
    fn stop_refused(&mut self, _id: u32) {}

    #[inline(always)]
    fn drop_stop(&mut self) {}
}

/// How long to wait for the end of a block at least, in µs, when nothing else says when to look.
const BLOCK_STEP: u64 = 500;

impl Sealed for Slots {
    const USED: bool = true;
    type Came = CameAt;
    const NEVER: CameAt = CameAt::exact(Instant::from_micros(0));
    type Given = Option<u32>;

    fn came(&self, at: CameAt, last: CameAt) -> CameAt {
        if at.earliest == at.latest && last.earliest == last.latest {
            // with timestamps: both ends are the same time
            return CameAt::exact(self.free_after(at.latest, last.latest));
        }
        CameAt {
            earliest: self.free_after(at.earliest, last.earliest),
            latest: self.free_after(at.latest, last.latest),
        }
    }

    fn came_at(came: CameAt, _at: CameAt) -> CameAt {
        came
    }

    fn free(&self, at: Instant) -> Instant {
        self.free_after(at, Instant::from_micros(0))
    }

    fn earliest(&self, free: Instant, now: impl FnOnce() -> Instant) -> Instant {
        let now = now();
        let left = (free.as_micros()).saturating_sub(self.free(now).as_micros());
        let left = match self.since {
            Some(_) => left.max(BLOCK_STEP),
            None => left,
        };
        Instant::from_micros(now.as_micros().saturating_add(left))
    }

    fn number<E>(
        &mut self,
        id: u32,
        given: &mut Option<u32>,
        queue: impl FnOnce(u32) -> Result<bool, E>,
    ) -> Result<bool, E> {
        if let Some(id) = *given {
            return queue(id);
        }
        // its count would be after that of the slot, which goes out later
        if self.prepared.is_some() && is_slot_level(id) {
            return Ok(false);
        }
        let mut result = Ok(false);
        self.numbers.number(id, |id| {
            result = queue(id);
            let is_queued = matches!(result, Ok(true));
            *given = is_queued.then_some(id);
            is_queued
        });
        result
    }

    fn is_passed(&self, given: &Option<u32>) -> bool {
        given.is_some_and(|id| !self.numbers.is_last(id))
    }

    fn number_stop(&mut self, frame: TxFrame<'_>, delivered: Option<StopCount>) -> u32 {
        // The buses that have it keep the one they have. A further count for each call would soon be so far from theirs that
        // the older of two stops can't be told.
        let last = self.last_stop.as_ref().filter(|last| {
            let count = StopCount::of(last.id);
            last.is(frame) && !delivered.is_some_and(|delivered| count.is_up_to(delivered))
        });
        if let Some(last) = last {
            return last.id;
        }
        let mut with = frame.id;
        self.numbers.number(frame.id, |id| {
            with = id;
            true
        });
        with
    }

    fn stop_taken(&mut self, id: u32, data: &[u8]) {
        self.last_stop = Some(StopCopy::of(id, data));
    }

    fn stop_refused(&mut self, id: u32) {
        // an earlier call may have got it to a bus, with the same count
        if self.last_stop.as_ref().is_none_or(|last| last.id != id) {
            self.numbers.give_back(id);
        }
    }

    fn drop_stop(&mut self) {
        self.last_stop = None;
    }
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use super::*;
    use crate::can::hold::SLOT_PRIORITY;

    fn at(micros: u64) -> Instant {
        Instant::from_micros(micros)
    }

    fn free(slots: &Slots, micros: u64) -> u64 {
        slots.free(at(micros)).as_micros()
    }

    #[test]
    fn the_time_stands_still_in_a_block() {
        let mut slots = Slots::new();
        assert_eq!(free(&slots, 1_000), 1_000);
        slots.stop_time(at(1_000));
        // a second start of the same block changes nothing
        slots.stop_time(at(2_000));
        let during = [900, 1_000, 3_000, 9_000].map(|at| free(&slots, at));
        assert_eq!(during, [900, 1_000, 1_000, 1_000]);
        slots.start_time(at(5_500));
        slots.start_time(at(6_000));
        let after = [900, 1_000, 3_000, 5_500, 6_000].map(|at| free(&slots, at));
        assert_eq!(after, [900, 1_000, 1_000, 1_000, 1_500]);
    }

    #[test]
    fn a_block_without_an_end_stops_the_time_for_a_second() {
        let mut slots = Slots::new();
        slots.stop_time(at(1_000));
        let during = [1_001_000, 1_001_001, 5_001_000].map(|at| free(&slots, at));
        assert_eq!(during, [1_000, 1_001, 4_001_000]);
        // a deadline comes
        let deadline = slots.earliest(at(4_001_500), || at(5_001_000));
        assert_eq!(deadline, at(5_001_500));
        slots.start_time(at(5_001_000));
        let after = [1_000, 1_001_000, 5_001_000, 5_002_000].map(|at| free(&slots, at));
        assert_eq!(after, [1_000, 1_000, 4_001_000, 4_002_000]);
    }

    #[test]
    fn a_time_before_the_last_blocks_stays_the_same() {
        let mut slots = Slots::new();
        let mut before = Vec::new();
        for cycle in 0..20 {
            let start = cycle * 10_000;
            before.extend((start..start + 10_000).step_by(500).map(|at| (at, None)));
            slots.stop_time(at(start + 1_000));
            slots.start_time(at(start + 5_500));
            // of this cycle and the three before it, and none goes back
            let known = before.iter_mut().rev().take(4 * 20);
            for (at, was) in known {
                let now = free(&slots, *at);
                assert_eq!(*was.get_or_insert(now), now, "{at}");
            }
            let all: Vec<_> = before.iter().map(|(at, _)| free(&slots, *at)).collect();
            assert!(all.is_sorted(), "{all:?}");
        }
        assert_eq!(free(&slots, 200_000), 200_000 - 20 * 4_500);
    }

    #[test]
    fn frames_that_waited_for_many_cycles_keep_their_order() {
        let mut slots = Slots::new();
        let cycle = |slots: &mut Slots, n: u64| {
            slots.stop_time(at(n * 10_000));
            slots.start_time(at(n * 10_000 + 4_500));
        };
        (0..10).for_each(|n| cycle(&mut slots, n));
        // read in time
        let mut last = slots.came(CameAt::exact(at(96_000)), Slots::NEVER);
        assert_eq!(last, CameAt::exact(at(96_000 - 10 * 4_500)));
        // nothing is read for 8 cycles, in which a frame came each millisecond
        (10..18).for_each(|n| cycle(&mut slots, n));
        for micros in (97_000..179_000).step_by(1_000) {
            let came = slots.came(CameAt::exact(at(micros)), last);
            assert!(came.latest >= last.latest, "{micros}: {came:?} {last:?}");
            assert_eq!(came.earliest, came.latest);
            if micros >= 140_000 {
                // the block of this cycle and those after it are remembered
                assert_eq!(came, CameAt::exact(slots.free(at(micros))), "{micros}");
            }
            last = came;
        }
        assert_eq!(last, CameAt::exact(at(178_000 - 18 * 4_500)));
    }

    #[test]
    fn a_deadline_moves_with_a_block() {
        let mut slots = Slots::new();
        assert_eq!(slots.earliest(at(3_000), || at(1_000)), at(3_000));
        slots.stop_time(at(1_000));
        assert_eq!(slots.earliest(at(3_000), || at(2_000)), at(4_000));
        // it doesn't ask again at once when the deadline is that of the block
        assert_eq!(slots.earliest(at(1_001), || at(2_000)), at(2_500));
        slots.start_time(at(5_500));
        assert_eq!(slots.earliest(at(3_000), || at(5_500)), at(7_500));
    }

    /// Level 6 and the count 0.
    const SYNC: u32 = (7 - SLOT_PRIORITY.level() as u32) << 26;

    #[test]
    fn all_buses_get_one_count() {
        let mut slots = Slots::new();
        let mut given = None;
        let queue = |slots: &mut Slots, given: &mut Option<u32>, room| {
            let mut id = None;
            let queued = slots.number(SYNC, given, |with| {
                id = Some(with);
                Ok::<_, ()>(room)
            });
            assert_eq!(queued, Ok(room));
            id.expect("it was offered") & 0x3F
        };
        assert_eq!(queue(&mut slots, &mut given, false), 0);
        assert_eq!(given, None, "no bus took it: the count is free");
        slots.number_slot(SYNC, |id| assert_eq!(id, SYNC));
        assert_eq!(queue(&mut slots, &mut given, true), 1);
        assert_eq!(queue(&mut slots, &mut given, true), 1);
        assert!(!slots.is_passed(&given));
        slots.number_slot(SYNC, |_| {});
        assert!(slots.is_passed(&given));
        // the counts of other levels are the sender's
        let ordinary = SYNC | 1 << 28 | 9;
        let mut other = None;
        let queued = slots.number(ordinary, &mut other, |id| Ok::<_, ()>(id == ordinary));
        assert_eq!(queued, Ok(true));
        slots.number_slot(SYNC, |_| {});
        assert!(!slots.is_passed(&other));
    }

    #[test]
    fn a_sync_waits_while_a_slot_is_prepared() {
        let mut slots = Slots::new();
        let sync = |slots: &mut Slots| {
            let mut given = None;
            let queued = slots.number(SYNC, &mut given, |_| Ok::<_, ()>(true));
            assert_eq!(queued, Ok(given.is_some()));
            given.map(|id| id & 0x3F)
        };
        assert_eq!(sync(&mut slots), Some(0));
        assert_eq!(slots.prepare_slot(SYNC), SYNC | 1);
        assert_eq!(sync(&mut slots), None);
        slots.start_slot(SYNC, |id| assert_eq!(id, SYNC | 1));
        assert_eq!(sync(&mut slots), Some(2));
        // one that isn't prepared gets its count at the start
        slots.start_slot(SYNC, |id| assert_eq!(id, SYNC | 3));
        // the count of one that never starts is skipped
        assert_eq!(slots.prepare_slot(SYNC), SYNC | 4);
        slots.drop_prepared();
        assert_eq!(sync(&mut slots), Some(5));
    }

    #[test]
    fn a_stop_keeps_its_count_until_a_bus_delivered_it() {
        let mut slots = Slots::new();
        let stop = |slots: &mut Slots, data: &[u8], delivered: Option<u32>, is_taken| {
            let frame = TxFrame {
                id: 0,
                data,
                mark: None,
            };
            let id = slots.number_stop(frame, delivered.map(StopCount::of));
            match is_taken {
                true => slots.stop_taken(id, data),
                false => slots.stop_refused(id),
            }
            id
        };
        // no bus has room
        assert_eq!(stop(&mut slots, &[7], None, false), 0);
        for _ in 0..100 {
            assert_eq!(stop(&mut slots, &[7], None, true), 0);
        }
        assert_eq!(stop(&mut slots, &[8], None, false), 1);
        assert_eq!(stop(&mut slots, &[7], None, false), 0, "a bus has it");
        assert_eq!(stop(&mut slots, &[8], None, true), 1);
        assert_eq!(stop(&mut slots, &[8], Some(0), true), 1, "the one before");
        assert_eq!(stop(&mut slots, &[8], Some(1), true), 2);
        slots.drop_stop();
        assert_eq!(stop(&mut slots, &[8], None, true), 3);
    }

    #[test]
    fn a_refused_stop_gives_no_count_back_after_a_later_one() {
        let mut slots = Slots::new();
        let frame = |data| TxFrame {
            id: 0,
            data,
            mark: None,
        };
        assert_eq!(slots.number_stop(frame(&[7]), None), 0);
        assert_eq!(slots.number_stop(frame(&[8]), None), 1);
        slots.stop_taken(1, &[8]);
        slots.stop_refused(0);
        assert_eq!(slots.number_stop(frame(&[9]), None), 2);
    }
}
