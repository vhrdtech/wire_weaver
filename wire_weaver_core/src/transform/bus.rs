//! `#[chorus_bus]` (CBUS-1): an API root that is a Chorus bus API. Its `ww_impl!` items are the roles, each a trait
//! with a `ww_global` id, which is how the bus names it. Beside them, `group!(leg[4]: Joint, members = 3)` declares
//! groups of nodes serving a role, `sync!(step: joint.torque)` the sync points with their staged items and
//! `liveliness!(joint, within = 20 ms)` how often a role's nodes publish; none takes a resource id, all go into
//! [ApiBundleOwned::bus](ww_self::ApiBundleOwned::bus).

use super::{crate_walker::CrateContext, util::collect_docs};
use anyhow::{Context, Result, anyhow};
use exact_units::Micros;
use proc_macro2::{Ident, TokenStream};
use shrink_wrap::UNib32;
use std::collections::HashSet;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Attribute, ItemTrait, LitInt, Token, TraitItem, parse2};
use ww_self::bus::BUS_GROUPS_MAX;
use ww_self::{
    ApiItemKindOwned, ApiItemOwned, ApiLevelLocationOwned, ApiLevelOwned, BusApiOwned,
    BusGroupOwned, BusLivelinessOwned, BusStagedItemOwned, BusSyncPointOwned, Multiplicity,
    PropertyAccess,
};

/// The attribute of a bus API root.
pub(crate) const BUS_ROOT_ATTR: &str = "chorus_bus";

/// An attribute that makes a trait an API root: `#[ww_api_root]` or `#[chorus_bus]`.
pub(crate) fn is_root_attr(attr: &Attribute) -> bool {
    attr.path().is_ident("ww_api_root") || attr.path().is_ident(BUS_ROOT_ATTR)
}

/// The trait is a bus API root.
pub(crate) fn is_bus_root(item_trait: &ItemTrait) -> bool {
    item_trait
        .attrs
        .iter()
        .any(|a| a.path().is_ident(BUS_ROOT_ATTR))
}

/// A macro item of a bus API root that is no resource: `group!`, `sync!` or `liveliness!`.
pub(crate) fn is_bus_item(kind: &str) -> bool {
    matches!(kind, "group" | "sync" | "liveliness")
}

/// Arguments of `group!(spine: Joint, members = 2)` and `group!(leg[4]: Joint, members = 3)`.
struct GroupMacroArgs {
    name: Ident,
    count: Option<LitInt>,
    role: Ident,
    members: LitInt,
}

impl Parse for GroupMacroArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name = input.parse()?;
        let count = if input.peek(syn::token::Bracket) {
            let content;
            syn::bracketed!(content in input);
            Some(content.parse()?)
        } else {
            None
        };
        let _colon: Token![:] = input.parse()?;
        let role = input.parse()?;
        let _comma: Token![,] = input.parse()?;
        let key: Ident = input.parse()?;
        if key != "members" {
            return Err(syn::Error::new(key.span(), "expected `members = N`"));
        }
        let _eq: Token![=] = input.parse()?;
        let members = input.parse()?;
        let _trailing: Option<Token![,]> = input.parse()?;
        if !input.is_empty() {
            return Err(input.error("expected group!(name: Trait, members = N) or group!(name[count]: Trait, members = N)"));
        }
        Ok(GroupMacroArgs {
            name,
            count,
            role,
            members,
        })
    }
}

/// Arguments of `sync!(step: joint.torque, joint.limits.max)`, or `sync!(tick)` with no staged items.
struct SyncMacroArgs {
    name: Ident,
    staged: Vec<Vec<Ident>>,
}

impl Parse for SyncMacroArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name = input.parse()?;
        let mut staged = vec![];
        if input.peek(Token![:]) {
            let _colon: Token![:] = input.parse()?;
            let paths =
                Punctuated::<Punctuated<Ident, Token![.]>, Token![,]>::parse_terminated_with(
                    input,
                    Punctuated::parse_separated_nonempty,
                )?;
            staged = paths
                .into_iter()
                .map(|path| path.into_iter().collect())
                .collect();
        }
        if !input.is_empty() {
            return Err(input.error("expected sync!(name) or sync!(name: role.item, ..)"));
        }
        Ok(SyncMacroArgs { name, staged })
    }
}

/// Arguments of `liveliness!(joint, within = 20 ms)`.
struct LivelinessMacroArgs {
    role: Ident,
    within: Micros<u32>,
}

