//! The client of a `#[chorus_bus]` root (CBUS-4, `client = "bus_client"`), over
//! `wire_weaver_client::can::bus_client::BusClient`:
//!
//! - `RobotBus`, named by the user: `all()`, `node(id)`, `group(Leg::new(1)?)`, `role::<Joint>()` and `sync()`. It has
//!   the discovery watch the roles with a `liveliness!` (CBUS-10).
//! - `Joint`, a type per role's trait: a function per method, property and level in it, for the nodes it was made for.
//!   Each trait has a module of its own, as two crates may have one of the same name.
//! - `Leg`, a type per `group!`, which fixes the role its members serve.

use std::collections::{BTreeMap, HashSet};

use anyhow::{Context, Result, bail};
use convert_case::{Case, Casing};
use proc_macro2::{Ident, Span, TokenStream};
use quote::{format_ident, quote};
use ww_self::errors::method_err_ty;
use ww_self::{
    ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, BusApiOwned, BusGroupOwned, Multiplicity,
    PropertyAccess, TypeOwned,
};
use ww_version::WireVersion;

use crate::codegen::CodegenBundle;
use crate::codegen::api_client::{GenClientConfigRaw, call_output_ty, error_list_doc, ser_args};
use crate::codegen::api_common::args_structs;
use crate::codegen::ty_def::{TyPos, ty_def, ty_def_by_idx};
use crate::codegen::util::{mod_name, source_marker};

/// The struct `config` names and everything it reaches; an error when the root is no bus.
pub(crate) fn bus_client(
    api_bundle: &CodegenBundle,
    config: &GenClientConfigRaw,
) -> Result<TokenStream> {
    let root = &api_bundle.root;
    let Some(bus) = &api_bundle.bus else {
        bail!(
            "`{}` is not a #[chorus_bus]: its client is \"std_client\"",
            root.trait_name
        );
    };
    if config.slot_len.is_some() {
        bail!("slot_len: a request goes to many nodes, the length of its answers is the nodes'");
    }
    let Some(client) = config
        .client_struct_path
        .as_ref()
        .and_then(|path| path.get_ident())
    else {
        bail!(
            "it generates the client struct itself: name it with a plain identifier, `for RobotBus`"
        );
    };
    if !config.shared_sub_levels.is_empty() {
        bail!("a level of a role is reached through the role, sub_levels can't replace it");
    }
    let wire = api_bundle
        .root_wire_version()
        .context("the bus API declares no wire version")?;
    let roles = roles(api_bundle)?;
    let names = Names::new(client, &roles, bus)?;

    let mut levels = BTreeMap::new();
    for role in &roles {
        collect_levels(api_bundle, role.level, &mut levels)?;
    }
    let levels = levels
        .values()
        .map(|level| level_module(api_bundle, level))
        .collect::<Result<Vec<_>>>()?;
    let role_types = roles.iter().map(|role| role_type(api_bundle, role));
    let groups = bus
        .groups
        .iter()
        .zip(bus.first_group_ids())
        .map(|(group, first)| group_type(&roles, group, first))
        .collect::<Result<Vec<_>>>()?;
    let nodes = nodes_type(&names, &roles);
    let syncs = syncs_type(&names, &roles, bus)?;
    let liveliness = watched_roles(&roles, bus)?;
    let top = client_type(&names, &root.trait_name, wire, bus, &liveliness);
    Ok(quote! {
        #top
        #nodes
        #syncs
        #(#role_types)*
        #(#groups)*
        #(#levels)*
    })
}

/// A role of the bus API.
pub(super) struct Role<'a> {
    pub(super) item: &'a ApiItemOwned,
    pub(super) level: &'a ApiLevelOwned,
}

impl Role<'_> {
    /// The generated type, named after the trait.
    pub(super) fn ident(&self) -> Ident {
        ident(&self.level.trait_name)
    }
}

