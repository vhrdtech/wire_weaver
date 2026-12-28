//! The start offset of the slots, which sets itself by the timestamps of their own frames (feature `slot-servo`).
//!
//! A frame starts on the wire some time after the driver was told to send it. The controller stamps each slot's frame, so
//! that time is known one slot later. The shortest of the last [SLOTS] is what the board itself takes: a longer one waited
//! for the bus or behind an interrupt. The servo follows it for each bus, by 1 µs at a time. When a frame took less than
//! the present value, the value drops to that at once, as such a frame starts before its slot.

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use ww_chorus::schedule::Micros;

use super::{Schedule, SlotCounting, SlotStart};
use crate::can::TxStamp;
use crate::can::hold::{CanHold, SLOT_MARKS};
use crate::time::Instant;

/// How many slots in a row the shortest time is taken of, before the value goes up by 1 µs.
const SLOTS: u8 = 32;

const BUSES_MAX: usize = 8;

/// The controller stamps a frame when it has ended, and the next slot may be prepared before that. The stamp then comes
/// with the next look, and at most one other frame was sent by then.
const SENT_MAX: usize = 2;

/// What the servo knows of a bus.
#[derive(Copy, Clone)]
struct Bus {
    /// How long before a slot a frame may be started here
    ahead: Micros<u32>,
    /// The shortest time to the start of a frame, of the last `slots` slots
    shortest: Micros<u32>,
    slots: u8,
}

impl Bus {
    const fn new(ahead: Micros<u32>) -> Self {
        Bus {
            ahead,
            shortest: Micros::new(u32::MAX),
            slots: 0,
        }
    }

    /// A frame started `took` after the time at which the driver was to be told. `is_in_time` is false when the
    /// interrupt was late for that, and then `took` has some of its delay in it.
    fn note(&mut self, took: Micros<u32>, is_in_time: bool, limit: Micros<u32>) {
        if took < self.ahead {
            // even with a late interrupt: without that it took less still
            *self = Bus::new(took);
        } else if !is_in_time {
            // it says nothing of the board
        } else if took > limit {
            // It waited for another frame. On a bus as busy as that, a few of the others may have waited for the rest of
            // one too, so they don't count either.
            *self = Bus::new(self.ahead);
        } else {
            self.shortest = self.shortest.min(took);
            self.slots += 1;
            if self.slots == SLOTS {
                let more = u32::from(self.shortest > self.ahead);
                *self = Bus::new(Micros::new(self.ahead.get() + more));
            }
        }
    }
}

/// A frame that was sent in its slot.
#[derive(Copy, Clone)]
struct Sent {
    mark: u8,
    /// When the driver was to be told
    from: Instant,
    is_in_time: bool,
}

impl Sent {
    /// How long after `from` the frame started, when `stamp` is that of this one.
    fn took(&self, stamp: &TxStamp) -> Option<Micros<u32>> {
        let started = stamp.started.as_micros();
        let took = started.checked_sub(self.from.as_micros())?;
        let took = Micros::new(u32::try_from(took).unwrap_or(u32::MAX));
        (stamp.mark == self.mark).then_some(took)
    }
}

/// The present values, for [Schedule::start_ahead_on].
pub(super) struct Shown([AtomicU32; BUSES_MAX]);

impl Shown {
    /// 0 for a bus without a stamp so far, else 1 more than the value.
    pub(super) const fn new() -> Self {
        Shown([const { AtomicU32::new(0) }; BUSES_MAX])
    }
}

/// The part of a timer interrupt that sets the start offset.
pub(super) struct Servo {
    buses: [Bus; BUSES_MAX],
    /// The newest one first
    sent: [Option<Sent>; SENT_MAX],
}

impl Servo {
    /// The most buses it can tell apart.
    pub(super) const BUSES: usize = BUSES_MAX;

    pub(super) const fn new(start: SlotStart) -> Self {
        Servo {
            buses: [Bus::new(start.start_ahead); BUSES_MAX],
            sent: [None; SENT_MAX],
        }
    }

    /// How long before a slot its frame is started now, on all buses of `C`. That is by the bus that takes the least time,
    /// so that the frame starts before its slot on none.
    pub(super) fn ahead<C: CanHold>(&self, start: SlotStart) -> Micros<u32> {
        let buses = self.buses.iter().take(C::BUSES);
        // each is at most that
        buses.fold(start.wake_ahead, |least, bus| least.min(bus.ahead))
    }

    /// The mark of the frame of own slot `n`, when it is of use.
    pub(super) fn mark<C: CanHold>(start: SlotStart, n: usize) -> Option<u8> {
        // 64 slots at most, so it stays below 256
        (C::STAMPS_SLOTS && start.wake_ahead.get() > 0).then_some(SLOT_MARKS | n as u8)
    }

    /// The frame of own slot `n` is sent `from` on, and the interrupt is there at `now`.
    pub(super) fn sends(&mut self, n: usize, from: Instant, now: Instant) {
        let newest = Sent {
            mark: SLOT_MARKS | n as u8,
            from,
            is_in_time: now <= from,
        };
        self.sent = [Some(newest), self.sent[0]];
    }

    /// Looks when the last frame that has ended started on each bus. Call it when there is time: before the next slot is
    /// prepared.
    pub(super) fn look<C: CanHold, const OWN: usize, K: SlotCounting>(
        &mut self,
        can: &mut C,
        start: SlotStart,
        schedule: &Schedule<OWN, K>,
    ) {
        let shown = &schedule.starts.0;
        for (bus, (of, shown)) in self.buses.iter_mut().zip(shown).enumerate().take(C::BUSES) {
            let Some(stamp) = can.take_slot_start(bus) else {
                continue;
            };
            // no frame starts before its request, so the newest one that fits is the one
            let sent = self.sent.iter().flatten();
            let mut fits = sent.filter_map(|sent| Some((sent.took(&stamp)?, sent.is_in_time)));
            let Some((took, is_in_time)) = fits.next() else {
                continue;
            };
            of.note(took, is_in_time, start.wake_ahead);
            shown.store(of.ahead.get().saturating_add(1), Relaxed);
        }
    }
}

impl<const OWN: usize, K: SlotCounting> Schedule<OWN, K> {
    /// How long before a slot `bus` is to be told to send, as the feature `slot-servo` found it. It starts at
    /// [SlotStart::start_ahead], and [SlotStart::wake_ahead] is its limit.
    ///
    /// `None` until the driver told the start of a slot there, and for a bus that the node doesn't have. All buses are told
    /// together, by the smallest value of them. A bus without timestamps takes part in that with
    /// [SlotStart::start_ahead].
    pub fn start_ahead_on(&self, bus: usize) -> Option<Micros<u32>> {
        let shown = self.starts.0.get(bus)?.load(Relaxed);
        shown.checked_sub(1).map(Micros::new)
    }
}
