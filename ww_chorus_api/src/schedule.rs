//! Which schedule a node sends by.

use ww_api::prelude::*;
use ww_si::prefix::One;
use ww_si::units::Frame;
use ww_si::{Fixed, Index, Micros};

use crate::units;

/// What tells the schedules of two nodes apart (`schedule!`, CBUS-23): equal on two nodes that send by the same table.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct ScheduleHash(pub u64);

/// Which schedule a node sends by and what became of its slots (CBUS-23): an optional part of a node's own API, for
/// debugging a bus. `ww bus schedule` reads it from every node of a bus.
///
/// ```ignore
/// #[optional]
/// ww_impl!(schedule: ww_chorus_api::SlotSchedule);
/// ```
// --8<-- [start:slot_schedule]
#[ww_trait]
pub trait SlotSchedule {
    /// The hash of the node's schedule table: equal on two nodes that send by the same one.
    property!(ro hash: ScheduleHash);

    /// Whether the node sends in its slots at the moment, or why it doesn't.
    property!(ro sending: Sending);

    /// What became of each of the node's own slots since it started, the first one of a cycle first. The counts wrap:
    /// a reader takes differences.
    property!(ro slots[]: SlotReport);
}
// --8<-- [end:slot_schedule]

/// How a node publishes the values that have a slot.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    ww_repr = u4,
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub enum Sending {
    /// In its slots.
    Slots,
    /// As ordinary messages, once in each period.
    Ordinary(Cause),
}

/// Why a node doesn't send in its slots.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    ww_repr = u4,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub enum Cause {
    /// A later cycle decides: the timer interrupt has not run yet, the shared clock came, went or jumped, or the node
    /// is still handing an ordinary message to its driver.
    Waiting = 0,
    /// The node was not told the bit rates of its bus.
    BusUnknown = 1,
    /// The node has no node id.
    NoNodeId = 2,
    /// The table is made for the other one of classic CAN and CAN FD.
    OtherFormat = 3,
    /// The CAN FD frames stay at the nominal bit rate, and the slots are too short for that.
    NoRateSwitch = 4,
    /// A bit rate is below those the table is made for.
    TooSlow = 5,
    /// The node has more slots than its firmware has room for.
    TooManySlots = 6,
    /// The node's clock doesn't have the bus's time.
    NoClock = 7,
    /// The node's clock may be further from the bus's time than a schedule allows.
    ClockOff = 8,
}

/// What became of one of a node's slots.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct SlotReport {
    /// The slot's place in the node's table.
    pub slot: Index<units::ScheduleSlot, u16>,
    /// When the slot starts, from the start of a cycle.
    pub start: Micros<UNib32>,
    /// Frames given to the controller.
    pub sent: Fixed<Frame, One, UNib32>,
    /// Those of [SlotReport::sent] that came later in their slot than a frame may start.
    pub late: Fixed<Frame, One, UNib32>,
    /// Slots left empty: there was no new value, or it was older than one period.
    pub empty: Fixed<Frame, One, UNib32>,
    /// Slots not sent, because the node's interrupt came after the end of the block, or the node lost its id or clock
    /// or changed its groups in it.
    pub skipped: Fixed<Frame, One, UNib32>,
    /// Those of [SlotReport::sent] that no bus of the node sent before the block closed.
    pub not_sent: Fixed<Frame, One, UNib32>,
    /// Those of [SlotReport::sent] beside which the node sent a stop, so they may have been late. A node does not see
    /// the stops of other nodes.
    pub delayed: Fixed<Frame, One, UNib32>,
}
