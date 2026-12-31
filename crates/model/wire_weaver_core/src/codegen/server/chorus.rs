//! `CHORUS`, the table of a server that is a node of a Chorus bus (CBUS-3, `chorus = robot_bus_api::Robot`): where the
//! bus API's roles are in the server's own API, its groups, and the staged properties each sync point commits.
//! `ww_chorus::Node` turns a bus request into one the server's dispatcher takes, with nothing else generated for it.
//! `CHORUS_SCHEDULE`, only of a bus with a `schedule!`, is its table of slots (CBUS-23), and each `SLOT_<PROPERTY>` a
//! property of the server that is in it.

use std::collections::HashSet;

use proc_macro2::{Ident, Span, TokenStream};
use quote::quote;
use ww_self::bus_schedule::{BusPlan, BusPlanItem};
use ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, BusApiOwned, Multiplicity,
    PropertyAccess, TypeOwned,
};

use crate::codegen::CodegenBundle;
use crate::codegen::omit::{Omission, Omissions};
use crate::codegen::server::lock::{Change, change_of, is_update};
use crate::codegen::ty_def::{TyPos, ty_def};

/// A role of the bus API that the server serves.
struct Served<'a> {
    /// Resource id of its `ww_impl!` item in the bus API's root, which groups and sync points name it by.
    role: u32,
    gid: u32,
    /// Where the trait is in the server's API.
    path: Vec<u32>,
    /// The names of the items on `path`.
    names: Vec<String>,
    level: &'a ApiLevelOwned,
    /// `#[cfg(..)]`s of `omit_if`s on the way to it.
    cfg_attrs: TokenStream,
}

