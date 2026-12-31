//! What every node and every host sends once a second.

use ww_api::prelude::*;
use ww_api::shrink_wrap::un::{U2, U23};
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

/// A host's program on a bus, random at each start: a host tells its own announcement from another host's by it, and of
/// two hosts that want one thing the lower one gets it. It proves nothing: any sender can copy it.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct HostId(pub u32);

/// What a host sends once a second to every node, in one classic CAN frame with the Chorus kind before it (64 bits):
/// it is on the bus as the node id it sends from, and which roles of the bus it has (CBUS-27). A second host takes
/// neither the node id nor the roles. A host that misses 3 of them has left.
///
/// The field widths are set here alone, so that the frame stays one classic CAN frame.
// --8<-- [start:host_heartbeat]
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct HostHeartbeat {
    /// The host hands out the node ids.
    pub allocator: bool,
    /// The host sends the bus's shared time.
    pub time_leader: bool,
    /// The host still listens to who is there: it has no role yet, and leaves its node id to a host that has it.
    pub starting: bool,
    /// 0. For roles to come: who reads it ignores it.
    pub reserved: U2,
    /// Time since the host started on this bus.
    pub uptime: Uptime,
    /// The host's program.
    pub host: HostId,
}
// --8<-- [end:host_heartbeat]
