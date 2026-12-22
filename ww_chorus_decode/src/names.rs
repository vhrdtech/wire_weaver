//! Names of a bus: its groups, roles and items, from the bus API and Chorus's own roles.

use ww_link::can::{FIRST_GROUP, LAST_GROUP};
use ww_self::{ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, BusApiOwned, generics};
use ww_version::FullVersionOwned;

/// The longest resource path looked up and shown. Longer ones are cut in the text.
const PATH_MAX: usize = 16;

/// Group ids on CAN.
const GROUPS_MAX: usize = (LAST_GROUP - FIRST_GROUP) as usize + 1;

/// The names and types of a bus API. The [Default] one knows none: ids are shown as numbers, and roles by the name
/// of their trait when the `ww_global` ledger has it.
#[derive(Clone, Debug, Default)]
pub struct Names {
    /// The bus API first, then what [add_roles](Self::add_roles) brought.
    apis: Vec<ApiBundleOwned>,
    /// The groups of the bus API by id.
    groups: Vec<Group>,
    sync_points: Vec<String>,
}

#[derive(Clone, Debug)]
struct Group {
    /// `leg[0]`.
    name: String,
    /// The resource id of its role's item in the root of the bus API.
    role: u32,
}

/// Why a bundle gives no names.
#[derive(Debug, thiserror::Error)]
pub enum NamesError {
    /// Its root trait has no `#[chorus_bus]`.
    #[error("the API is not the API of a bus, its root trait has no #[chorus_bus]")]
    NotABus,
    /// It contradicts itself.
    #[error("the API bundle is broken")]
    Broken(#[source] anyhow::Error),
}

/// The API with the roles that Chorus has on every bus (discovery, node ids), by its full version: a snapshot of it
/// goes to [Names::add_roles].
pub fn discovery_version() -> FullVersionOwned {
    ww_chorus_api::BUS_NODE_FULL_GID.make_owned()
}

/// An item that a request names.
#[derive(Clone, Debug, Default)]
pub(crate) struct Item {
    /// `joint`, or what is known of the role.
    pub(crate) role: Option<String>,
    /// `limits.max`, or `#3.0`.
    pub(crate) name: Option<String>,
    pub(crate) typed: Option<Typed>,
}

/// What an item is, with the bundle its types are in.
#[derive(Clone, Debug)]
pub(crate) struct Typed {
    pub(crate) api: usize,
    pub(crate) kind: ApiItemKindOwned,
}

impl Names {
    /// The names of the bus API `bundle`. Definitions it skipped have to be put back before (`ww_snapshots`), or
    /// their values are shown as bytes.
    pub fn new(mut bundle: ApiBundleOwned) -> Result<Self, NamesError> {
        generics::prepare(&mut bundle).map_err(NamesError::Broken)?;
        let bus = bundle.bus.as_ref().ok_or(NamesError::NotABus)?;
        Ok(Self {
            groups: groups(bus),
            sync_points: bus.sync_points.iter().map(|p| p.ident.clone()).collect(),
            apis: vec![bundle],
        })
    }

    /// Adds the roles in the root trait of `bundle`, for requests that name a trait the bus API doesn't have.
    pub fn add_roles(&mut self, mut bundle: ApiBundleOwned) -> Result<(), NamesError> {
        generics::prepare(&mut bundle).map_err(NamesError::Broken)?;
        self.apis.push(bundle);
        Ok(())
    }

    /// The bundle of a [Typed].
    pub(crate) fn api(&self, index: usize) -> Option<&ApiBundleOwned> {
        self.apis.get(index)
    }

    /// The name of the group `id`.
    pub(crate) fn group(&self, id: u8) -> Option<String> {
        let group = self.groups.get(usize::from(id))?;
        Some(group.name.clone())
    }

    pub(crate) fn sync_point(&self, index: u32) -> Option<&str> {
        let index = usize::try_from(index).ok()?;
        self.sync_points.get(index).map(String::as_str)
    }

