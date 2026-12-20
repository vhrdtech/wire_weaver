//! The bus API of a Chorus bus (`#[chorus_bus]`, CBUS-1): the groups and sync points that the nodes of one bus share,
//! beside the roles. A role is an item of the root trait that names a trait (`ww_impl!(joint: Joint)`); on the bus a
//! request names it by the trait's `ww_global` id, so the bus API only adds what is bus-specific.

use shrink_wrap::prelude::*;

/// Most groups of one bus API, counting each group of an array (`group!(leg[4]: ..)` is 4): a group's id is a
/// destination of the bus address, and CAN has 30 of them (0x60..=0x7D).
pub const BUS_GROUPS_MAX: u32 = 30;

/// What a `#[chorus_bus]` root declares beside its roles ([ApiBundle::bus](crate::ApiBundle::bus)). Groups and sync
/// points are named on the wire by their position, so new ones are appended. Evolvable.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct BusApi<'i> {
    /// The groups in declaration order. The first group of the first entry has id 0, and each entry takes
    /// [BusGroup::count] ids after the ones before it.
    pub groups: RefVec<'i, BusGroup<'i>>,
    /// The sync points in declaration order: `ChorusMessage::Sync` names one by its index here.
    pub sync_points: RefVec<'i, BusSyncPoint<'i>>,
}

/// A group, or an array of groups, of nodes that serve one role (`group!(leg[4]: Joint, members = 3)`). A request
/// sent to a group names no trait: the group's role fixes it. Evolvable.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct BusGroup<'i> {
    /// Its name, `leg`.
    pub ident: &'i str,
    /// Its doc comment.
    pub docs: &'i str,
    /// The role, by the resource id of its `ww_impl!` item in the bus API's root trait.
    pub role: UNib32,
    /// Groups in the array: 4 for `leg[4]`, 1 for a single group.
    pub count: UNib32,
    /// Members of each group, with ranks 0 up to `members - 1`: `WriteEach` carries one value per rank.
    pub members: UNib32,
}

/// A sync point (`sync!(step: joint.torque)`): the staged items that a `Sync` of it applies on every node together.
/// Evolvable.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct BusSyncPoint<'i> {
    /// Its name, `step`.
    pub ident: &'i str,
    /// Its doc comment.
    pub docs: &'i str,
    /// The items a write stages until this sync point's next sync, in declaration order.
    pub staged: RefVec<'i, BusStagedItem<'i>>,
}

/// An item of a role whose writes wait for a sync point (`joint.torque`). Evolvable.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct BusStagedItem<'i> {
    /// The role, by the resource id of its `ww_impl!` item in the bus API's root trait.
    pub role: UNib32,
    /// The item's resource path inside the role's trait.
    pub path: RefVec<'i, UNib32>,
}

#[cfg(feature = "std")]
impl BusApiOwned {
    /// The first group id of each entry of [BusApiOwned::groups], in order: an array of groups takes ids from
    /// it up.
    pub fn first_group_ids(&self) -> Vec<u32> {
        let mut next = 0u32;
        self.groups
            .iter()
            .map(|group| {
                let first = next;
                next = next.saturating_add(group.count.0);
                first
            })
            .collect()
    }

    /// The groups of all entries together, [BUS_GROUPS_MAX] at most.
    pub fn group_ids_used(&self) -> u32 {
        self.groups
            .iter()
            .fold(0u32, |sum, group| sum.saturating_add(group.count.0))
    }
}
