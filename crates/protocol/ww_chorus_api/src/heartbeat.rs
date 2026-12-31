//! What every node sends once a second.

use ww_api::prelude::*;
use ww_api::shrink_wrap::un::U23;
use ww_si::Fixed;
use ww_si::prefix::One;
use ww_si::units::Second;

use crate::{ApiHashBits, UidHash};

/// Time since a node started, in whole seconds, wrapping after 2^23 s (97 days). A host that hears a node every
/// second unwraps it; a drop far from the wrap point is a reboot.
pub type Uptime = Fixed<Second, One, U23>;

/// How a node is doing, as Cyphal's heartbeat says it.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    ww_repr = u2,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub enum Health {
    /// Works normally.
    Nominal = 0,
    /// Works, with a minor problem.
    Advisory = 1,
    /// Works with reduced performance, or may fail soon.
    Caution = 2,
    /// Does not work as it should.
    Warning = 3,
}

/// What a node is doing, as Cyphal's heartbeat says it.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    ww_repr = u2,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub enum Mode {
    /// Runs its application.
    Operational = 0,
    /// Starts up, or is waiting for a node id.
    Initialization = 1,
    /// Is being configured or calibrated.
    Maintenance = 2,
    /// Is updating its firmware.
    Update = 3,
}

/// What every node sends once a second to every node, in one classic CAN frame with the Chorus kind before it
/// (64 bits): it is on the bus, since when, how it is doing, which board it is and which API it serves. A node
/// that misses 3 heartbeats is offline.
///
/// The field widths are set here alone, so that the frame stays one classic CAN frame.
// --8<-- [start:heartbeat]
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct Heartbeat {
    /// Whether the node's id is fixed: a node whose id may move leaves it to one whose id is fixed.
    pub fixed: bool,
    /// Time since the node started.
    pub uptime: Uptime,
    /// How the node is doing.
    pub health: Health,
    /// What the node is doing.
    pub mode: Mode,
    /// The hash of the node's unique id: two nodes that send with one node id compare it.
    pub uid_hash: UidHash,
    /// The first 16 bits of the node's API hash.
    pub api_hash: ApiHashBits,
}
// --8<-- [end:heartbeat]
