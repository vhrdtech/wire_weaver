//! The table of a time-triggered CAN schedule (CBUS-23): when each node of a bus sends each of its values, in a cycle
//! of the bus's shared clock.
//!
//! A cycle starts with the hold and goes on like this, each part at an offset from the start of the cycle:
//!
//! ```text
//! 0          block_start        slots_end     close                      every
//! |   hold   | slot | slot | .. |   reserve   |   free: ordinary frames   |
//! ```
//!
//! * **Hold.** No ordinary frame starts. The longest one that started just before is off the bus when the slots begin, and
//!   a time sync that waited behind it too.
//! * **Slots.** One frame each, without gaps: the longest time of the frame, [LATE_START] and [CLOCK_LIMIT] of two
//!   neighbours.
//! * **Reserve.** Room for a frame that was damaged and is sent again, or for a frame of a node without the schedule.
//! * **Free.** Ordinary frames, at least the longest one.
//!
//! A [Plan] is what the bus API declares, and gives the [ScheduleTable] in a `const`. Nobody writes an offset.
#![no_std]
#![doc = include_str!("../README.md")]

mod bit_rates;
pub mod frame_time;
mod hash;
pub mod message;
mod plan;
mod table;

pub use bit_rates::{BitRate, BitRates};
pub use plan::{
    CLOCK_LIMIT, ERROR_FRAME_BITS, ITEMS_MAX, LATE_START, Layout, PERIOD_MAX, PERIOD_MIN, Plan,
    Refusal,
};
pub use table::{
    GroupIndex, ItemIndex, MemberIndex, ResourceId, ScheduleHash, ScheduleTable, ScheduledItem,
    Slot,
};

/// Units of the indices in a table.
pub mod units {
    exact_units::unit! {
        /// A group of the bus API, numbered as its address: `Index<Group, u8>`.
        pub struct Group = "group" (long "group"), base;
    }
    exact_units::unit! {
        /// A member of a group, numbered by its rank: `Index<GroupMember, u8>`.
        pub struct GroupMember = "group member" (long "group member"), base;
    }
    exact_units::unit! {
        /// An item of a schedule, numbered in the order of `schedule!`: `Index<ScheduleItem, u8>`.
        pub struct ScheduleItem = "schedule item" (long "schedule item"), base;
    }
}
