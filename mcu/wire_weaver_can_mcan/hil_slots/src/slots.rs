//! When the frames of slots start on the wire, against the table, in the shared time of the bus.

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};

use ww_chorus::schedule::ScheduleTable;
use ww_device::Instant;

use crate::board::{BUSES, RANK};
use crate::node::{CLOCK, TABLE};
use crate::stats::{Sequence, Spread, add};

/// The values of a board: the angle and the torque, in the order of `schedule!`.
pub const ITEMS: usize = 2;
/// How the start of a frame is off, µs, in steps of 5.
pub type Offsets = Spread<60>;
/// A gap of more cycles is a jump of the shared clock.
const GAP_MAX: u32 = 60_000;

/// The slots of this board on each bus, stamped by its TX events. Written in line 0 of the FDCAN.
pub static OWN: [Slots; BUSES] = [const { Slots::new(RANK) }; BUSES];
/// Those of the other one, stamped as they were received. Written by the server's task.
pub static OTHER: [Slots; BUSES] = [const { Slots::new(1 - RANK) }; BUSES];
/// The first copy of each slot, on any bus. Written as those above.
pub static OWN_FIRST: Copies = Copies::new();
pub static OTHER_FIRST: Copies = Copies::new();
/// The values in the slots of the other board that reached the server. Needs no timestamp and no time of the bus.
/// Written by the server's task.
pub static VALUES: [Sequence<{ i16::MAX as u32 }>; ITEMS] = [const { Sequence::new() }; ITEMS];

/// The slots of one board on one bus.
pub struct Slots {
    rank: u8,
    pub offsets: [Offsets; ITEMS],
    /// Frames that came, also without a timestamp
    pub frames: AtomicU32,
    /// Cycles without the frame, between two with it
    pub missing: AtomicU32,
    /// Frames of a cycle that had one
    pub doubled: AtomicU32,
    /// Frames that started while this board didn't have the bus's time
    pub untimed: AtomicU32,
    /// The last cycle with the frame, its low bits
    last: [AtomicU32; ITEMS],
    has_last: [AtomicBool; ITEMS],
    /// The low bits of the time of the last frame, µs
    pub last_at: AtomicU32,
    pub has_any: AtomicBool,
}

impl Slots {
    const fn new(rank: u8) -> Self {
        Slots {
            rank,
            offsets: [const { Spread::new(-100, 5) }; ITEMS],
            frames: AtomicU32::new(0),
            missing: AtomicU32::new(0),
            doubled: AtomicU32::new(0),
            untimed: AtomicU32::new(0),
            last: [const { AtomicU32::new(0) }; ITEMS],
            has_last: [const { AtomicBool::new(false) }; ITEMS],
            last_at: AtomicU32::new(0),
            has_any: AtomicBool::new(false),
        }
    }

    /// The frame of `item` started at `at`, on the clock of this board. Gives its cycle and how far it is off, µs, when
    /// the board has the bus's time.
    pub fn started(&self, item: usize, at: Instant) -> Option<Start> {
        self.last_at.store(at.as_micros() as u32, Relaxed);
        self.has_any.store(true, Relaxed);
        let (offsets, last, has_last) = (
            self.offsets.get(item)?,
            self.last.get(item)?,
            self.has_last.get(item)?,
        );
        let start = start_of(TABLE, self.rank, item)?;
        let Some(reading) = CLOCK.read(at) else {
            add(&self.untimed, 1);
            has_last.store(false, Relaxed);
            return None;
        };
        let (shared, every) = (reading.shared.raw(), u64::from(TABLE.every.get()));
        // no slot is near the end of a cycle, as the block is at its start
        let (cycle, in_cycle) = ((shared / every) as u32, (shared % every) as i32);
        let offset = in_cycle - start as i32;
        offsets.note(offset);
        if has_last.load(Relaxed) {
            match cycle.wrapping_sub(last.load(Relaxed)) {
                0 => add(&self.doubled, 1),
                gap @ 2..=GAP_MAX => add(&self.missing, gap - 1),
                _ => {}
            }
        }
        last.store(cycle, Relaxed);
        has_last.store(true, Relaxed);
        Some(Start { cycle, offset })
    }

