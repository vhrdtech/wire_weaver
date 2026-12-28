//! The slots of a bus's schedule (CBUS-23), computed from its model: the plan that `ww_can_schedule` makes the table
//! from, with the length of each value taken from its type.

use anyhow::{Context, Result, anyhow, bail};
use exact_units::{Bytes, Micros};
use ww_can_schedule::message::published_len;
use ww_can_schedule::{
    BitRates, GroupIndex, Plan, Refusal, ResourceId, ScheduleTable, ScheduledItem, Slot,
};
use ww_version::GlobalTypeId;

use crate::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, BusApiOwned, BusGroupOwned, Multiplicity,
    PropertyAccess, TypeOwned, value_size,
};

/// The schedule of a bus API with what a table needs of its items.
#[derive(Clone, Debug, PartialEq)]
pub struct BusPlan {
    /// The length of a cycle.
    pub every: Micros<u32>,
    /// The slowest bit rates the slots are long enough for.
    pub at_least: BitRates,
    /// What is sent, in the order of the slots.
    pub items: Vec<BusPlanItem>,
}

/// An item of a [BusPlan].
#[derive(Clone, Debug, PartialEq)]
pub struct BusPlanItem {
    /// Its name in `schedule!`, `leg.angle`.
    pub name: String,
    /// The trait of the group's role, by its id in the `ww_global` ledger.
    pub trait_gid: GlobalTypeId,
    /// Its path inside the trait.
    pub path: Vec<ResourceId>,
    /// The bytes of a value.
    pub value_len: Bytes<u32>,
    /// The bytes of the message that publishes it, 255 for a longer one.
    pub message_len: Bytes<u8>,
    /// Whether a node repeats the last value when no new one was set.
    pub keep: bool,
    /// The first group that sends it.
    pub first_group: GroupIndex,
    /// The number of groups from it on.
    pub groups: u8,
    /// The members of each group.
    pub members: u8,
}

impl BusPlan {
    /// The plan of `bus`, `None` without a schedule. `roles` are the items of the bus API's root trait, `bundle` holds
    /// their traits and types, with its generic types [prepared](crate::generics::prepare).
    ///
    /// An error when an item is no property that nodes publish, or its values have no fixed size. Whether the slots fit
    /// is [Self::check]'s answer.
    pub fn new(
        bundle: &ApiBundleOwned,
        roles: &[ApiItemOwned],
        bus: &BusApiOwned,
    ) -> Result<Option<BusPlan>> {
        let Some(schedule) = &bus.schedule else {
            return Ok(None);
        };
        let first_groups = bus.first_group_ids();
        let mut items = vec![];
        for scheduled in &schedule.items {
            let index = usize::try_from(scheduled.group.0)?;
            let (Some(group), Some(first_group)) = (bus.groups.get(index), first_groups.get(index))
            else {
                bail!("the schedule names group {index}, which the bus does not have");
            };
            let path: Vec<u32> = scheduled.path.iter().map(|id| id.0).collect();
            let property = property(bundle, roles, group, &path)?;
            let value_len =
                value_len(bundle, property.ty).with_context(|| format!("`{}`", property.name))?;
            let path: Vec<_> = path.into_iter().map(ResourceId).collect();
            let message_len = published_len(property.trait_gid, &path, value_len);
            items.push(BusPlanItem {
                name: property.name,
                trait_gid: property.trait_gid,
                path,
                value_len: Bytes::new(u32::try_from(value_len)?),
                // no frame holds as many, so the check refuses it
                message_len: Bytes::new(u8::try_from(message_len).unwrap_or(u8::MAX)),
                keep: scheduled.keep,
                first_group: GroupIndex::new(u8::try_from(*first_group)?),
                groups: u8::try_from(group.count.0)?,
                members: u8::try_from(group.members.0)
                    .with_context(|| format!("group `{}` is too big", group.ident))?,
            });
        }
        Ok(Some(BusPlan {
            every: schedule.every,
            at_least: BitRates {
                nominal: schedule.nominal,
                data: schedule.data,
            },
            items,
        }))
    }

