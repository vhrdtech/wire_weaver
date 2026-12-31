//! Chorus, the bus API on ww_link's Data1: a [ChorusMessage] is a request to every node, a group or one node, a
//! node's reply to one, or a node's own publication. The bus address (source, destination, priority) travels in the
//! medium's own header, so the message carries none of it.
//!
//! This crate is about the bus alone. The calls, properties and streams between one host and one device are
//! `ww_client_server`'s, on Data0 and Data2, on a bus as on any other medium.
#![cfg_attr(not(feature = "std"), no_std)]
#![doc = include_str!("../README.md")]

mod node;
mod table;
mod wire;

use bulk::BulkMessage;
#[cfg(feature = "std")]
use bulk::BulkMessageOwned;
pub use node::{
    Answer, BYTES_DEFAULT, Destination, Due, GROUPS_DEFAULT, JoinError, Node, Received,
    SYNCS_DEFAULT, connection, requester, translate,
};
pub use table::{EachItem, GroupRole, Groups, Role, Step, Table, each_size};
pub use wire_weaver;
#[cfg(feature = "std")]
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::{
    prelude::*,
    shrink_wrap::{BufReader, tail_bytes::TailBytes},
};
pub use ww_chorus_api::{self, GroupId};
use ww_chorus_api::{Heartbeat, HostHeartbeat, TimeSync};
use ww_client_server::ResourceIndex;
use ww_si::origins::UnixMicros;
use ww_version::GlobalTypeId;

pub mod bulk;
pub mod caller;
pub mod discovery;
pub mod schedule;
pub mod time;

/// Units of this protocol that no other crate needs.
pub mod units {
    ww_si::unit! {
        /// A sync of one sync point: `Seq<Sync, u8>` numbers them, wrapping, compared as RFC 1982 says.
        pub struct Sync = "sync" (long "sync"), base;
    }
    ww_si::unit! {
        /// A sync point of a bus API, numbered in declaration order: `Index<SyncPoint, UNib32>`.
        pub struct SyncPoint = "sync point" (long "sync point"), base;
    }
    ww_si::unit! {
        /// A bulk transfer of one sender: `Seq<Transfer, u8>` numbers them.
        pub struct Transfer = "transfer" (long "transfer"), base;
    }
    ww_si::unit! {
        /// A question of a sender of a bulk transfer to the nodes: `Seq<Round, u8>` numbers them.
        pub struct Round = "round" (long "round"), base;
    }
}

/// The number of one sync of a sync point, wrapping. A requester starts at 0 and takes the next number for each sync it
/// sends. A node keeps the last one it applied: a jump ahead tells it that it missed a sync, but a jump to 0 doesn't,
/// since a requester may have started again there.
pub type SyncSeq = ww_si::Seq<units::Sync, u8>;

/// A sync point of the bus API, by its position in the bus API's list.
pub type SyncPointIndex = ww_si::Index<units::SyncPoint, UNib32>;