    /// The item at `path` of the role that the group at the bus address `destination` has.
    pub(crate) fn group_item(&self, destination: u8, path: &[u32]) -> Item {
        let role = destination
            .checked_sub(FIRST_GROUP)
            .and_then(|id| self.groups.get(usize::from(id)))
            .and_then(|group| Some((0, self.apis.first()?, group.role)))
            .and_then(|(at, api, role)| {
                let item = api.root.items.iter().find(|item| item.id.0 == role)?;
                Some((at, api, item))
            });
        match role {
            Some((at, api, role)) => role_item(at, api, role, path),
            None => Item {
                name: Some(numbers(path)),
                ..Item::default()
            },
        }
    }

    /// The item at `path` of the role whose trait has the id `trait_gid`.
    pub(crate) fn trait_item(&self, trait_gid: u32, path: &[u32]) -> Item {
        for (at, api) in self.apis.iter().enumerate() {
            let role = api.root.items.iter().find(|item| {
                let level = item.get_as_level(api).ok();
                level.and_then(|l| l.compact_id).map(|id| id.0) == Some(trait_gid)
            });
            if let Some(role) = role {
                return role_item(at, api, role, path);
            }
        }
        let known = ww_global::entry(trait_gid).and_then(|entry| entry.split().1);
        Item {
            role: Some(known.map_or_else(|| format!("trait {trait_gid}"), str::to_owned)),
            name: Some(numbers(path)),
            typed: None,
        }
    }
}

fn groups(bus: &BusApiOwned) -> Vec<Group> {
    let names = bus.groups.iter().flat_map(|group| {
        (0..group.count.0).map(|i| Group {
            name: if group.count.0 > 1 {
                format!("{}[{i}]", group.ident)
            } else {
                group.ident.clone()
            },
            role: group.role.0,
        })
    });
    names.take(GROUPS_MAX).collect()
}

fn role_item(at: usize, api: &ApiBundleOwned, role: &ApiItemOwned, path: &[u32]) -> Item {
    let (name, kind) = match named(api, role, path) {
        Some((name, kind)) => (name, kind),
        None => (numbers(path), None),
    };
    Item {
        role: Some(role.ident.clone()),
        name: Some(name),
        typed: kind.map(|kind| Typed { api: at, kind }),
    }
}

/// The name and kind of the item at `path` in `role`, without a kind for a whole array.
fn named(
    api: &ApiBundleOwned,
    role: &ApiItemOwned,
    path: &[u32],
) -> Option<(String, Option<ApiItemKindOwned>)> {
    if path.is_empty() || path.len() > PATH_MAX {
        return None;
    }
    let mut full = vec![role.id.0];
    if role.is_array() {
        // which one of the array doesn't matter for names
        full.push(0);
    }
    full.extend_from_slice(path);
    let chain = api.item_chain(&full)?;
    let names: Vec<String> = chain
        .iter()
        .skip(1)
        .map(|(item, index)| match index {
            Some(index) => format!("{}[{index}]", item.ident),
            None => item.ident.clone(),
        })
        .collect();
    let (item, index) = chain.last()?;
    let whole_array = item.is_array() && index.is_none();
    let kind = (!whole_array).then(|| item.kind.clone());
    Some((names.join("."), kind))
}

/// `#3.0` for a path without names.
fn numbers(path: &[u32]) -> String {
    let shown = path.iter().take(PATH_MAX).map(u32::to_string);
    let mut text = format!("#{}", shown.collect::<Vec<_>>().join("."));
    if path.len() > PATH_MAX {
        text.push_str("..");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_without_an_api() {
        let names = Names::default();
        assert_eq!(names.group(0), None);
        assert_eq!(names.sync_point(0), None);
        let item = names.group_item(FIRST_GROUP, &[3, 0]);
        assert_eq!((item.role, item.name), (None, Some("#3.0".to_owned())));
        let item = names.trait_item(u32::MAX, &[1]);
        assert_eq!(item.role, Some(format!("trait {}", u32::MAX)));
    }

    #[test]
    fn the_ledger_names_traits() {
        let gid = ww_chorus::discovery::BUS_NODE_GID.id.0;
        let item = Names::default().trait_item(gid, &[0]);
        assert_eq!(item.role.as_deref(), Some("BusNode"));
    }

    #[test]
    fn a_long_path_is_cut() {
        let item = Names::default().trait_item(1, &[7; 10_000]);
        let name = item.name.expect("every item has a name here");
        assert!(name.ends_with("7.."), "{name}");
        assert!(name.len() < 40, "{name}");
    }
}
