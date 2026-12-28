//! When the frames of slots start on the wire, against the table, in the shared time of the bus.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use ww_chorus::schedule::ScheduleTable;
use ww_device::Instant;

use crate::board::RANK;
use crate::node::{CLOCK, TABLE};
use crate::stats::{Spread, add};

/// The values of a board: the angle and the torque, in the order of `schedule!`.
pub const ITEMS: usize = 2;
/// How the start of a frame is off, µs, in steps of 5.
pub type Offsets = Spread<60>;
/// A gap of more cycles is a jump of the shared clock.
const GAP_MAX: u32 = 60_000;

/// The slots of this board, stamped by its TX events. Written in line 0 of the FDCAN.
pub static OWN: Slots = Slots::new(RANK);
/// Those of the other one, stamped as they were received. Written by the server's task.
pub static OTHER: Slots = Slots::new(1 - RANK);

/// The slots of one board.
pub struct Slots {
    rank: u8,
    pub offsets: [Offsets; ITEMS],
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
            missing: AtomicU32::new(0),
            doubled: AtomicU32::new(0),
            untimed: AtomicU32::new(0),
            last: [const { AtomicU32::new(0) }; ITEMS],
            has_last: [const { AtomicBool::new(false) }; ITEMS],
            last_at: AtomicU32::new(0),
            has_any: AtomicBool::new(false),
        }
    }

    /// The frame of `item` started at `at`, on the clock of this board.
    pub fn started(&self, item: usize, at: Instant) {
        self.last_at.store(at.as_micros() as u32, Relaxed);
        self.has_any.store(true, Relaxed);
        let (Some(offsets), Some(last), Some(has_last)) = (
            self.offsets.get(item),
            self.last.get(item),
            self.has_last.get(item),
        ) else {
            return;
        };
        let Some(start) = start_of(TABLE, self.rank, item) else {
            return;
        };
        let Some(reading) = CLOCK.read(at) else {
            add(&self.untimed, 1);
            has_last.store(false, Relaxed);
            return;
        };
        let (shared, every) = (reading.shared.raw(), u64::from(TABLE.every.get()));
        // no slot is near the end of a cycle, as the block is at its start
        let (cycle, in_cycle) = ((shared / every) as u32, (shared % every) as i32);
        offsets.note(in_cycle - start as i32);
        if has_last.load(Relaxed) {
            match cycle.wrapping_sub(last.load(Relaxed)) {
                0 => add(&self.doubled, 1),
                gap @ 2..=GAP_MAX => add(&self.missing, gap - 1),
                _ => {}
            }
        }
        last.store(cycle, Relaxed);
        has_last.store(true, Relaxed);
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

/// The value in the frame of a slot, `None` for another frame.
///
/// Its 6 bytes are the head of the frame, that of the message, and the value.
pub fn value_of(data: &[u8]) -> Option<i16> {
    let data: &[u8; 6] = data.try_into().ok()?;
    let [.., low, high] = *data;
    Some(i16::from_le_bytes([low, high]))
}