    /// Runs `f` with the plan as firmware has it in a `const`.
    pub fn with<R>(&self, f: impl FnOnce(&Plan<'_>) -> R) -> R {
        let items: Vec<_> = self
            .items
            .iter()
            .map(|item| ScheduledItem {
                trait_gid: item.trait_gid,
                path: &item.path,
                message_len: item.message_len,
                keep: item.keep,
                first_group: item.first_group,
                groups: item.groups,
                members: item.members,
            })
            .collect();
        f(&Plan {
            every: self.every,
            at_least: self.at_least,
            items: &items,
        })
    }

    /// Runs `f` with the table of the schedule: the one that every node has. An error as from [Self::check].
    pub fn with_table<R>(&self, f: impl FnOnce(&ScheduleTable<'_>) -> R) -> Result<R> {
        self.check()?;
        Ok(self.with(|plan| {
            let mut slots = vec![Slot::EMPTY; plan.slots_len()];
            plan.place(&mut slots);
            f(&plan.table(&slots))
        }))
    }

    /// An error when the schedule has no table: the slots do not fit into the period, or a value not into a frame.
    pub fn check(&self) -> Result<()> {
        let Err(refusal) = self.with(|plan| plan.check()) else {
            return Ok(());
        };
        let item = match refusal {
            Refusal::TooLong { item } | Refusal::Twice { item } => {
                self.items.get(usize::from(item.get()))
            }
            _ => None,
        };
        let error = anyhow::Error::new(refusal);
        Err(match item {
            Some(item) => error.context(format!("`{}`", item.name)),
            None => error,
        })
    }
}

struct Property<'a> {
    name: String,
    trait_gid: GlobalTypeId,
    ty: &'a TypeOwned,
}

/// The property at `path` in the role of `group`, which its nodes publish.
fn property<'a>(
    bundle: &'a ApiBundleOwned,
    roles: &'a [ApiItemOwned],
    group: &BusGroupOwned,
    path: &[u32],
) -> Result<Property<'a>> {
    let mut name = group.ident.clone();
    let role = roles.iter().find(|item| item.id == group.role);
    let mut level = role
        .ok_or_else(|| anyhow!("group `{name}` has no role"))?
        .get_as_level(bundle)?;
    let trait_gid = level
        .compact_id
        .ok_or_else(|| anyhow!("the role of group `{name}` has no `ww_global` id"))?;
    for (i, id) in path.iter().enumerate() {
        let item = level.items.iter().find(|item| item.id.0 == *id);
        let item = item.ok_or_else(|| anyhow!("`{name}` has no item {id}"))?;
        name = format!("{name}.{}", item.ident);
        if !matches!(item.multiplicity, Multiplicity::Flat) {
            bail!("`{name}` is an array: a slot carries one property");
        }
        match &item.kind {
            ApiItemKindOwned::Trait { .. } if i + 1 < path.len() => {
                level = item.get_as_level(bundle)?;
            }
            ApiItemKindOwned::Property { ty, access, .. } if i + 1 == path.len() => {
                return match access {
                    PropertyAccess::ReadOnly { .. } | PropertyAccess::ReadWrite { .. } => {
                        Ok(Property {
                            name,
                            trait_gid: GlobalTypeId::new(trait_gid.0),
                            ty,
                        })
                    }
                    PropertyAccess::WriteOnly => {
                        bail!("`{name}` is only written, a node has no value of it to publish")
                    }
                    PropertyAccess::Const => {
                        bail!("`{name}` never changes, so nodes do not publish it")
                    }
                };
            }
            _ => break,
        }
    }
    bail!("`{name}` is not a property: a slot carries the value of one")
}

/// The bytes of every value of `ty`, an error when they differ.
fn value_len(bundle: &ApiBundleOwned, ty: &TypeOwned) -> Result<usize> {
    let fixed = value_size::is_fixed(bundle, ty)?;
    match value_size::max(bundle, ty)? {
        Some(len) if fixed => Ok(len),
        _ => bail!("its type has no fixed size, and a slot has one length for every value"),
    }
}