/// One Chorus message on Data1: its kind first, then only what that kind needs.
///
/// Requests carry a `seq`, the request id of the sender, keyed with the sender's node id. With `seq` 0 no node
/// replies; with any other value every node that runs the request answers with [ChorusMessage::Value] or
/// [ChorusMessage::Refused] of the same `seq`, sent to the requester alone.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), final_structure, ww_repr = nib)]
pub enum ChorusMessage<'i> {
    /// Call a method with the same arguments on every node reached. Answered with the method's return value.
    Call {
        /// Request id, 0 for no reply.
        seq: UNib32,
        /// The method.
        target: ChorusTarget<'i>,
        /// Arguments, put into a struct and serialized, as in a point-to-point call.
        args: TailBytes<'i>,
    } = 0,
    /// Read a property. Sent with a non-zero `seq`: every node reached answers with its value (a roll call).
    Read {
        /// Request id.
        seq: UNib32,
        /// The property.
        target: ChorusTarget<'i>,
    } = 1,
    /// Write the same value of a property on every node reached. A staged property takes it at its next sync.
    Write {
        /// Request id, 0 for no reply.
        seq: UNib32,
        /// The property.
        target: ChorusTarget<'i>,
        /// The serialized value.
        data: TailBytes<'i>,
    } = 2,
    /// Write a value of a property to each member of the group the message is sent to, in one message: the values
    /// of ranks 0, 1, 2 and so on, one after another. Sent to All, a node takes the value of its rank among all the
    /// nodes with the trait. The property's type has a fixed size, so a node takes its own
    /// value at `rank × size`. A node without a rank there, or without a value for its rank, refuses with
    /// [ChorusError::NoSlot], as does any node when the message is sent to it alone.
    WriteEach {
        /// Request id, 0 for no reply.
        seq: UNib32,
        /// The property.
        target: ChorusTarget<'i>,
        /// The serialized values in rank order.
        values: TailBytes<'i>,
    } = 3,
    /// Apply the values staged for a sync point, and run its sync actions.
    Sync {
        /// Request id, 0 for no reply.
        seq: UNib32,
        /// The sync point.
        point: SyncPointIndex,
        /// Which sync of the sync point this is.
        n: SyncSeq,
    } = 4,
    /// Run `inner` when the node's shared time reaches `t`. A node answers `seq` with an empty
    /// [ChorusMessage::Value] when it queued `inner`, and `inner`'s own `seq` when it ran. A refusal goes to `seq`, or
    /// to `inner`'s when that is 0 or the clock was lost while `inner` waited. A node whose shared clock is not locked refuses with
    /// [ChorusError::ClockNotLocked]; `inner` is a request other than `At` ([ChorusError::NotTimed]).
    At {
        /// Request id, 0 for no reply.
        seq: UNib32,
        /// When, on the bus's shared clock (UTC); a time that passed runs at once.
        t: UnixMicros<u64>,
        /// The request to run then, decoded when it is read.
        inner: RefBox<'i, ChorusMessage<'i>>,
    } = 5,
    /// A node's own update of an item at the top level of a trait, sent to whoever listens, with no request
    /// before it. Never answered.
    Publish {
        /// The trait's id in the `ww_global` ledger.
        trait_gid: GlobalTypeId,
        /// The item, by its resource index in the trait.
        item: ResourceIndex,
        /// The serialized value.
        data: TailBytes<'i>,
    } = 6,
    /// [ChorusMessage::Publish] of an item deeper in a trait.
    PublishPath {
        /// The trait's id in the `ww_global` ledger.
        trait_gid: GlobalTypeId,
        /// The item's resource path inside the trait.
        path: RefVec<'i, ResourceIndex>,
        /// The serialized value.
        data: TailBytes<'i>,
    } = 7,
    /// A node's reply: the request ran.
    Value {
        /// The request's id.
        seq: UNib32,
        /// The serialized value: empty for a method without one and for a write.
        data: TailBytes<'i>,
    } = 8,
    /// A node's reply: the request did not run, or failed.
    Refused {
        /// The request's id.
        seq: UNib32,
        /// Why.
        error: ChorusError<'i>,
    } = 9,
    /// A node's heartbeat, once a second to All (CBUS-2): one classic CAN frame with its kind. A node in
    /// [ww_chorus_api::Mode::Initialization] without a node id sends none.
    Heartbeat(Heartbeat) = 10,
    /// The bus's shared time, from its time leader to All at priority 6 (CBUS-5): one classic CAN frame with its
    /// kind.
    TimeSync(TimeSync) = 11,
    /// A message of a bulk transfer: the same bytes for many nodes in chunks, and the nodes' reports ([bulk]).
    Bulk(BulkMessage<'i>) = 12,
    /// A host's announcement, once a second to All (CBUS-27): one classic CAN frame with its kind. Nodes ignore it, and
    /// so do hosts of a build that doesn't know the kind.
    Host(HostHeartbeat) = 13,
    /// A message kind this build doesn't know, with its discriminant: one from a newer version. Nothing after the
    /// discriminant is read, so its `seq` is unknown too: a node ignores it.
    #[future_version]
    Unknown(u32),
}