impl Parse for LivelinessMacroArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let role = input.parse()?;
        let _comma: Token![,] = input.parse()?;
        let key: Ident = input.parse()?;
        if key != "within" {
            return Err(syn::Error::new(key.span(), "expected `within = 20 ms`"));
        }
        let _eq: Token![=] = input.parse()?;
        let number: LitInt = input.parse()?;
        // `20 ms` is a number and a name, `20ms` one number with a suffix
        let unit = match number.suffix() {
            "" => input.parse::<Ident>()?.to_string(),
            suffix => suffix.to_owned(),
        };
        let _trailing: Option<Token![,]> = input.parse()?;
        if !input.is_empty() {
            return Err(input.error("expected liveliness!(role, within = 20 ms)"));
        }
        let in_micros = match unit.as_str() {
            "us" => 1,
            "ms" => 1_000,
            "s" => 1_000_000,
            _ => {
                let message = format!("`{unit}` is no unit of a period: us, ms or s");
                return Err(syn::Error::new(number.span(), message));
            }
        };
        let within = number.base10_parse::<u32>()?.checked_mul(in_micros);
        match within {
            Some(0) => Err(syn::Error::new(number.span(), "a period is longer than 0")),
            Some(within) => Ok(LivelinessMacroArgs {
                role,
                within: Micros::new(within),
            }),
            None => Err(syn::Error::new(number.span(), "a period is 4294 s at most")),
        }
    }
}

/// A role of the bus root: its `ww_impl!` item and its trait.
struct Role<'a> {
    item: &'a ApiItemOwned,
    level: &'a ApiLevelOwned,
}

/// The bus API of `item_trait` when it is a `#[chorus_bus]` root, else `None`. `items` are the root trait's own
/// items as converted, `traits` the bundle's traits they point at.
pub(crate) fn convert_bus(
    item_trait: &ItemTrait,
    items: &[ApiItemOwned],
    traits: &[ApiLevelLocationOwned],
    cx: &CrateContext,
) -> Result<Option<BusApiOwned>> {
    if !is_bus_root(item_trait) {
        return Ok(None);
    }
    let bus_err = |msg: String| {
        Err(anyhow!("#[chorus_bus] {}: {msg}", item_trait.ident)).context(cx.err_context())
    };
    let mut roles = vec![];
    for item in items {
        let ApiItemKindOwned::Trait { trait_idx, .. } = &item.kind else {
            continue;
        };
        let Some(ApiLevelLocationOwned::InLine { level, .. }) = traits.get(trait_idx.0 as usize)
        else {
            return bus_err(format!("the trait of role `{}` is not loaded", item.ident));
        };
        if !matches!(item.multiplicity, Multiplicity::Flat) {
            return bus_err(format!(
                "role `{}` is an array: a node serves a role once, groups make the arrays",
                item.ident
            ));
        }
        if level.compact_id.is_none() {
            return bus_err(format!(
                "role `{}`: trait `{}` has no `ww_global` id, which is how a bus names a role (claim one in the \
                 ww_global ledger)",
                item.ident, level.trait_name
            ));
        }
        if let Some(other) = roles
            .iter()
            .find(|r: &&Role| r.level.compact_id == level.compact_id)
        {
            return bus_err(format!(
                "roles `{}` and `{}` are the same trait `{}`: the bus names a role by its trait",
                other.item.ident, item.ident, level.trait_name
            ));
        }
        roles.push(Role { item, level });
    }

    let mut bus = BusApiOwned {
        groups: vec![],
        sync_points: vec![],
        liveliness: None,
    };
    let mut names = HashSet::new();
    for trait_item in &item_trait.items {
        let TraitItem::Macro(item_macro) = trait_item else {
            continue;
        };
        let Some(kind) = item_macro.mac.path.get_ident().map(|i| i.to_string()) else {
            continue;
        };
        let docs = collect_docs(&item_macro.attrs).join("\n");
        let tokens = item_macro.mac.tokens.clone();
        match kind.as_str() {
            "group" => {
                let args: GroupMacroArgs = parse2(tokens)
                    .context("parsing group! arguments")
                    .context(cx.err_context())?;
                let ident = args.name.to_string();
                if !names.insert(ident.clone()) {
                    return bus_err(format!("`{ident}` is declared twice"));
                }
                let Some(role) = roles.iter().find(|r| args.role == r.level.trait_name) else {
                    return bus_err(format!(
                        "group `{ident}`: `{}` is not the trait of a role (`ww_impl!(name: {})`)",
                        args.role, args.role
                    ));
                };
                let count = match &args.count {
                    Some(count) => count.base10_parse::<u32>()?,
                    None => 1,
                };
                let members = args.members.base10_parse::<u32>()?;
                if count == 0 || members == 0 {
                    return bus_err(format!(
                        "group `{ident}`: a group has at least one member, an array at least one group"
                    ));
                }
                bus.groups.push(BusGroupOwned {
                    ident,
                    docs,
                    role: role.item.id,
                    count: UNib32(count),
                    members: UNib32(members),
                });
            }
            "sync" => {
                let args: SyncMacroArgs = parse2(tokens)
                    .context("parsing sync! arguments")
                    .context(cx.err_context())?;
                let ident = args.name.to_string();
                if !names.insert(ident.clone()) {
                    return bus_err(format!("`{ident}` is declared twice"));
                }
                let mut staged: Vec<BusStagedItemOwned> = vec![];
                for path in &args.staged {
                    let item = staged_item(path, &roles, traits)
                        .map_err(|e| anyhow!("sync point `{ident}`: {e}"))
                        .context(cx.err_context())?;
                    if staged.contains(&item) {
                        return bus_err(format!(
                            "sync point `{ident}` stages `{}` twice",
                            dotted(path)
                        ));
                    }
                    staged.push(item);
                }
                bus.sync_points.push(BusSyncPointOwned {
                    ident,
                    docs,
                    staged,
                });
            }
            "liveliness" => {
                let liveliness = bus.liveliness.get_or_insert_default();
                let entry = role_liveliness(tokens, docs, &roles, liveliness)
                    .with_context(|| format!("#[chorus_bus] {}", item_trait.ident))
                    .context(cx.err_context())?;
                liveliness.push(entry);
            }
            _ => {}
        }
    }
    let used = bus.group_ids_used();
    if used > BUS_GROUPS_MAX {
        return bus_err(format!(
            "{used} groups, a bus has {BUS_GROUPS_MAX} group addresses"
        ));
    }
    Ok(Some(bus))
}