pub(super) fn roles<'a>(api_bundle: &'a CodegenBundle) -> Result<Vec<Role<'a>>> {
    let items = api_bundle.root.items.iter();
    let roles = items.filter(|item| matches!(item.kind, ApiItemKindOwned::Trait { .. }));
    roles
        .map(|item| {
            let level = item.get_as_level(api_bundle)?;
            Ok(Role { item, level })
        })
        .collect()
}

/// The names of the types next to each other in the caller's module.
pub(super) struct Names {
    pub(super) client: Ident,
    pub(super) nodes: Ident,
    pub(super) syncs: Ident,
}

impl Names {
    pub(super) fn new(client: &Ident, roles: &[Role<'_>], bus: &BusApiOwned) -> Result<Self> {
        let names = Names {
            client: client.clone(),
            nodes: format_ident!("{client}Nodes"),
            syncs: format_ident!("{client}Syncs"),
        };
        let own = [&names.client, &names.nodes, &names.syncs].map(Ident::to_string);
        let roles = roles.iter().map(|role| role.level.trait_name.clone());
        let groups = bus.groups.iter().map(|group| group_name(group).to_string());
        let mut taken = HashSet::new();
        for name in own.into_iter().chain(roles).chain(groups) {
            if !taken.insert(name.clone()) {
                bail!(
                    "two types would be called `{name}`: the client, each role's trait and each group need names of \
                     their own"
                );
            }
        }
        Ok(names)
    }
}

pub(super) fn ident(name: &str) -> Ident {
    Ident::new(name, Span::call_site())
}

/// The function of an item. A `const` property is `BOARD_ID` in its trait.
pub(super) fn item_fn(item: &ApiItemOwned) -> Ident {
    ident(&item.ident.to_lowercase())
}

/// `Leg` of `group!(leg[4]: ..)`.
pub(super) fn group_name(group: &BusGroupOwned) -> Ident {
    ident(&group.ident.to_case(Case::Pascal))
}

pub(super) fn doc_attrs(docs: &[String], without: &str) -> TokenStream {
    if docs.iter().all(|line| line.trim().is_empty()) {
        return quote! { #[doc = #without] };
    }
    quote! { #(#[doc = #docs])* }
}

/// The doc comment of a group or a sync point, kept as one text.
pub(super) fn text_doc(docs: &str, without: &str) -> TokenStream {
    let lines: Vec<String> = docs.lines().map(str::to_owned).collect();
    doc_attrs(&lines, without)
}

fn wire_version(wire: WireVersion) -> TokenStream {
    let (line, revision) = (wire.line.0, wire.revision.0);
    quote! { wire_weaver_client::ww_version::WireVersion::new(#line, #revision) }
}

/// What `new` does with the discovery for the roles that publish within a period (CBUS-10), nothing without one.
fn watched_roles(roles: &[Role<'_>], bus: &BusApiOwned) -> Result<TokenStream> {
    if bus.liveliness().is_empty() {
        return Ok(quote! {});
    }
    let mut watched = vec![];
    for entry in bus.liveliness() {
        let role = roles.iter().find(|role| role.item.id == entry.role);
        let role = role.context("a liveliness has no role")?.ident();
        let within = entry.within.get();
        let mut ids = vec![];
        for (group, first) in bus.groups.iter().zip(bus.first_group_ids()) {
            if group.role == entry.role {
                for id in first..first.saturating_add(group.count.0) {
                    let id = u8::try_from(id)
                        .with_context(|| format!("group `{}` is too big", group.ident))?;
                    ids.push(quote! { wire_weaver_client::can::bus_client::GroupId(#id) });
                }
            }
        }
        watched.push(quote! {
            wire_weaver_client::can::discovery::RoleLiveliness::new(
                <#role as wire_weaver_client::can::bus_client::BusRole>::TRAIT.gid,
                wire_weaver_client::ww_si::Micros::new(#within),
            )
            .groups(&[#(#ids),*])
        });
    }
    Ok(quote! { discovery.watch_liveliness([#(#watched),*]); })
}

fn client_type(
    names: &Names,
    bus_name: &str,
    wire: WireVersion,
    bus: &BusApiOwned,
    liveliness: &TokenStream,
) -> TokenStream {
    let Names {
        client,
        nodes,
        syncs,
    } = names;
    let wire = wire_version(wire);
    let doc = format!(
        "The host's client of the bus `{bus_name}`: a request to every node with a role, to a group or to one node, and an \
         answer from each. Clones share one state."
    );
    let sync = (!bus.sync_points.is_empty()).then(|| {
        quote! {
            /// The sync points: each applies what was staged for it, on every node together.
            pub fn sync(&self) -> #syncs {
                #syncs { client: self.client.clone() }
            }
        }
    });
    quote! {
        #[doc = #doc]
        #[allow(dead_code)]
        #[derive(Clone)]
        pub struct #client {
            client: wire_weaver_client::can::bus_client::BusClient,
        }

        #[allow(dead_code)]
        impl #client {
            /// The settings of a client of this version of the bus API, every node of it speaking Chorus.
            pub fn config() -> wire_weaver_client::can::bus_client::BusClientConfig {
                wire_weaver_client::can::bus_client::BusClientConfig::new(#wire)
            }

            /// A client on the bus `discovery` follows, with the settings from `config()`. `discovery` watches the
            /// roles that publish within a period from now on.
            pub fn new(
                discovery: std::sync::Arc<wire_weaver_client::can::discovery::BusDiscovery>,
                config: wire_weaver_client::can::bus_client::BusClientConfig,
            ) -> Self {
                #liveliness
                Self { client: wire_weaver_client::can::bus_client::BusClient::new(discovery, config) }
            }

            /// The client without the bus API's types: its nodes, and the wait for them.
            pub fn client(&self) -> &wire_weaver_client::can::bus_client::BusClient {
                &self.client
            }

            /// Requests to every node that serves the role picked next.
            pub fn all(&self) -> #nodes {
                #nodes {
                    client: self.client.clone(),
                    target: wire_weaver_client::can::bus_client::BusTarget::All,
                }
            }

            /// Requests to one node, for the role picked next.
            pub fn node(&self, node: wire_weaver_client::can::bus_client::NodeId) -> #nodes {
                #nodes {
                    client: self.client.clone(),
                    target: wire_weaver_client::can::bus_client::BusTarget::Node(node),
                }
            }

            /// Requests to every node that serves the role `R`, as the role's function of `all()` makes them.
            pub fn role<R: wire_weaver_client::can::bus_client::BusRole>(&self) -> R {
                self.client.role(wire_weaver_client::can::bus_client::BusTarget::All)
            }

            /// Requests to the members of a group, for the role they serve.
            pub fn group<G: wire_weaver_client::can::bus_client::BusGroup>(&self, group: G) -> G::Role {
                self.client.group(&group)
            }

            #sync
        }
    }
}

fn nodes_type(names: &Names, roles: &[Role<'_>]) -> TokenStream {
    let nodes = &names.nodes;
    let doc = format!(
        "Some nodes of the bus, from `{}`: requests to them by role.",
        names.client
    );
    let fns = roles.iter().map(|role| {
        let (name, ty) = (item_fn(role.item), role.ident());
        let docs = doc_attrs(
            &role.item.docs,
            &format!("Requests for the role `{}`.", role.item.ident),
        );
        quote! {
            #docs
            pub fn #name(&self) -> #ty {
                self.client.role(self.target)
            }
        }
    });
    quote! {
        #[doc = #doc]
        #[allow(dead_code)]
        #[derive(Clone)]
        pub struct #nodes {
            client: wire_weaver_client::can::bus_client::BusClient,
            target: wire_weaver_client::can::bus_client::BusTarget,
        }

        #[allow(dead_code)]
        impl #nodes {
            #(#fns)*
        }
    }
}

fn syncs_type(names: &Names, roles: &[Role<'_>], bus: &BusApiOwned) -> Result<TokenStream> {
    if bus.sync_points.is_empty() {
        return Ok(quote! {});
    }
    let syncs = &names.syncs;
    let mut fns = vec![];
    for (index, point) in (0u32..).zip(&bus.sync_points) {
        let mut staged = vec![];
        for item in &point.staged {
            let role = roles.iter().find(|role| role.item.id == item.role);
            let role = role
                .with_context(|| format!("sync point `{}` stages an item of no role", point.ident))?
                .ident();
            let path = item.path.iter().map(|id| id.0);
            staged.push(quote! {
                (<#role as wire_weaver_client::can::bus_client::BusRole>::TRAIT, &[#(#path),*])
            });
        }
        let (name, resource) = (ident(&point.ident.to_lowercase()), &point.ident);
        let docs = text_doc(&point.docs, &format!("The sync point `{resource}`."));
        fns.push(quote! {
            #docs
            pub fn #name(&self) -> wire_weaver_client::can::bus_client::BusRequest<()> {
                const STAGED: &[(wire_weaver_client::ww_version::CompactVersion, &[u32])] = &[#(#staged),*];
                self.client.sync(#index, #resource, STAGED)
            }
        });
    }
    let doc = format!("The sync points of the bus, from `{}`.", names.client);
    Ok(quote! {
        #[doc = #doc]
        #[allow(dead_code)]
        #[derive(Clone)]
        pub struct #syncs {
            client: wire_weaver_client::can::bus_client::BusClient,
        }

        #[allow(dead_code)]
        impl #syncs {
            #(#fns)*
        }
    })
}

/// The role's type next to the client, and what makes it a role.
fn role_type(api_bundle: &CodegenBundle, role: &Role<'_>) -> TokenStream {
    let (module, name) = (mod_name(role.level, api_bundle), role.ident());
    let trait_module = api_bundle.trait_module_path(role.level);
    let gid = format!("{}_COMPACT_GID", role.level.trait_name).to_case(Case::Constant);
    let gid = ident(&gid);
    let since = match role.item.since {
        Some(since) => {
            let since = wire_version(since);
            quote! { Some(#since) }
        }
        None => quote! { None },
    };
    quote! {
        pub use #module::#name;

        impl wire_weaver_client::can::bus_client::BusRole for #name {
            const TRAIT: wire_weaver_client::ww_version::CompactVersion =
                #trait_module::#gid.expect("a role's trait has a ww_global id");
            const SINCE: Option<wire_weaver_client::ww_version::WireVersion> = #since;

            fn with_scope(scope: wire_weaver_client::can::bus_client::BusScope) -> Self {
                Self { scope }
            }
        }
    }
}

fn group_type(roles: &[Role<'_>], group: &BusGroupOwned, first: u32) -> Result<TokenStream> {
    let role = roles.iter().find(|role| role.item.id == group.role);
    let role = role
        .with_context(|| format!("group `{}` has no role", group.ident))?
        .ident();
    let GroupIds { item, id, members } = group_struct(group, first)?;
    let name = group_name(group);
    Ok(quote! {
        #item

        impl wire_weaver_client::can::bus_client::BusGroup for #name {
            type Role = #role;
            const MEMBERS: u8 = #members;

            fn id(&self) -> wire_weaver_client::can::bus_client::GroupId {
                wire_weaver_client::can::bus_client::GroupId(#id)
            }
        }
    })
}

/// The type of a `group!`, whichever client it is for.
pub(super) struct GroupIds {
    /// The struct, with a constructor when there are several groups.
    pub(super) item: TokenStream,
    /// The group's number on the bus, from `self`.
    pub(super) id: TokenStream,
    pub(super) members: u8,
}

pub(super) fn group_struct(group: &BusGroupOwned, first: u32) -> Result<GroupIds> {
    let too_many = || format!("group `{}` is too big", group.ident);
    let members = u8::try_from(group.members.0).with_context(too_many)?;
    let first = u8::try_from(first).with_context(too_many)?;
    let count = u8::try_from(group.count.0).with_context(too_many)?;
    let name = group_name(group);
    let docs = text_doc(&group.docs, &format!("The group `{}`.", group.ident));
    let (ty, id) = if count == 1 {
        (quote! { pub struct #name; }, quote! { #first })
    } else {
        let all = (0..count).map(|index| quote! { Self(#index) });
        let of_doc = format!("Number `index` of the {count}, from 0; `None` when there are fewer.");
        let ty = quote! {
            pub struct #name(u8);

            #[allow(dead_code)]
            impl #name {
                /// Every one of them, in order.
                pub const ALL: [Self; #count as usize] = [#(#all),*];

                #[doc = #of_doc]
                pub const fn new(index: u8) -> Option<Self> {
                    if index < #count { Some(Self(index)) } else { None }
                }

                /// Which one it is, from 0.
                pub const fn index(self) -> u8 {
                    self.0
                }
            }
        };
        let id = match first {
            0 => quote! { self.0 },
            _ => quote! { #first + self.0 },
        };
        (ty, id)
    };
    let item = quote! {
        #docs
        #[allow(dead_code)]
        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
        #ty
    };
    Ok(GroupIds { item, id, members })
}

/// `level` and those in it, once each, by the name of their module.
fn collect_levels<'a>(
    api_bundle: &'a CodegenBundle,
    level: &'a ApiLevelOwned,
    levels: &mut BTreeMap<String, &'a ApiLevelOwned>,
) -> Result<()> {
    if levels
        .insert(mod_name(level, api_bundle).to_string(), level)
        .is_some()
    {
        return Ok(());
    }
    for item in &level.items {
        if matches!(item.kind, ApiItemKindOwned::Trait { .. }) {
            collect_levels(api_bundle, item.get_as_level(api_bundle)?, levels)?;
        }
    }
    Ok(())
}

/// The type of a trait: what can be asked of the nodes that serve it.
fn level_module(api_bundle: &CodegenBundle, level: &ApiLevelOwned) -> Result<TokenStream> {
    let (module, name) = (mod_name(level, api_bundle), ident(&level.trait_name));
    let source_marker = source_marker(level, api_bundle);
    let args_structs = args_structs(api_bundle, level, false, &quote! {});
    let mut fns = vec![];
    let mut not_on_bus = vec![];
    for item in &level.items {
        match level_item(api_bundle, level, item)? {
            Some(item_fn) => fns.push(item_fn),
            None => not_on_bus.push(format!("`{}`", item.ident)),
        }
    }
    let doc = format!(
        "Requests for the trait `{}`, to the nodes it was made for.",
        level.trait_name
    );
    let not_on_bus = (!not_on_bus.is_empty()).then(|| {
        let doc = format!(
            "Not here, as they need a connection to one node: {}.",
            not_on_bus.join(", ")
        );
        quote! {
            #[doc = ""]
            #[doc = #doc]
        }
    });
    Ok(quote! {
        #[doc = #doc]
        #[allow(dead_code)]
        pub mod #module {
            #source_marker
            #[allow(unused_imports)]
            use super::*;
            #[allow(unused_imports)]
            use wire_weaver::shrink_wrap::prelude::*;

            #args_structs

            #[doc = #doc]
            #not_on_bus
            #[derive(Clone)]
            pub struct #name {
                pub(super) scope: wire_weaver_client::can::bus_client::BusScope,
            }

            impl #name {
                #(#fns)*
            }
        }
    })
}

/// The function of one item, with the one that lists its indices for an array; `None` for one that a bus request can't
/// reach.
fn level_item(
    api_bundle: &CodegenBundle,
    level: &ApiLevelOwned,
    item: &ApiItemOwned,
) -> Result<Option<TokenStream>> {
    let place = Place::new(api_bundle, level, item)?;
    let item_fn = match &item.kind {
        ApiItemKindOwned::Method { .. } => method(api_bundle, item, &place),
        ApiItemKindOwned::Property { .. } => property(api_bundle, item, &place)?,
        ApiItemKindOwned::Trait { .. } => sub_level(api_bundle, item, &place)?,
        ApiItemKindOwned::Stream { .. }
        | ApiItemKindOwned::StreamFn { .. }
        | ApiItemKindOwned::FlowSink { .. }
        | ApiItemKindOwned::Keys { .. }
        | ApiItemKindOwned::Mount { .. } => return Ok(None),
    };
    let indices = (item.multiplicity != Multiplicity::Flat).then(|| {
        let name = format_ident!("{}_valid_indices", self::item_fn(item));
        let doc = format!("The indices `{}` has on each node.", item.ident);
        let Place {
            id,
            resource,
            since,
            ..
        } = &place;
        quote! {
            #[doc = #doc]
            pub fn #name(&self) -> wire_weaver_client::can::bus_client::BusProperty<
                wire_weaver::ValidIndicesOwned,
                wire_weaver_client::can::bus_client::ReadOnly,
            > {
                self.scope.property(&[#id], #resource) #since
            }
        }
    });
    Ok(Some(quote! {
        #item_fn
        #indices
    }))
}

/// How a request names an item.
struct Place {
    id: u32,
    /// `index: u32,` of an array.
    index_arg: TokenStream,
    /// `&[3, index]`.
    path: TokenStream,
    /// Names the item in errors.
    resource: String,
    /// `.since(..)` of an item with `#[since]`.
    since: Option<TokenStream>,
}

impl Place {
    fn new(api_bundle: &CodegenBundle, level: &ApiLevelOwned, item: &ApiItemOwned) -> Result<Self> {
        let id = item.id.0;
        let (index_arg, path) = match &item.multiplicity {
            Multiplicity::Flat => (quote! {}, quote! { &[#id] }),
            Multiplicity::Array {
                index_type_idx: None,
            } => (quote! { index: u32, }, quote! { &[#id, index] }),
            Multiplicity::Array {
                index_type_idx: Some(ty),
            } => {
                let ty = ty_def_by_idx(api_bundle, ty.0, false, TyPos::Arg)?;
                (quote! { index: #ty, }, quote! { &[#id, index.into()] })
            }
        };
        // a node tells the bus API's wire version, not those of other crates
        let is_own = level.crate_name(api_bundle)? == api_bundle.root.crate_name(api_bundle)?;
        let since = item.since.filter(|_| is_own).map(|since| {
            let since = wire_version(since);
            quote! { .since(#since) }
        });
        Ok(Place {
            id,
            index_arg,
            path,
            resource: format!("{}::{}", level.trait_name, item.ident),
            since,
        })
    }
}

fn method(api_bundle: &CodegenBundle, item: &ApiItemOwned, place: &Place) -> TokenStream {
    let ApiItemKindOwned::Method {
        args,
        return_ty,
        errors,
    } = &item.kind
    else {
        return quote! {};
    };
    let (args_ser, args_list, _) = ser_args(api_bundle, &ident(&item.ident), args);
    let output = call_output_ty(api_bundle, return_ty.as_ref());
    let mut docs = item.docs.clone();
    if let Some(errors) = errors {
        let err_ty = method_err_ty(return_ty.as_ref(), api_bundle);
        docs.extend(error_list_doc(errors, err_ty, api_bundle));
    }
    let docs = doc_attrs(&docs, &format!("Calls `{}`.", item.ident));
    let name = item_fn(item);
    let Place {
        index_arg,
        path,
        resource,
        since,
        ..
    } = place;
    quote! {
        #docs
        pub fn #name(&self, #index_arg #args_list) -> wire_weaver_client::can::bus_client::BusRequest<#output> {
            #args_ser
            self.scope.call(#path, args_bytes, #resource) #since
        }
    }
}

fn property(api_bundle: &CodegenBundle, item: &ApiItemOwned, place: &Place) -> Result<TokenStream> {
    let ApiItemKindOwned::Property {
        ty,
        access,
        write_err_ty,
        errors,
        ..
    } = &item.kind
    else {
        bail!("`{}` is not a property", item.ident);
    };
    let ty = ty_def(api_bundle, ty, true, TyPos::Arg)?;
    let access = match access {
        PropertyAccess::Const | PropertyAccess::ReadOnly { .. } => "ReadOnly",
        PropertyAccess::ReadWrite { .. } => "ReadWrite",
        PropertyAccess::WriteOnly => "WriteOnly",
    };
    let err = write_error(api_bundle, write_err_ty.as_ref())?;
    let mut docs = item.docs.clone();
    if item.is_staged() {
        docs.push(String::new());
        docs.push("Staged: a write waits for its sync point.".to_owned());
    }
    if let Some(errors) = errors {
        docs.extend(error_list_doc(errors, write_err_ty.as_ref(), api_bundle));
    }
    let docs = doc_attrs(&docs, &format!("The property `{}`.", item.ident));
    let (name, access) = (item_fn(item), ident(access));
    let Place {
        index_arg,
        path,
        resource,
        since,
        ..
    } = place;
    Ok(quote! {
        #docs
        pub fn #name(&self, #index_arg) -> wire_weaver_client::can::bus_client::BusProperty<
            #ty,
            wire_weaver_client::can::bus_client::#access,
            #err,
        > {
            self.scope.property(#path, #resource) #since
        }
    })
}

/// What a failed write of a property gives.
fn write_error(api_bundle: &CodegenBundle, err_ty: Option<&TypeOwned>) -> Result<TokenStream> {
    Ok(match err_ty {
        Some(ty) => {
            let ty = ty_def(api_bundle, ty, true, TyPos::Arg)?;
            quote! { wire_weaver_client::CallError<#ty> }
        }
        None => quote! { wire_weaver_client::Error },
    })
}

fn sub_level(
    api_bundle: &CodegenBundle,
    item: &ApiItemOwned,
    place: &Place,
) -> Result<TokenStream> {
    let level = item.get_as_level(api_bundle)?;
    let (module, ty) = (mod_name(level, api_bundle), ident(&level.trait_name));
    let docs = doc_attrs(&item.docs, &format!("The level `{}`.", item.ident));
    let name = item_fn(item);
    let Place {
        index_arg,
        path,
        since,
        ..
    } = place;
    Ok(quote! {
        #docs
        pub fn #name(&self, #index_arg) -> super::#module::#ty {
            super::#module::#ty { scope: self.scope.level(#path) #since }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform::CratePaths;
    use crate::{ClientModel, gen_client};
    use ww_self::ApiBundleOwned;

    fn load(api_crate: &str, root: &str) -> ApiBundleOwned {
        let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests");
        crate::load(&tests.join(api_crate), Some(root.into()), false).expect("a test API loads")
    }

    fn generate(api: &ApiBundleOwned, client: &str) -> String {
        let config = GenClientConfigRaw {
            model: ClientModel::StdBusClient,
            client_struct_path: Some(crate::codegen::util::str_to_path(client)),
            slot_len: None,
            crate_paths: CratePaths::default(),
            shared_sub_levels: vec![],
        };
        gen_client(api, config).to_string()
    }

    fn without_spaces(code: &str) -> String {
        code.split_whitespace().collect()
    }

    #[test]
    fn a_client_that_cant_be_made_says_why() {
        let bus = load("chorus_bus_api", "Robot");
        let device = load("properties_api", "Properties");
        let cases = [
            (&device, "RobotBus", "is not a #[chorus_bus]"),
            (&bus, "crate::RobotBus", "a plain identifier"),
            (&bus, "Leg", "two types would be called `Leg`"),
            (&bus, "Joint", "two types would be called `Joint`"),
        ];
        for (api, client, why) in cases {
            let code = generate(api, client);
            assert!(code.contains("compile_error"), "{client}: {code}");
            assert!(code.contains(why), "{why}: {code}");
        }
    }

    #[test]
    fn a_client_without_a_known_length_refuses_a_slot() {
        let refused = |api_crate: &str, root: &str, model, why: &str| {
            let config = GenClientConfigRaw {
                model,
                client_struct_path: Some(crate::codegen::util::str_to_path("Client")),
                slot_len: Some(crate::codegen::api_client::SlotLen::Auto),
                crate_paths: CratePaths::default(),
                shared_sub_levels: vec![],
            };
            let code = gen_client(&load(api_crate, root), config).to_string();
            assert!(code.contains("compile_error"), "{api_crate}: {code}");
            assert!(code.contains(why), "{api_crate}: {code}");
        };
        refused(
            "chorus_bus_api",
            "Robot",
            ClientModel::StdBusClient,
            "a request goes to many nodes",
        );
        refused(
            "properties_api",
            "Properties",
            ClientModel::StdSubLevelClient,
            "known only at run time",
        );
    }

    #[test]
    fn an_item_that_came_later_says_since_when() {
        let mut bus = load("chorus_bus_api", "Robot");
        let since = ".since(wire_weaver_client::ww_version::WireVersion::new(1u32,7u32))";
        let count = |bus: &ApiBundleOwned| {
            let code = without_spaces(&generate(bus, "RobotBus"));
            code.matches(since).count()
        };
        assert_eq!(count(&bus), 0);
        for level in &mut bus.traits {
            if let ww_self::ApiLevelLocationOwned::InLine { level, .. } = level
                && level.trait_name == "Imu"
            {
                level.items[0].since = Some(WireVersion::new(1, 7));
            }
        }
        assert_eq!(count(&bus), 1);
    }

    #[test]
    fn a_role_that_publishes_within_a_period_is_watched() {
        let mut bus = load("chorus_bus_api", "Robot");
        let code = |bus: &ApiBundleOwned| without_spaces(&generate(bus, "RobotBus"));
        let client = "wire_weaver_client::can::bus_client::";
        let role = |name: &str| format!("<{name}as{client}BusRole>::TRAIT.gid,");
        let imu = code(&bus);
        assert!(imu.contains("discovery.watch_liveliness(["), "{imu}");
        assert!(imu.contains(&role("Imu")), "{imu}");
        assert!(imu.contains("Micros::new(100000u32)"), "{imu}");
        assert!(imu.contains(".groups(&[])"), "no group is for it: {imu}");

        // the joints: four legs and the spine
        let api = bus.bus.as_mut().expect("a bus API");
        let joint = api.groups[0].role;
        api.liveliness.as_mut().expect("the IMU's")[0].role = joint;
        let joints = code(&bus);
        assert!(joints.contains(&role("Joint")), "{joints}");
        for id in 0..5 {
            let group = format!("{client}GroupId({id}u8)");
            assert!(joints.contains(&group), "{group}: {joints}");
        }
        assert!(!joints.contains("GroupId(5u8)"), "{joints}");

        bus.bus.as_mut().expect("a bus API").liveliness = None;
        let none = code(&bus);
        assert!(!none.contains("watch_liveliness"), "{none}");
    }

    /// The items the robot's bus has none of: arguments, results and arrays.
    #[test]
    fn arguments_results_and_arrays_of_a_role() {
        let api = load("dynamic_api", "Dynamic");
        let crate_paths = CratePaths::default();
        let api = CodegenBundle::new(&api, &crate_paths);
        let code = level_module(&api, &api.root).expect("a level");
        syn::parse2::<syn::File>(code.clone()).expect("a module");
        let code = without_spaces(&code.to_string());
        let bus = "wire_weaver_client::can::bus_client::";
        for part in [
            format!("pubfnadd(&self,a:u32,b:i16,)->{bus}BusRequest<i64>"),
            format!("->{bus}BusRequest<u8,wire_weaver_client::CallError<"),
            format!("pubfnspeed(&self,)->{bus}BusProperty<u16,{bus}ReadWrite,"),
            "pubfnchannel(&self,index:u32,)->super::dynamic_api_channel::Channel".to_owned(),
            "self.scope.level(&[".to_owned(),
            "pubfnchannel_valid_indices(&self)".to_owned(),
        ] {
            assert!(code.contains(&part), "{part}: {code}");
        }
    }
}