/// The item a request is about: a trait and the item's resource path inside it, as in the trait's own
/// point-to-point API.
///
/// A request to a group names no trait: the bus API binds each group to one trait. Requests to All or to one node
/// name it by its id in the `ww_global` ledger. An item at the top level of the trait takes no path length.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), final_structure, ww_repr = nib)]
pub enum ChorusTarget<'i> {
    /// An item at the top level of the group's trait.
    GroupItem(ResourceIndex) = 0,
    /// An item at the top level of a trait.
    Item {
        /// The trait's id in the `ww_global` ledger.
        trait_gid: GlobalTypeId,
        /// The item, by its resource index in the trait.
        item: ResourceIndex,
    } = 1,
    /// An item deeper in the group's trait.
    GroupPath(RefVec<'i, ResourceIndex>) = 2,
    /// An item deeper in a trait.
    Path {
        /// The trait's id in the `ww_global` ledger.
        trait_gid: GlobalTypeId,
        /// The item's resource path inside the trait.
        path: RefVec<'i, ResourceIndex>,
    } = 3,
    /// A target form this build doesn't know, with its discriminant: one from a newer version. A node refuses the
    /// request with [ChorusError::TargetNotSupported].
    #[future_version]
    Unknown(u32),
}

/// Why a node did not run a request.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), final_structure, ww_repr = nib)]
pub enum ChorusError<'i> {
    /// The request reached the item and failed there, or the node's dispatch refused its path or arguments: the
    /// same error a point-to-point request gets.
    Request(ww_client_server::Error<'i>) = 0,
    /// The request names a trait the node doesn't serve. Only a request to this node alone gets it: a node ignores
    /// requests to All or a group for traits it doesn't serve.
    TraitNotHere = 1,
    /// [ChorusMessage::WriteEach]: the node has no rank among those the message is sent to, or the values hold none for
    /// its rank.
    NoSlot = 2,
    /// [ChorusMessage::At]: the node's shared clock is not locked, and acting at an unknown time is worse than not
    /// acting.
    ClockNotLocked = 3,
    /// [ChorusMessage::At]: the node's queue of timed requests is full.
    AtQueueFull = 4,
    /// [ChorusMessage::At] whose `inner` is not a request it can time: an `At`, a reply or a publication.
    NotTimed = 5,
    /// [ChorusMessage::Sync]: the node doesn't know the sync point.
    UnknownSyncPoint = 6,
    /// The node doesn't serve this kind of message for the item: a [ChorusMessage::WriteEach] of one that isn't a
    /// writable property with a type of fixed size. A publication or a reply sent to a node is ignored.
    KindNotSupported = 7,
    /// A target form this node doesn't know ([ChorusTarget::Unknown]), or a group's item in a message that isn't
    /// sent to a group.
    TargetNotSupported = 8,
    /// An error this build doesn't know, with its discriminant: one from a newer version.
    #[future_version]
    Unknown(u32),
}

/// Whether `message` is a [ChorusMessage::Publish] or a [ChorusMessage::PublishPath], from its first bits.
pub fn is_publication(message: &[u8]) -> bool {
    let kind = BufReader::new(message).read_nib_value();
    matches!(kind, Ok(wire::kind::PUBLISH | wire::kind::PUBLISH_PATH))
}

impl ChorusMessage<'_> {
    /// The request id of a request or a reply; `None` for a publication, a heartbeat, a bulk transfer, a
    /// host's announcement and an unknown kind.
    pub fn seq(&self) -> Option<UNib32> {
        match self {
            ChorusMessage::Call { seq, .. }
            | ChorusMessage::Read { seq, .. }
            | ChorusMessage::Write { seq, .. }
            | ChorusMessage::WriteEach { seq, .. }
            | ChorusMessage::Sync { seq, .. }
            | ChorusMessage::At { seq, .. }
            | ChorusMessage::Value { seq, .. }
            | ChorusMessage::Refused { seq, .. } => Some(*seq),
            ChorusMessage::Publish { .. }
            | ChorusMessage::PublishPath { .. }
            | ChorusMessage::Heartbeat(_)
            | ChorusMessage::TimeSync(_)
            | ChorusMessage::Bulk(_)
            | ChorusMessage::Host(_)
            | ChorusMessage::Unknown(_) => None,
        }
    }

    /// A request a node runs: `Call`, `Read`, `Write`, `WriteEach`, `Sync` or `At`.
    pub fn is_request(&self) -> bool {
        matches!(
            self,
            ChorusMessage::Call { .. }
                | ChorusMessage::Read { .. }
                | ChorusMessage::Write { .. }
                | ChorusMessage::WriteEach { .. }
                | ChorusMessage::Sync { .. }
                | ChorusMessage::At { .. }
        )
    }

    /// A node's reply: `Value` or `Refused`.
    pub fn is_reply(&self) -> bool {
        matches!(
            self,
            ChorusMessage::Value { .. } | ChorusMessage::Refused { .. }
        )
    }
}
