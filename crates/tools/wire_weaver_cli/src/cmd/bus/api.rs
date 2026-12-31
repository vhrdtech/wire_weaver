//! A bus API read from its crate, for the names on the command line: groups, roles and their items.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use wire_weaver_client::can::bus_client::GroupId;
use wire_weaver_client::can::discovery::RoleLiveliness;
use wire_weaver_client::ww_self::bus_schedule::BusPlan;
use wire_weaver_client::ww_self::{
    ApiBundleOwned, ApiItemOwned, BusApiOwned, BusGroupOwned, BusLivelinessOwned, generics,
};
use wire_weaver_client::ww_version::{GlobalTypeId, WireVersion};

use super::call::role_version;

/// A bus API, ready to encode values of its types.
pub(super) struct BusApi {
    pub(super) bundle: Arc<ApiBundleOwned>,
    /// The wire version of the bus API.
    pub(super) wire: WireVersion,
    bus: BusApiOwned,
}

/// One group, an element of a `group!` array or a single one.
pub(super) struct Group<'a> {
    pub(super) id: GroupId,
    /// `leg[1]`, or `spine` for a single group.
    pub(super) name: String,
    pub(super) entry: &'a BusGroupOwned,
}

impl BusApi {
    /// The bus API of the crate in the folder `path`: its trait `name`, or the only root when `None`. A file is read as
    /// a snapshot of one, which has no `name` to choose.
    pub(super) fn load(path: &Path, name: Option<String>) -> Result<Self> {
        let mut bundle = if path.is_file() {
            if name.is_some() {
                bail!(
                    "{} is a snapshot of one API: leave --name out",
                    path.display()
                );
            }
            ww_snapshots::file::read(path)?.bundle
        } else {
            wire_weaver_core::load(path, name, false)
                .with_context(|| format!("reading the bus API in {}", path.display()))?
        };
        generics::prepare(&mut bundle)?;
        let Some(bus) = bundle.bus.clone() else {
            bail!(
                "`{}` in {} is no bus API: it has no #[chorus_bus]",
                bundle.root.trait_name,
                path.display()
            );
        };
        let wire = bundle.wire.ok_or_else(|| {
            anyhow!(
                "the bus API `{}` declares no wire version: add `wire = \"w1.0\"` to \
                 [package.metadata.wire_weaver] of its Cargo.toml",
                bundle.root.trait_name
            )
        })?;
        Ok(BusApi {
            bundle: Arc::new(bundle),
            wire,
            bus,
        })
    }

    /// The schedule of the bus, `None` without a `schedule!`.
    pub(super) fn plan(&self) -> Result<Option<BusPlan>> {
        BusPlan::new(&self.bundle, &self.bundle.root.items, &self.bus)
    }

    /// Every group, in the order of their ids. Groups above the last id a bus has are left out: the bus API's macro
    /// refuses them.
    pub(super) fn groups(&self) -> impl Iterator<Item = Group<'_>> {
        let entries = self.bus.groups.iter().zip(self.bus.first_group_ids());
        entries.flat_map(|(entry, first)| {
            (0..entry.count.0).map_while(move |index| {
                let id = u8::try_from(first.checked_add(index)?).ok()?;
                Some(Group {
                    id: GroupId(id),
                    name: match entry.count.0 {
                        1 => entry.ident.clone(),
                        _ => format!("{}[{index}]", entry.ident),
                    },
                    entry,
                })
            })
        })
    }

    /// The group called `name`: `leg[1]` or `spine`.
    pub(super) fn group(&self, name: &str) -> Result<Group<'_>> {
        if let Some(group) = self.groups().find(|group| group.name == name) {
            return Ok(group);
        }
        let names: Vec<String> = self.groups().map(|group| group.name).collect();
        bail!(
            "'{name}' is no target: use `all`, a node id{}",
            match names.as_slice() {
                [] => " (this bus API has no groups)".to_owned(),
                names => format!(" or a group: {}", names.join(", ")),
            }
        )
    }

    /// The sync point whose sync applies a write of the item at `path` in the role `role`, `None` when a write applies
    /// at once.
    pub(super) fn sync_point_of(&self, role: u32, path: &[u32]) -> Option<&str> {
        let point = self.bus.sync_points.iter().find(|point| {
            point.staged.iter().any(|item| {
                item.role.0 == role && item.path.iter().map(|id| id.0).eq(path.iter().copied())
            })
        })?;
        Some(&point.ident)
    }

    /// The roles whose nodes publish within a period, each with the groups its nodes are in.
    pub(super) fn liveliness(&self) -> Result<Vec<RoleLiveliness>> {
        let watched = |entry: &BusLivelinessOwned| -> Result<RoleLiveliness> {
            let items = &self.bundle.root.items;
            let role = items
                .iter()
                .find(|item| item.id == entry.role)
                .context("a liveliness of no role")?;
            let groups = self.groups().filter(|group| group.entry.role == entry.role);
            let groups: Vec<GroupId> = groups.map(|group| group.id).collect();
            let gid = role_version(role, &self.bundle)?.gid;
            Ok(RoleLiveliness::new(gid, entry.within).groups(&groups))
        };
        self.bus.liveliness().iter().map(watched).collect()
    }

    /// The name of the role whose trait has the id `gid`, as the bus API calls it: `joint`.
    pub(super) fn role_name(&self, gid: GlobalTypeId) -> Option<&str> {
        let is_role = |item: &&ApiItemOwned| {
            role_version(item, &self.bundle).is_ok_and(|version| version.gid == gid)
        };
        Some(&self.bundle.root.items.iter().find(is_role)?.ident)
    }

    /// The name of the group `id`, its number when the bus API has none.
    pub(super) fn group_name(&self, id: GroupId) -> String {
        self.groups()
            .find(|group| group.id == id)
            .map_or_else(|| id.0.to_string(), |group| group.name)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// The bus API of `tests/chorus_bus_api`.
    pub(in super::super) fn robot() -> BusApi {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/chorus_bus_api");
        BusApi::load(&path, None).expect("a bus API")
    }

    #[test]
    fn groups_are_numbered_in_the_order_they_are_declared() {
        let api = robot();
        let groups: Vec<(u8, String)> = api.groups().map(|g| (g.id.0, g.name)).collect();
        let names = ["leg[0]", "leg[1]", "leg[2]", "leg[3]", "spine"];
        assert_eq!(groups.len(), names.len());
        for (id, name) in (0u8..).zip(names) {
            assert_eq!(groups[usize::from(id)], (id, name.to_owned()));
            assert_eq!(api.group_name(GroupId(id)), name);
        }
        assert_eq!(api.group_name(GroupId(9)), "9");
    }

    #[test]
    fn the_imu_publishes_within_its_period() {
        let api = robot();
        let imu = GlobalTypeId::new(518);
        let within = wire_weaver_client::ww_si::Micros::new(100_000);
        let watched = api.liveliness().expect("roles with ids");
        assert_eq!(watched, [RoleLiveliness::new(imu, within)]);
        assert_eq!(api.role_name(imu), Some("imu"));
        assert_eq!(api.role_name(GlobalTypeId::new(9)), None);
    }

    #[test]
    fn an_unknown_group_lists_the_groups() {
        let api = robot();
        for name in ["leg", "leg[4]", "arm"] {
            let error = api.group(name).err().expect("no such group").to_string();
            assert!(error.contains("leg[0], leg[1]"), "{error}");
            assert!(error.contains("spine"), "{error}");
        }
    }
}
