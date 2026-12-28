//! Test API of `tests/can_schedule_tools`: a node that tells of its schedule and one that does not (CBUS-23).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;

// --8<-- [start:mount]
/// A node that sends by a schedule.
#[ww_api_root]
pub trait ScheduledNode {
    /// The node's table and what became of its slots.
    ww_impl!(schedule: ww_chorus_api::SlotSchedule);
}
// --8<-- [end:mount]

/// A node that says nothing of a schedule.
#[ww_api_root]
pub trait PlainNode {
    /// Whether its motor runs.
    property!(ro running: bool);
}
