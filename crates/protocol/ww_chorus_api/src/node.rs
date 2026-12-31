//! Who a node is: its ids, its groups and what it tells about itself.

use ww_api::prelude::*;
use ww_si::Index;
use ww_version::{ApiHash, Version, WireVersion};
#[cfg(feature = "std")]
use ww_version::{ApiHashOwned, VersionOwned};

use crate::units;

/// A node's own 128-bit id, the same on every boot: the MCU's unique id, filled up with zero bytes. Nodes are
/// configured by it before they have a node id ([BusNode::set_node_id]). The text on the board's label is
/// [NodeInfo::serial].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct UniqueId(pub [u8; 16]);

impl UniqueId {
    /// Its 16-bit hash, the one [Heartbeat](crate::Heartbeat) carries: FNV-1a over the 16 bytes, folded to 16 bits.
    pub const fn hash(&self) -> UidHash {
        let mut hash: u32 = 0x811c_9dc5;
        let mut i = 0;
        while i < self.0.len() {
            hash ^= self.0[i] as u32;
            hash = hash.wrapping_mul(0x0100_0193);
            i += 1;
        }
        UidHash(((hash >> 16) ^ (hash & 0xffff)) as u16)
    }
}

/// A [UniqueId]'s hash ([UniqueId::hash]). Two nodes that claim one node id tell each other apart by it.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct UidHash(pub u16);

/// The first 16 bits of a node's API hash (its no-docs hash, `ApiHashPair::no_docs`): a host whose cache knows the
/// node's API by these bits needs no introspection; a change of them tells it to read [NodeInfo] again.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct ApiHashBits(pub u16);

impl ApiHashBits {
    /// The first two bytes of `hash`, little-endian; missing bytes are 0.
    pub fn of(hash: &[u8]) -> ApiHashBits {
        let byte = |i: usize| hash.get(i).copied().unwrap_or(0);
        ApiHashBits(u16::from_le_bytes([byte(0), byte(1)]))
    }
}

/// A node's id on a bus: 1..=63 on CAN, one type for every medium, narrowed by each (8 bits on RS-485, 16 over
/// UDP).
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct NodeId(pub UNib32);

/// Who gave a node its id. The id is fixed or may move by it, unless a setting of the node says otherwise: a node
/// never leaves a fixed id by itself, also when another board has it.
// --8<-- [start:id_origin]
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    ww_repr = u4,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub enum IdOrigin {
    /// A person set it: with a tool, in the node's settings or in its firmware. It is fixed.
    Set = 0,
    /// The allocator gave it. It may move when two boards have it.
    Allocated = 1,
}
// --8<-- [end:id_origin]

/// A group of the bus API, by its position in the bus API's list of groups. On CAN, group `g` is the destination
/// address `0x60 + g`.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct GroupId(pub u8);

/// A member's place in its group, from 0: `WriteEach` holds the value of rank `r` at `r × size`.
pub type Rank = Index<units::Member, u8>;

/// A node's member place in one group.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct Membership {
    /// The group.
    pub group: GroupId,
    /// The node's rank in it.
    pub rank: Rank,
}

/// What a node tells about itself when asked by a roll call ([BusNode::info]): enough for a host to tell boards
/// apart, to find the node's API in its cache and to know its groups.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct NodeInfo<'i> {
    /// The node's own id.
    pub unique_id: UniqueId,
    /// The node's full API hash without doc strings (`ApiHashPair::no_docs`).
    pub api_hash: ApiHash<'i>,
    /// The wire version of the bus API the node was built for.
    pub bus_wire: WireVersion,
    /// The node's firmware version.
    pub firmware: Version<'i>,
    /// The groups the node is a member of, with its rank in each.
    pub groups: RefVec<'i, Membership>,
    /// The board's serial number, the same text as its USB serial number, so a host sees that a board on USB and a
    /// node on CAN are one. `None` when the board has none.
    #[default = None]
    pub serial: Option<&'i str>,
}

#[cfg(feature = "std")]
impl NodeInfoOwned {
    /// The serial number to show for the node: [NodeInfo::serial], or the unique id in hex when the node has none.
    pub fn serial_text(&self) -> String {
        match self.serial.as_deref() {
            Some(serial) if !serial.is_empty() => serial.to_owned(),
            _ => {
                let bytes = self.unique_id.0.iter();
                bytes.map(|byte| format!("{byte:02x}")).collect()
            }
        }
    }
}
