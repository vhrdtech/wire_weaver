//! Chorus's own bus roles (CBUS-2): how the nodes of a bus find each other and get their node ids.
//!
//! - [Heartbeat]: what every node sends once a second, in one classic CAN frame.
//! - [HostHeartbeat]: what every host sends once a second, with the roles it has.
//! - [BusNode]: the role every node serves. Its [NodeInfo] answers a roll call; [BusNode::set_node_id] and
//!   [BusNode::set_bit_rate] configure one node by its [UniqueId], also a node that has no node id yet.
//! - [Allocator]: the role that hands out node ids to nodes without one (plug-and-play), served by the host or by one
//!   node.
//!
//! The roles have ids in the `ww_global` ledger, as every Chorus role does: a request names them by id.
//!
//! [TxWaits] and [SlotSchedule] are no roles. A node may mount them in its own API: one shows how long its frames wait
//! for the bus, the other which schedule it sends by and what became of its slots.
#![cfg_attr(not(feature = "std"), no_std)]
#![doc = include_str!("../README.md")]

pub mod args;
mod heartbeat;
mod node;
mod roles;
mod schedule;
mod time;
mod waits;

pub use heartbeat::*;
pub use node::*;
pub use roles::*;
pub use schedule::*;
pub use time::*;
pub use waits::*;

/// Units of this crate.
pub mod units {
    ww_si::unit! {
        /// A member of a group of nodes: `Index<Member, u8>` is its rank.
        pub struct Member = "member" (long "member"), base;
    }
    ww_si::unit! {
        /// A slot of a bus's schedule: `Index<ScheduleSlot, u16>` is its place in the table.
        pub struct ScheduleSlot = "schedule slot" (long "schedule slot"), base;
    }
    ww_si::unit! {
        /// A [TimeSync](super::TimeSync) of a time leader: `Seq<TimeSyncs, U4>` numbers them.
        pub struct TimeSyncs = "time sync" (long "time sync"), base;
    }
}