/// `CHORUS` and one `CHORUS_<GROUP>` per `group!`, for the server's `impl` block; an error when the server can't be
/// a node of `bus`.
pub(crate) fn chorus_items(
    api_bundle: &CodegenBundle,
    bus: &ApiBundleOwned,
    omissions: &Omissions,
) -> Result<TokenStream, String> {
    let bus_name = &bus.root.trait_name;
    let Some(bus_api) = &bus.bus else {
        return Err(format!("chorus: `{bus_name}` is not a #[chorus_bus]"));
    };
    let served = served_roles(api_bundle, bus, omissions)?;
    if served.is_empty() {
        return Err(format!(
            "chorus: the API has no role of the bus `{bus_name}`, outside arrays: add `ww_impl!(name: Trait)` of one"
        ));
    }
    let roles = served
        .iter()
        .map(|s| role(api_bundle, s))
        .collect::<Result<Vec<_>, _>>()?;
    let (groups, group_consts) = groups(bus, bus_api)?;
    let sync_points = sync_points(api_bundle, bus_api, omissions, &served)?;
    let schedule = schedule(api_bundle, bus, bus_api, omissions, &served)?;
    let doc = format!(
        "What this server serves of the bus `{bus_name}` (CBUS-3), for `ww_chorus::Node::new`."
    );
    Ok(quote! {
        #[doc = #doc]
        #[allow(dead_code)]
        pub const CHORUS: &'static ww_chorus::Table = &ww_chorus::Table {
            roles: &[#(#roles),*],
            groups: &[#(#groups),*],
            sync_points: &[#(#sync_points),*],
        };

        #(#group_consts)*

        #schedule
    })
}

/// `CHORUS_SCHEDULE`, nothing for a bus without a schedule. The compiler computes the slots, from the same plan on
/// every node.
fn schedule(
    api_bundle: &CodegenBundle,
    bus: &ApiBundleOwned,
    bus_api: &BusApiOwned,
    omissions: &Omissions,
    served: &[Served<'_>],
) -> Result<TokenStream, String> {
    let Some(schedule) = &bus_api.schedule else {
        return Ok(quote! {});
    };
    let refused = |e: anyhow::Error| format!("chorus: schedule `{}`: {e:#}", schedule.ident);
    let mut types = bus.clone();
    ww_self::generics::prepare(&mut types).map_err(refused)?;
    let Some(plan) = BusPlan::new(&types, &bus.root.items, bus_api).map_err(refused)? else {
        return Ok(quote! {});
    };
    plan.check().map_err(refused)?;
    let (every, nominal) = (plan.every.get(), plan.at_least.nominal.get());
    let data = match plan.at_least.data {
        Some(data) => {
            let data = data.get();
            quote! { ::core::option::Option::Some(schedule::BitRate::new(#data)) }
        }
        None => quote! { ::core::option::Option::None },
    };
    let items = plan.items.iter().map(scheduled_item);
    let checks = plan
        .items
        .iter()
        .map(|item| size_check(api_bundle, omissions, served, item))
        .collect::<Result<Vec<_>, _>>()?;
    let slot_items = slot_items(api_bundle, omissions, served, &plan)?;
    let doc = match schedule.docs.trim() {
        "" => format!("The bus's `{}` schedule (CBUS-23).", schedule.ident),
        docs => docs.to_string(),
    };
    Ok(quote! {
        #[doc = #doc]
        #[allow(dead_code)]
        pub const CHORUS_SCHEDULE: &'static ww_chorus::schedule::ScheduleTable<'static> = {
            use ww_chorus::schedule;
            const PLAN: schedule::Plan<'static> = schedule::Plan {
                every: schedule::Micros::new(#every),
                at_least: schedule::BitRates {
                    nominal: schedule::BitRate::new(#nominal),
                    data: #data,
                },
                items: &[#(#items),*],
            };
            const SLOTS: [schedule::Slot; PLAN.slots_len()] = PLAN.slots();
            const TABLE: schedule::ScheduleTable<'static> = PLAN.table(&SLOTS);
            #(#checks)*
            &TABLE
        };

        #(#slot_items)*
    })
}

/// `SLOT_<PROPERTY>` for each property of the server that is in the schedule, once when several groups publish it.
/// Nothing else has one, so a `Slot` of a firmware for another property doesn't compile.
fn slot_items(
    api_bundle: &CodegenBundle,
    omissions: &Omissions,
    served: &[Served<'_>],
    plan: &BusPlan,
) -> Result<Vec<TokenStream>, String> {
    let (mut items, mut seen) = (vec![], HashSet::new());
    for (index, scheduled) in plan.items.iter().enumerate() {
        let path: Vec<u32> = scheduled.path.iter().map(|id| id.0).collect();
        let gid = scheduled.trait_gid.id.0;
        let Some(role) = served.iter().find(|s| s.gid == gid) else {
            continue;
        };
        if !seen.insert((gid, path.clone())) {
            continue;
        }
        let Some(cfg_attrs) = cfg_attrs_of(api_bundle, omissions, role, &path)? else {
            continue;
        };
        let item = item_at(api_bundle, role.level, &path)?;
        let Some(ApiItemKindOwned::Property { ty, .. }) = item.map(|item| &item.kind) else {
            continue;
        };
        let of_ty = |e: anyhow::Error| format!("`{}`: {e}", scheduled.name);
        if api_bundle.is_lifetime(ty).map_err(of_ty)? {
            continue;
        }
        let ty = ty_def(api_bundle, ty, false, TyPos::Static).map_err(of_ty)?;
        let names = [role.names.clone(), names_at(api_bundle, role.level, &path)?].concat();
        let name = Ident::new(
            &format!("SLOT_{}", names.join("_").to_uppercase()),
            Span::call_site(),
        );
        let doc = format!(
            "`{}` in the bus's schedule (CBUS-23): what a `ww_device::can::schedule::Slot` is made from.",
            names.join(".")
        );
        items.push(quote! {
            #[doc = #doc]
            #cfg_attrs
            #[allow(dead_code)]
            pub const #name: ww_chorus::schedule::SlotItem<#ty> =
                ww_chorus::schedule::SlotItem::new(Self::CHORUS_SCHEDULE, #index);
        });
    }
    Ok(items)
}

/// The names of the items on `path` under `level`.
fn names_at(
    api_bundle: &CodegenBundle,
    level: &ApiLevelOwned,
    path: &[u32],
) -> Result<Vec<String>, String> {
    let mut names = vec![];
    for len in 1..=path.len() {
        let item = item_at(api_bundle, level, &path[..len])?;
        names.extend(item.map(|item| item.ident.clone()));
    }
    Ok(names)
}

fn scheduled_item(item: &BusPlanItem) -> TokenStream {
    let gid = gid(item.trait_gid.id.0);
    let path = item.path.iter().map(|id| id.0);
    let (message_len, keep) = (item.message_len.get(), item.keep);
    let (first_group, groups, members) = (item.first_group.get(), item.groups, item.members);
    quote! {
        schedule::ScheduledItem {
            trait_gid: #gid,
            path: &[#(schedule::ResourceId(#path)),*],
            message_len: schedule::Bytes::new(#message_len),
            keep: #keep,
            first_group: schedule::GroupIndex::new(#first_group),
            groups: #groups,
            members: #members,
        }
    }
}

/// A check by the compiler that a value the server publishes in a slot is as long as the model of its type says.
/// Nothing for an item of a role the server doesn't serve, or that it leaves out.
fn size_check(
    api_bundle: &CodegenBundle,
    omissions: &Omissions,
    served: &[Served<'_>],
    scheduled: &BusPlanItem,
) -> Result<TokenStream, String> {
    let none = Ok(quote! {});
    let Some(role) = served.iter().find(|s| s.gid == scheduled.trait_gid.id.0) else {
        return none;
    };
    let path: Vec<u32> = scheduled.path.iter().map(|id| id.0).collect();
    let Some(cfg_attrs) = cfg_attrs_of(api_bundle, omissions, role, &path)? else {
        return none;
    };
    let item = item_at(api_bundle, role.level, &path)?;
    let Some(ApiItemKindOwned::Property { ty, .. }) = item.map(|item| &item.kind) else {
        return Err(format!(
            "chorus: `{}` is in the schedule, but `{}` of this API doesn't have it",
            scheduled.name, role.level.trait_name
        ));
    };
    let size = each_size(api_bundle, ty).map_err(|e| format!("`{}`: {e}", scheduled.name))?;
    let len = scheduled.value_len.get();
    let message = format!(
        "a value of `{}` is longer or shorter than its slot was made for",
        scheduled.name
    );
    // 0 is a type that `each_size` gives no size, for its padding
    Ok(quote! {
        #cfg_attrs
        const _: () = {
            let size = #size;
            assert!(size == 0 || size as u32 == #len, #message);
        };
    })
}

/// The bus's roles found in the server's API, outside arrays; the first one of a trait that is there twice, as for
/// global paths.
fn served_roles<'a>(
    api_bundle: &'a CodegenBundle,
    bus: &ApiBundleOwned,
    omissions: &Omissions,
) -> Result<Vec<Served<'a>>, String> {
    let mut served = vec![];
    for item in &bus.root.items {
        if !matches!(item.kind, ApiItemKindOwned::Trait { .. }) {
            continue;
        }
        let level = item.get_as_level(bus).map_err(|e| e.to_string())?;
        let Some(gid) = level.compact_id.map(|id| id.0) else {
            continue;
        };
        let at = (vec![], vec![], quote! {});
        let found = find(api_bundle, omissions, &api_bundle.root, gid, at)?;
        let Some(((path, names, cfg_attrs), found)) = found else {
            continue;
        };
        let version = |idx, crates: &ApiBundleOwned| {
            let version = &crates
                .crate_version(idx)
                .map_err(|e| e.to_string())?
                .version;
            Ok::<_, String>((version.major.0, version.minor.0))
        };
        let (on_bus, here) = (
            version(level.crate_idx.0, bus)?,
            version(found.crate_idx.0, api_bundle)?,
        );
        if on_bus.0 != here.0 || on_bus.0 == 0 && on_bus.1 != here.1 {
            return Err(format!(
                "chorus: role `{}` is `{}` {}.{} on the bus and {}.{} in this API: take both from one version",
                item.ident, level.trait_name, on_bus.0, on_bus.1, here.0, here.1
            ));
        }
        served.push(Served {
            role: item.id.0,
            gid,
            path,
            names,
            level: found,
            cfg_attrs,
        });
    }
    Ok(served)
}

/// Path of the level, item names to it, and the `#[cfg(..)]`s on the way.
type At = (Vec<u32>, Vec<String>, TokenStream);

type Found<'a> = Option<(At, &'a ApiLevelOwned)>;

/// The trait with the `ww_global` id `gid` at or under `level`.
fn find<'a>(
    api_bundle: &'a CodegenBundle,
    omissions: &Omissions,
    level: &'a ApiLevelOwned,
    gid: u32,
    (path, names, cfg_attrs): At,
) -> Result<Found<'a>, String> {
    if level.compact_id.is_some_and(|id| id.0 == gid) {
        return Ok(Some(((path, names, cfg_attrs), level)));
    }
    let omitted = omissions.level(&names);
    for item in &level.items {
        let Some(child) = flat_level(api_bundle, item)? else {
            continue;
        };
        let mut cfg_attrs = cfg_attrs.clone();
        match omitted.get(&item.id.0) {
            Some(Omission::Always) => continue,
            Some(Omission::When(cfg)) => cfg_attrs.extend(quote! { #[cfg(not(#cfg))] }),
            None => {}
        }
        let (mut path, mut names) = (path.clone(), names.clone());
        path.push(item.id.0);
        names.push(item.ident.clone());
        let found = find(api_bundle, omissions, child, gid, (path, names, cfg_attrs))?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

/// The trait of a `ww_impl!` item that is not an array.
fn flat_level<'a>(
    api_bundle: &'a CodegenBundle,
    item: &'a ApiItemOwned,
) -> Result<Option<&'a ApiLevelOwned>, String> {
    if !matches!(item.kind, ApiItemKindOwned::Trait { .. })
        || !matches!(item.multiplicity, Multiplicity::Flat)
    {
        return Ok(None);
    }
    item.get_as_level(api_bundle)
        .map(Some)
        .map_err(|e| format!("`{}`: {e}", item.ident))
}

/// `&[ResourceIndex::new(UNib32(0)), ..]`
fn path_ref(path: &[u32]) -> TokenStream {
    quote! { &[#(ResourceIndex::new(UNib32(#path))),*] }
}

fn gid(id: u32) -> TokenStream {
    quote! { wire_weaver::ww_version::GlobalTypeId::new(#id) }
}

fn role(api_bundle: &CodegenBundle, served: &Served<'_>) -> Result<TokenStream, String> {
    let mut each = vec![];
    each_items(api_bundle, served.level, &mut vec![], &mut each)?;
    let mut lasting = vec![];
    lasting_items(api_bundle, served.level, false, &mut vec![], &mut lasting)?;
    let (gid, base, cfg_attrs) = (gid(served.gid), path_ref(&served.path), &served.cfg_attrs);
    Ok(quote! {
        #cfg_attrs
        ww_chorus::Role {
            gid: #gid,
            base: #base,
            each: &[#(#each),*],
            lasting: &[#(#lasting),*],
        }
    })
}

/// The items of a role that are known to leave a lasting change (CBUS-26). One without an effect isn't among them: an
/// open node takes it as before, a locked one refuses it behind the dispatcher.
fn lasting_items(
    api_bundle: &CodegenBundle,
    level: &ApiLevelOwned,
    in_update: bool,
    path: &mut Vec<TokenStream>,
    out: &mut Vec<TokenStream>,
) -> Result<(), String> {
    let in_update = in_update || is_update(api_bundle, level);
    for item in &level.items {
        let id = item.id.0;
        let above = path.len();
        path.push(quote! { ww_chorus::Step::Item(#id) });
        if matches!(item.kind, ApiItemKindOwned::Trait { .. }) {
            if !matches!(item.multiplicity, Multiplicity::Flat) {
                path.push(quote! { ww_chorus::Step::Element });
            }
            let child = item
                .get_as_level(api_bundle)
                .map_err(|e| format!("`{}`: {e}", item.ident))?;
            lasting_items(api_bundle, child, in_update, path, out)?;
        } else if change_of(item, in_update) == Change::Lasting {
            out.push(quote! { &[#(#path),*] });
        }
        path.truncate(above);
    }
    Ok(())
}

/// The properties of a role that someone writes, with the size of their values as the compiler knows it. A type with a
/// lifetime has no fixed size; it isn't named, as an API crate built with `std` may have only its owned form.
fn each_items(
    api_bundle: &CodegenBundle,
    level: &ApiLevelOwned,
    path: &mut Vec<u32>,
    out: &mut Vec<TokenStream>,
) -> Result<(), String> {
    for item in &level.items {
        path.push(item.id.0);
        if let Some(child) = flat_level(api_bundle, item)? {
            each_items(api_bundle, child, path, out)?;
        }
        if let ApiItemKindOwned::Property { ty, access, .. } = &item.kind
            && matches!(item.multiplicity, Multiplicity::Flat)
            && matches!(
                access,
                PropertyAccess::ReadWrite { .. } | PropertyAccess::WriteOnly
            )
        {
            let size = each_size(api_bundle, ty).map_err(|e| format!("`{}`: {e}", item.ident))?;
            let path = path_ref(path);
            out.push(quote! { ww_chorus::EachItem { path: #path, size: #size } });
        }
        path.pop();
    }
    Ok(())
}

fn each_size(api_bundle: &CodegenBundle, ty: &TypeOwned) -> anyhow::Result<TokenStream> {
    if api_bundle.is_lifetime(ty)? {
        return Ok(quote! { 0 });
    }
    // a type without a lifetime has one name in servers with and without `no_alloc`
    let ty = ty_def(api_bundle, ty, false, TyPos::Static)?;
    Ok(quote! { ww_chorus::each_size::<#ty>() })
}

/// The entry of every group id, and a const naming the ids of each `group!`.
fn groups(
    bus: &ApiBundleOwned,
    bus_api: &BusApiOwned,
) -> Result<(Vec<TokenStream>, Vec<TokenStream>), String> {
    let (mut entries, mut consts) = (vec![], vec![]);
    for (group, first) in bus_api.groups.iter().zip(bus_api.first_group_ids()) {
        let role = bus.root.items.iter().find(|item| item.id == group.role);
        let level = role
            .ok_or_else(|| format!("chorus: group `{}` has no role", group.ident))?
            .get_as_level(bus)
            .map_err(|e| e.to_string())?;
        let id = level.compact_id.map_or(0, |id| id.0);
        let too_many = |_| format!("chorus: group `{}` is too big", group.ident);
        let members = u8::try_from(group.members.0).map_err(too_many)?;
        let first = u8::try_from(first).map_err(too_many)?;
        let count = u8::try_from(group.count.0).map_err(too_many)?;
        let gid = gid(id);
        for _ in 0..count {
            entries.push(quote! { ww_chorus::GroupRole { gid: #gid, members: #members } });
        }
        let name = Ident::new(
            &format!("CHORUS_{}", group.ident.to_uppercase()),
            Span::call_site(),
        );
        let doc = match group.docs.trim() {
            "" => format!("The bus's `{}` group.", group.ident),
            docs => docs.to_string(),
        };
        consts.push(quote! {
            #[doc = #doc]
            #[allow(dead_code)]
            pub const #name: ww_chorus::Groups = ww_chorus::Groups {
                first: ww_chorus::GroupId(#first),
                count: #count,
            };
        });
    }
    Ok((entries, consts))
}

/// The absolute paths each sync point commits, without those of items the server leaves out.
fn sync_points(
    api_bundle: &CodegenBundle,
    bus_api: &BusApiOwned,
    omissions: &Omissions,
    served: &[Served<'_>],
) -> Result<Vec<TokenStream>, String> {
    let point = |point: &ww_self::BusSyncPointOwned| {
        let mut commits = vec![];
        for item in &point.staged {
            let Some(role) = served.iter().find(|s| s.role == item.role.0) else {
                continue;
            };
            let inside: Vec<u32> = item.path.iter().map(|id| id.0).collect();
            if !is_staged(api_bundle, role.level, &inside)? {
                return Err(format!(
                    "chorus: sync point `{}` stages an item that `{}` of this API doesn't have",
                    point.ident, role.level.trait_name
                ));
            }
            let Some(cfg_attrs) = cfg_attrs_of(api_bundle, omissions, role, &inside)? else {
                continue;
            };
            let path = path_ref(&[role.path.as_slice(), &inside].concat());
            commits.push(quote! { #cfg_attrs #path });
        }
        Ok(quote! { &[#(#commits),*] })
    };
    bus_api.sync_points.iter().map(point).collect()
}

/// The `#[cfg(..)]`s of the item at `path` in `role`, `None` when the server always leaves it out.
fn cfg_attrs_of(
    api_bundle: &CodegenBundle,
    omissions: &Omissions,
    role: &Served<'_>,
    path: &[u32],
) -> Result<Option<TokenStream>, String> {
    let (mut names, mut cfg_attrs) = (role.names.clone(), role.cfg_attrs.clone());
    let mut level = Some(role.level);
    for id in path {
        match omissions.level(&names).get(id) {
            Some(Omission::Always) => return Ok(None),
            Some(Omission::When(cfg)) => cfg_attrs.extend(quote! { #[cfg(not(#cfg))] }),
            None => {}
        }
        let item = level.and_then(|level| level.items.iter().find(|item| item.id.0 == *id));
        let Some(item) = item else {
            break;
        };
        names.push(item.ident.clone());
        level = flat_level(api_bundle, item)?;
    }
    Ok(Some(cfg_attrs))
}

/// `path` leads to a `#[staged]` property of `level`.
fn is_staged(
    api_bundle: &CodegenBundle,
    level: &ApiLevelOwned,
    path: &[u32],
) -> Result<bool, String> {
    Ok(item_at(api_bundle, level, path)?.is_some_and(ApiItemOwned::is_staged))
}

/// The item at `path` under `level`, outside arrays.
fn item_at<'a>(
    api_bundle: &'a CodegenBundle,
    level: &'a ApiLevelOwned,
    path: &[u32],
) -> Result<Option<&'a ApiItemOwned>, String> {
    let [id, rest @ ..] = path else {
        return Ok(None);
    };
    let Some(item) = level.items.iter().find(|item| item.id.0 == *id) else {
        return Ok(None);
    };
    if rest.is_empty() {
        return Ok(Some(item));
    }
    match flat_level(api_bundle, item)? {
        Some(child) => item_at(api_bundle, child, rest),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::chorus_items;
    use crate::codegen::CodegenBundle;
    use crate::codegen::omit::{Omissions, Omit};
    use crate::transform::CratePaths;
    use ww_self::{
        ApiBundleOwned, ApiItemKindOwned, ApiLevelLocationOwned, OptionalOwned, TypeOwned,
    };

    fn load(api_crate: &str, root: &str) -> ApiBundleOwned {
        let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests");
        crate::load(&tests.join(api_crate), Some(root.into()), false).expect("a test API loads")
    }

    /// The code of a server of `api` on `bus`, or what it is refused with.
    fn items(api: &ApiBundleOwned, bus: &ApiBundleOwned) -> Result<String, String> {
        let crate_paths = CratePaths::default();
        let api = CodegenBundle::new(api, &crate_paths);
        chorus_items(&api, bus, &Omissions::default()).map(|items| items.to_string())
    }

    #[test]
    fn a_server_that_cant_be_a_node_says_why() {
        let joint_board = load("chorus_node_api", "joint_board::JointBoard");
        let other = load("properties_api", "Properties");
        let bus = load("chorus_bus_api", "Robot");
        let cases = [
            (&joint_board, &other, "is not a #[chorus_bus]"),
            (&other, &bus, "no role of the bus `Robot`"),
        ];
        for (api, bus, why) in cases {
            let refused = items(api, bus).expect_err(why);
            assert!(refused.contains(why), "{why}: {refused}");
        }
    }

    #[test]
    fn a_role_from_another_version_is_refused() {
        let joint_board = load("chorus_node_api", "joint_board::JointBoard");
        let mut bus = load("chorus_bus_api", "Robot");
        for version in &mut bus.ext_crates {
            version.version.minor.0 += 1;
        }
        let refused = items(&joint_board, &bus).expect_err("another version");
        assert!(refused.contains("take both from one version"), "{refused}");
    }

    #[test]
    fn a_sync_point_commits_nothing_the_server_leaves_out() {
        let mut joint_board = load("chorus_node_api", "joint_board::JointBoard");
        let bus = load("chorus_bus_api", "Robot");
        for location in &mut joint_board.traits {
            let ApiLevelLocationOwned::InLine { level, .. } = location else {
                continue;
            };
            for item in &mut level.items {
                item.optional = Some(OptionalOwned { group: None });
            }
        }
        let commits = |omit: &[Omit]| {
            let omissions = Omissions::resolve(&joint_board, omit).expect("optional items");
            let crate_paths = CratePaths::default();
            let api = CodegenBundle::new(&joint_board, &crate_paths);
            let items = chorus_items(&api, &bus, &omissions).expect("a node");
            let items = items.to_string().replace([' ', '\n'], "");
            let (_, points) = items.split_once("sync_points:").expect("sync points");
            let conditions = points.matches("cfg(not(feature=\"slim\"))").count();
            (points.matches("&[ResourceIndex").count(), conditions)
        };
        assert_eq!(commits(&[]), (2, 0));
        // the property itself, then the trait it is in
        for left_out in ["joint.limits.max", "joint.limits"] {
            assert_eq!(commits(&[Omit::always(left_out)]), (1, 0), "{left_out}");
            let when = Omit::when("feature = \"slim\"", left_out);
            assert_eq!(commits(&[when]), (2, 1), "{left_out}");
        }
    }

    /// CBUS-26: the table names the items that leave a lasting change, so that a node ignores one without a reply.
    #[test]
    fn a_role_names_its_lasting_items() {
        let mut joint_board = load("chorus_node_api", "joint_board::JointBoard");
        let bus = load("chorus_bus_api", "Robot");
        let lasting = |api: &ApiBundleOwned| {
            let code = items(api, &bus).expect("a node");
            let code = code
                .replace([' ', '\n'], "")
                .replace("ww_chorus::Step::", "");
            let (_, lasting) = code.split_once("lasting:").expect("the lasting items");
            let (lasting, _) = lasting.split_once("],}").expect("the end of the role");
            lasting.to_owned()
        };
        assert_eq!(lasting(&joint_board), "&[");
        for location in &mut joint_board.traits {
            let ApiLevelLocationOwned::InLine { level, .. } = location else {
                continue;
            };
            for item in &mut level.items {
                if ["freeze", "max"].contains(&item.ident.as_str()) {
                    item.meta.as_mut().expect("effects").effects = ww_self::Effects::PERSIST;
                }
            }
        }
        // `freeze`, the third item of a joint, and `limits.max`, the first one of the fourth
        let expected = "&[&[Item(2u32)],&[Item(3u32),Item(0u32)]";
        assert_eq!(lasting(&joint_board), expected);
    }

    #[test]
    fn only_a_bus_with_a_schedule_has_its_table() {
        let joint_board = load("chorus_node_api", "joint_board::JointBoard");
        let mut bus = load("chorus_bus_api", "Robot");
        let of_bus = |bus: &ApiBundleOwned| items(&joint_board, bus).expect("a node");
        let with = of_bus(&bus);
        assert_eq!(with.matches("const CHORUS_SCHEDULE").count(), 1);
        // the angle of the legs and that of the spine: the joint board checks the length of both
        assert_eq!(with.matches("ScheduledItem {").count(), 2);
        assert_eq!(with.matches("its slot was made for").count(), 2);
        // both groups publish the same property of this board
        assert_eq!(with.matches("const SLOT_").count(), 1);
        assert!(with.contains("const SLOT_JOINT_ANGLE"), "{with}");
        bus.bus.as_mut().expect("a bus API").schedule = None;
        let without = of_bus(&bus);
        assert!(!without.contains("schedule"), "{without}");
        assert!(!without.contains("SCHEDULE"), "{without}");
        assert!(!without.contains("SLOT_"), "{without}");
    }

    #[test]
    fn a_property_the_server_leaves_out_has_no_slot() {
        let mut joint_board = load("chorus_node_api", "joint_board::JointBoard");
        let bus = load("chorus_bus_api", "Robot");
        for location in &mut joint_board.traits {
            let ApiLevelLocationOwned::InLine { level, .. } = location else {
                continue;
            };
            for item in &mut level.items {
                item.optional = Some(OptionalOwned { group: None });
            }
        }
        let slots = |omit: &[Omit]| {
            let omissions = Omissions::resolve(&joint_board, omit).expect("optional items");
            let crate_paths = CratePaths::default();
            let api = CodegenBundle::new(&joint_board, &crate_paths);
            let items = chorus_items(&api, &bus, &omissions).expect("a node");
            let items = items.to_string().replace([' ', '\n'], "");
            let (_, slots) = items.split_once("&TABLE};").expect("a table");
            let conditions = slots.matches("cfg(not(feature=\"slim\"))").count();
            (slots.matches("constSLOT_").count(), conditions)
        };
        assert_eq!(slots(&[]), (1, 0));
        assert_eq!(slots(&[Omit::always("joint.angle")]), (0, 0));
        let when = Omit::when("feature = \"slim\"", "joint.angle");
        assert_eq!(slots(&[when]), (1, 1));
    }

    #[test]
    fn a_value_with_a_lifetime_has_no_size_in_the_table() {
        let mut joint_board = load("chorus_node_api", "joint_board::JointBoard");
        let mut bus = load("chorus_bus_api", "Robot");
        // its table names sizes too
        bus.bus.as_mut().expect("a bus API").schedule = None;
        let sizes = |api: &ApiBundleOwned| {
            let items = items(api, &bus).expect("a node");
            let none = items.matches("size : 0").count();
            (items.matches("each_size").count(), none)
        };
        assert_eq!(sizes(&joint_board), (2, 0));
        for location in &mut joint_board.traits {
            let ApiLevelLocationOwned::InLine { level, .. } = location else {
                continue;
            };
            for item in &mut level.items {
                if let ApiItemKindOwned::Property { ty, .. } = &mut item.kind {
                    *ty = TypeOwned::String;
                }
            }
        }
        assert_eq!(sizes(&joint_board), (0, 2));
    }
}
