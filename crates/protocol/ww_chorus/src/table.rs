//! What a node serves of its bus: the table `ww_codegen!(.., chorus = bus_api::Bus)` makes, all of it in flash.

use wire_weaver::shrink_wrap::{ElementSize, MaxSize, SerializeShrinkWrap};
use ww_chorus_api::GroupId;
use ww_client_server::ResourceIndex;
use ww_version::GlobalTypeId;

/// The roles, groups and sync points of the bus API as this node's own API serves them: the generated
/// `Server::CHORUS`.
///
/// A role the node's API doesn't have is in none of the lists but [Table::groups].
#[derive(Debug)]
pub struct Table {
    /// The roles the node serves.
    pub roles: &'static [Role],
    /// Every group of the bus API, at the position of its id.
    pub groups: &'static [GroupRole],
    /// Every sync point of the bus API in declaration order: the staged properties a sync of it applies, by their
    /// absolute paths in the node's API. Empty for a sync point of roles the node doesn't serve.
    pub sync_points: &'static [&'static [&'static [ResourceIndex]]],
}

/// A role a node serves: where its trait is in the node's own API.
#[derive(Debug)]
pub struct Role {
    /// The trait's id in the `ww_global` ledger.
    pub gid: GlobalTypeId,
    /// Absolute path of the trait in the node's API, put before a request's path inside the trait.
    pub base: &'static [ResourceIndex],
    /// The trait's properties that `WriteEach` can write.
    pub each: &'static [EachItem],
    /// The trait's items that leave a lasting change (CBUS-26), by the start of their paths inside the trait: a call or
    /// write of one to this node alone needs a sender with a node id that waits for the reply.
    pub lasting: &'static [&'static [Step]],
}

/// One level of a path in [Role::lasting].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The item with this resource id.
    Item(u32),
    /// Any element of the array before it.
    Element,
}

impl Role {
    /// Whether the item at `inside`, a path inside the trait, leaves a lasting change.
    pub(crate) fn is_lasting(&self, inside: &[ResourceIndex]) -> bool {
        self.lasting.iter().any(|steps| {
            inside.len() >= steps.len()
                && steps.iter().zip(inside).all(|(step, id)| match step {
                    Step::Item(item) => id.get().0 == *item,
                    Step::Element => true,
                })
        })
    }
}

/// A property that takes one value per rank in a `WriteEach`.
#[derive(Debug)]
pub struct EachItem {
    /// Its path inside the role's trait.
    pub path: &'static [ResourceIndex],
    /// Bytes of a value, from [each_size]; 0 for a type without a fixed size, which no `WriteEach` can carry.
    pub size: u16,
}

/// The role a group is bound to.
#[derive(Debug)]
pub struct GroupRole {
    /// The trait's id in the `ww_global` ledger.
    pub gid: GlobalTypeId,
    /// Members of the group: ranks go from 0 to `members - 1`.
    pub members: u8,
}

/// The groups of one `group!` of a bus API, the generated `Server::CHORUS_LEG`: `CHORUS_LEG.at(1)` is the second leg.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Groups {
    /// The id of the first one.
    pub first: GroupId,
    /// How many there are, 1 for a `group!` without an array.
    pub count: u8,
}

impl Groups {
    /// The group at `index` of the array.
    ///
    /// # Panics
    ///
    /// When there are fewer groups: at compile time where the call is in a `const`.
    pub const fn at(self, index: u8) -> GroupId {
        assert!(index < self.count, "the bus API declares fewer groups");
        GroupId(self.first.0 + index)
    }
}

/// Bytes a value of `T` takes in a `WriteEach`, 0 when values of `T` may differ in size: its `rank × size` would
/// point nowhere.
///
/// A `sized` type whose padding depends on where its fields fall (a `U3` before a `u8`) counts as one without a fixed
/// size unless the padding fits the last byte.
pub const fn each_size<T: SerializeShrinkWrap>() -> u16 {
    let ElementSize::Sized { size_bits } = T::ELEMENT_SIZE else {
        return 0;
    };
    let size = size_bits.div_ceil(8);
    match MaxSize::buffer_len_of(T::MAX_SIZE) {
        Some(max) if max == size && size <= u16::MAX as usize => size as u16,
        _ => 0,
    }
}