/// The entry of a `liveliness!`, for a role that has none in `declared` yet.
fn role_liveliness(
    tokens: TokenStream,
    docs: String,
    roles: &[Role],
    declared: &[BusLivelinessOwned],
) -> Result<BusLivelinessOwned> {
    let args: LivelinessMacroArgs =
        parse2(tokens).map_err(|e| anyhow!("parsing liveliness! arguments: {e}"))?;
    let ident = &args.role;
    let role = roles
        .iter()
        .find(|r| *ident == r.item.ident)
        .ok_or_else(|| anyhow!("liveliness: `{ident}` is not a role (`ww_impl!({ident}: Trait)`)"))?
        .item
        .id;
    if declared.iter().any(|entry| entry.role == role) {
        return Err(anyhow!("the liveliness of `{ident}` is declared twice"));
    }
    Ok(BusLivelinessOwned {
        role,
        docs,
        within: args.within,
    })
}

/// `joint.limits.max`: the role `joint`, then the resource ids of `limits` in its trait and `max` in that.
fn staged_item(
    path: &[Ident],
    roles: &[Role],
    traits: &[ApiLevelLocationOwned],
) -> Result<BusStagedItemOwned> {
    let [role_ident, rest @ ..] = path else {
        return Err(anyhow!("an empty staged item"));
    };
    let role = roles
        .iter()
        .find(|r| *role_ident == r.item.ident)
        .ok_or_else(|| anyhow!("`{role_ident}` is not a role (`ww_impl!({role_ident}: Trait)`)"))?;
    if rest.is_empty() {
        return Err(anyhow!(
            "`{role_ident}` is a role: a staged item is a property in it, `{role_ident}.name`"
        ));
    }
    let mut level = role.level;
    let mut ids = vec![];
    for (i, segment) in rest.iter().enumerate() {
        let item = level
            .items
            .iter()
            .find(|item| *segment == item.ident)
            .ok_or_else(|| {
                anyhow!(
                    "`{}`: trait `{}` has no item `{segment}`",
                    dotted(path),
                    level.trait_name
                )
            })?;
        ids.push(item.id);
        let last = i + 1 == rest.len();
        match (&item.kind, last) {
            (ApiItemKindOwned::Property { access, .. }, true) => {
                if !matches!(
                    access,
                    PropertyAccess::ReadWrite { .. } | PropertyAccess::WriteOnly
                ) {
                    return Err(anyhow!(
                        "`{}` is a property no one writes, nothing to stage",
                        dotted(path)
                    ));
                }
                if !item.is_staged() {
                    return Err(anyhow!(
                        "`{}` is written at once: mark the property `#[staged]`, so that its writes wait for the sync",
                        dotted(path)
                    ));
                }
            }
            (ApiItemKindOwned::Trait { trait_idx, .. }, false)
                if matches!(item.multiplicity, Multiplicity::Flat) =>
            {
                let Some(ApiLevelLocationOwned::InLine { level: next, .. }) =
                    traits.get(trait_idx.0 as usize)
                else {
                    return Err(anyhow!("the trait of `{segment}` is not loaded"));
                };
                level = next;
            }
            (_, true) => {
                return Err(anyhow!(
                    "`{}` is not a property: a sync point stages property writes",
                    dotted(path)
                ));
            }
            (_, false) => {
                return Err(anyhow!(
                    "`{segment}` in `{}` is not a trait of one level",
                    dotted(path)
                ));
            }
        }
    }
    Ok(BusStagedItemOwned {
        role: role.item.id,
        path: ids,
    })
}

fn dotted(path: &[Ident]) -> String {
    path.iter()
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(".")
}