    /// Starts the histograms again. The counts go on.
    pub fn clear(&self) {
        self.offsets.iter().for_each(Spread::clear);
    }
}

/// When a frame of a slot started.
#[derive(Copy, Clone)]
pub struct Start {
    /// The cycle of the schedule, its low bits
    cycle: u32,
    /// After the time in the table, µs
    offset: i32,
}

/// The copies of each slot on all buses, of which the first one counts. A slot is judged when the next one came.
pub struct Copies {
    pub offsets: [Offsets; ITEMS],
    /// Cycles without a copy on any bus, between two with one
    pub missing: AtomicU32,
    /// Slots with fewer copies than there are buses
    pub not_on_all: AtomicU32,
    latest: [Latest; ITEMS],
}

/// The slot whose copies come now.
struct Latest {
    cycle: AtomicU32,
    /// Of its first copy
    offset: AtomicI32,
    /// 0 without a slot
    copies: AtomicU32,
}

impl Copies {
    const fn new() -> Self {
        Copies {
            offsets: [const { Spread::new(-100, 5) }; ITEMS],
            missing: AtomicU32::new(0),
            not_on_all: AtomicU32::new(0),
            latest: [const {
                Latest {
                    cycle: AtomicU32::new(0),
                    offset: AtomicI32::new(0),
                    copies: AtomicU32::new(0),
                }
            }; ITEMS],
        }
    }

    /// A copy of the slot of `item` started, as [Slots::started] told it.
    pub fn started(&self, item: usize, start: Option<Start>) {
        let (Some(latest), Some(offsets)) = (self.latest.get(item), self.offsets.get(item)) else {
            return;
        };
        let copies = latest.copies.load(Relaxed);
        let Some(Start { cycle, offset }) = start else {
            // the cycles can't be compared over a time without the clock
            latest.copies.store(0, Relaxed);
            return;
        };
        let ahead = cycle.wrapping_sub(latest.cycle.load(Relaxed));
        if copies > 0 && ahead == 0 {
            latest.copies.store(copies + 1, Relaxed);
            let first = latest.offset.load(Relaxed).min(offset);
            latest.offset.store(first, Relaxed);
            return;
        }
        if copies > 0 && ahead.wrapping_neg() <= GAP_MAX {
            // a copy that was read after the next slot: that one was judged without it
            return;
        }
        if copies > 0 {
            offsets.note(latest.offset.load(Relaxed));
            if copies < BUSES as u32 {
                add(&self.not_on_all, 1);
            }
            if ahead <= GAP_MAX {
                add(&self.missing, ahead - 1);
            }
        }
        latest.cycle.store(cycle, Relaxed);
        latest.offset.store(offset, Relaxed);
        latest.copies.store(1, Relaxed);
    }

    /// Starts the histograms again. The counts go on.
    pub fn clear(&self) {
        self.offsets.iter().for_each(Spread::clear);
    }
}

/// When the slot of `item` of the board with `rank` begins, µs after the start of a cycle.
pub fn start_of(table: &ScheduleTable<'_>, rank: u8, item: usize) -> Option<u32> {
    let mut slots = table.slots.iter();
    let slot = slots.find(|slot| slot.rank.get() == rank && usize::from(slot.item.get()) == item);
    slot.map(|slot| slot.start.get())
}

/// The item of a value: the bench sends angles from 0 up and torques below 0.
pub fn item_of(value: i16) -> usize {
    usize::from(value < 0)
}

/// The number of a value, which counts up by one with each measurement.
pub fn number_of(value: i16) -> u32 {
    // torques count down from -1
    u32::from((if value < 0 { !value } else { value }).unsigned_abs())
}

/// The value in the frame of a slot, `None` for another frame.
///
/// Its 6 bytes are the head of the frame, that of the message, and the value.
pub fn value_of(data: &[u8]) -> Option<i16> {
    let data: &[u8; 6] = data.try_into().ok()?;
    let [.., low, high] = *data;
    Some(i16::from_le_bytes([low, high]))
}
