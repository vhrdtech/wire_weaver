//! The client of a `#[chorus_bus]` root for a node, `client = "embedded_bus"` (CLT-130), on a
//! `ww_device::chorus::caller::BusCaller`. Its surface is the one of the PC's client in `bus.rs`:
//!
//! - `RobotBus`, named by the user: `all()`, `node(id)`, `group(Leg::new(1)?)` and `sync()`.
//! - A module per role, `joint`, with the type of its trait (`Joint`), whose functions make requests of the trait's
//!   `request` module (CLT-117), and a `BusItem` per readable property (`joint::ANGLE`) for what other nodes publish.
//!   A level in a role is a module in the role's, named after the item: a trait may be there twice.
//! - `Leg`, a type per `group!`, which fixes the role its members serve.
//! - `REQUEST_LEN` and `ANSWER_LEN`, for the caller's memory.

use anyhow::{Context, Result, bail};
use convert_case::{Case, Casing};
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use ww_self::errors::method_err_ty;
use ww_self::{
    ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, ArgumentOwned, BusApiOwned, BusGroupOwned,
    Multiplicity, PropertyAccess, TypeOwned,
};
use ww_version::WireVersion;

use super::bus::{
    GroupIds, Names, Role, doc_attrs, group_name, group_struct, ident, item_fn, roles, text_doc,
};
use super::embedded::{declared_since, optional_version, wire_version};
use super::request::{self, LevelMods, LevelPath, Requests};
use crate::codegen::CodegenBundle;
use crate::codegen::api_client::{GenClientConfigRaw, error_list_doc};
use crate::codegen::api_common::args_struct_ident;
use crate::codegen::index_chain::IndexChain;
use crate::codegen::ty_def::{TyPos, ty_def, ty_def_by_idx};
use crate::codegen::util::source_marker;

/// The struct `config` names and everything it reaches; an error when the root is no bus.
pub(crate) fn embedded_bus_client(
    api_bundle: &CodegenBundle,
    config: &GenClientConfigRaw,
) -> Result<TokenStream> {
    let root = &api_bundle.root;
    let Some(bus) = &api_bundle.bus else {
        bail!(
            "`{}` is not a #[chorus_bus]: its client is \"embedded\"",
            root.trait_name
        );
    };
    if config.slot_len.is_some() {
        bail!("slot_len: REQUEST_LEN and ANSWER_LEN are generated, a caller may have more");
    }
    let path = config.client_struct_path.as_ref();
    let Some(client) = path.and_then(|path| path.get_ident()) else {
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
    let requests = Requests {
        api_bundle,
        runtime: quote! { ww_device::client::ww_client_server },
        level_mods: LevelMods::Item,
    };

    let mut levels = vec![];
    let mut lens = vec![];
    for (index, role) in roles.iter().enumerate() {
        let members = bus.groups.iter().filter(|group| group.role == role.item.id);
        let members = members.map(|group| group.members.0).max().unwrap_or(1);
        let module = item_fn(role.item);
        let level = Level {
            cx: &requests,
            level: role.level,
            path: LevelPath::new(IndexChain::new(), None),
            since: declared_since(api_bundle, root, role.item),
            role: role_const(api_bundle, role, index)?,
            wire,
            members,
        };
        levels.push(level.module(&module, &quote! { #module }, &mut lens)?);
    }
    let role_uses = roles.iter().map(|role| {
        let (module, name) = (item_fn(role.item), role.ident());
        quote! { pub use #module::#name; }
    });
    let mut groups = vec![];
    for (group, first) in bus.groups.iter().zip(bus.first_group_ids()) {
        groups.push(group_type(&roles, group, first)?);
    }
    let top = client_type(&names, &root.trait_name, wire, &roles, bus);
    let nodes = nodes_type(&names, &roles);
    let syncs = syncs_type(&names, &roles, bus)?;
    let len_consts = len_consts(&lens);
    Ok(quote! {
        #[allow(unused_imports)]
        use wire_weaver::{shrink_wrap::nib32::UNib32, ww_version};
        #[allow(unused_imports)]
        use ww_device::client::ww_client_server::ResourceIndex;

        #top
        #nodes
        #syncs
        #(#[allow(unused_imports)] #role_uses)*
        #(#groups)*
        #(#levels)*
        #len_consts
    })
}

/// The role as requests name it: the trait's id and its place in the bus API.
fn role_const(api_bundle: &CodegenBundle, role: &Role<'_>, index: usize) -> Result<TokenStream> {
    let trait_module = api_bundle.trait_module_path(role.level);
    let gid = format!("{}_COMPACT_GID", role.level.trait_name).to_case(Case::Constant);
    let gid = ident(&gid);
    let index = u8::try_from(index).context("too many roles")?;
    Ok(quote! {
        pub(super) const ROLE: ww_device::chorus::caller::Role = ww_device::chorus::caller::Role {
            gid: #trait_module::#gid.expect("a role's trait has a ww_global id").gid,
            index: #index,
        };
    })
}

/// `REQUEST_LEN` and `ANSWER_LEN` of the requests in `lens`.
fn len_consts(lens: &[TokenStream]) -> TokenStream {
    quote! {
        const LENS: ww_device::chorus::caller::RequestLens =
            ww_device::chorus::caller::RequestLens::all(&[#(#lens),*]);

        /// Bytes of the longest request, for a `ww_device::chorus::caller::BusCaller`. A `write_each` has room for
        /// the members of the largest group: to all nodes, more of them need more.
        #[allow(dead_code)]
        pub const REQUEST_LEN: usize = match LENS.request {
            Some(len) => len,
            None => panic!(
                "a type in this bus API has no longest length: bound it with MaxLen, or give the caller a length"
            ),
        };

        /// Bytes of the longest answer, for a `ww_device::chorus::caller::BusCaller`.
        #[allow(dead_code)]
        pub const ANSWER_LEN: usize = match LENS.answer {
            Some(len) => len,
            None => panic!(
                "an answer in this bus API has no longest length: bound it with MaxLen, or give the caller a length"
            ),
        };
    }
}

/// A struct that holds the scope of its requests, copied freely.
fn scope_struct(docs: &TokenStream, name: &Ident, chain: &TokenStream) -> TokenStream {
    quote! {
        #docs
        #[allow(dead_code)]
        #[must_use]
        pub struct #name<'p, C = ww_device::EmbassyClock> {
            #chain
            pub(super) scope: ww_device::chorus::caller::BusScope<'p, C>,
        }

        impl<C> Copy for #name<'_, C> {}

        impl<C> Clone for #name<'_, C> {
            fn clone(&self) -> Self {
                *self
            }
        }
    }
}

fn client_type(
    names: &Names,
    bus_name: &str,
    wire: WireVersion,
    roles: &[Role<'_>],
    bus: &BusApiOwned,
) -> TokenStream {
    let Names {
        client,
        nodes,
        syncs,
    } = names;
    let caller = quote! { ww_device::chorus::caller };
    let wire = wire_version(wire);
    let doc = format!(
        " A node's client of the bus `{bus_name}`: a request to every node with a role, to a group or to one node, \
         and an answer from each. A copy of it works in any task; one request is under way at a time."
    );
    let item = scope_struct(&quote! { #[doc = #doc] }, client, &quote! {});
    let (role_count, sync_count) = (roles.len(), bus.sync_points.len());
    let sync = (!bus.sync_points.is_empty()).then(|| {
        quote! {
            /// The sync points: each applies what was staged for it, on every node together.
            pub fn sync(self) -> #syncs<'p, C> {
                #syncs { scope: self.scope }
            }
        }
    });
    quote! {
        #item

        #[allow(dead_code)]
        impl<'p, C: ww_device::Clock + Sync> #client<'p, C> {
            /// A client on `caller`, which the server of this node runs with `with_caller`.
            pub fn new<const NODES: usize, const ANSWER: usize, const REQUEST: usize>(
                caller: &'p #caller::BusCaller<NODES, ANSWER, REQUEST, C>,
            ) -> Self {
                const {
                    assert!(#role_count <= #caller::ROLES_MAX, "a caller knows fewer roles");
                    assert!(#sync_count <= #caller::SYNC_POINTS_MAX, "a caller numbers fewer sync points");
                }
                Self { scope: caller.scope(#caller::CallTo::All, #wire) }
            }

            /// Requests to every node that serves the role picked next.
            pub fn all(self) -> #nodes<'p, C> {
                #nodes { scope: self.scope }
            }

            /// Requests to one node, for the role picked next.
            pub fn node(self, node: #caller::NodeId) -> #nodes<'p, C> {
                #nodes { scope: self.scope.to(#caller::CallTo::Node(node)) }
            }

            /// Requests to the members of a group, for the role they serve.
            pub fn group<G: #caller::BusGroup>(self, group: G) -> G::Role<'p, C> {
                G::role(self.scope.to(#caller::CallTo::Group { id: group.id(), members: G::MEMBERS }))
            }

            #sync
        }
    }
}

fn nodes_type(names: &Names, roles: &[Role<'_>]) -> TokenStream {
    let nodes = &names.nodes;
    let doc = format!(
        " Some nodes of the bus, from `{}`: requests to them by role.",
        names.client
    );
    let item = scope_struct(&quote! { #[doc = #doc] }, nodes, &quote! {});
    let fns = roles.iter().map(|role| {
        let (name, ty) = (item_fn(role.item), role.ident());
        let without = format!("Requests for the role `{}`.", role.item.ident);
        let docs = doc_attrs(&role.item.docs, &without);
        quote! {
            #docs
            pub fn #name(self) -> #ty<'p, C> {
                #ty { scope: self.scope }
            }
        }
    });
    quote! {
        #item

        #[allow(dead_code)]
        impl<'p, C> #nodes<'p, C> {
            #(#fns)*
        }
    }
}

fn syncs_type(names: &Names, roles: &[Role<'_>], bus: &BusApiOwned) -> Result<TokenStream> {
    if bus.sync_points.is_empty() {
        return Ok(quote! {});
    }
    let syncs = &names.syncs;
    let doc = format!(" The sync points of the bus, from `{}`.", names.client);
    let item = scope_struct(&quote! { #[doc = #doc] }, syncs, &quote! {});
    let mut fns = vec![];
    for (index, point) in (0u32..).zip(&bus.sync_points) {
        // the roles with an item staged for it: only their nodes answer
        let mut staged = 0_u16;
        for item in &point.staged {
            let role = roles.iter().position(|role| role.item.id == item.role);
            let role = role.with_context(|| {
                format!("sync point `{}` stages an item of no role", point.ident)
            })?;
            // more roles than bits: refused by the client's own check
            staged |= u32::try_from(role)
                .ok()
                .and_then(|role| 1_u16.checked_shl(role))
                .unwrap_or(0);
        }
        let name = ident(&point.ident.to_lowercase());
        let docs = text_doc(&point.docs, &format!("The sync point `{}`.", point.ident));
        fns.push(quote! {
            #docs
            pub fn #name(self) -> ww_device::chorus::caller::BusSync<'p, C> {
                self.scope.sync(#index, #staged)
            }
        });
    }
    Ok(quote! {
        #item

        #[allow(dead_code)]
        impl<'p, C> #syncs<'p, C> {
            #(#fns)*
        }
    })
}

fn group_type(roles: &[Role<'_>], group: &BusGroupOwned, first: u32) -> Result<TokenStream> {
    let role = roles.iter().find(|role| role.item.id == group.role);
    let role = role.with_context(|| format!("group `{}` has no role", group.ident))?;
    let role = role.ident();
    let GroupIds {
        item, id, members, ..
    } = group_struct(group, first)?;
    let name = group_name(group);
    Ok(quote! {
        #item

        impl ww_device::chorus::caller::BusGroup for #name {
            type Role<'p, C: 'p> = #role<'p, C>;
            const MEMBERS: u8 = #members;

            fn id(&self) -> ww_device::chorus::caller::GroupId {
                ww_device::chorus::caller::GroupId(#id)
            }

            fn role<'p, C: 'p>(
                scope: ww_device::chorus::caller::BusScope<'p, C>,
            ) -> Self::Role<'p, C> {
                #role { scope }
            }
        }
    })
}

/// A role's trait, or a level in one.
struct Level<'a, 'b> {
    cx: &'a Requests<'a, 'b>,
    level: &'a ApiLevelOwned,
    /// From the role's trait.
    path: LevelPath,
    /// The revision it appeared in.
    since: Option<WireVersion>,
    /// `ROLE`, for the levels below too.
    role: TokenStream,
    wire: WireVersion,
    /// Of the role's largest group.
    members: u32,
}

impl Level<'_, '_> {
    /// The module of the level at `place`, with those below in it. The lengths of its requests go to `lens`.
    fn module(
        &self,
        module: &Ident,
        place: &TokenStream,
        lens: &mut Vec<TokenStream>,
    ) -> Result<TokenStream> {
        let (api_bundle, level) = (self.cx.api_bundle, self.level);
        let name = ident(&level.trait_name);
        let source_marker = source_marker(level, api_bundle);
        let requests = request::level_requests(self.cx, level, &self.path);
        let (mut fns, mut items, mut below, mut not_on_bus) = (vec![], vec![], vec![], vec![]);
        for item in &level.items {
            let since = self.since.max(declared_since(api_bundle, level, item));
            let mut of_item = |request: &str| {
                let (item, request) = (ident(&item.ident), ident(request));
                let members = self.members as usize;
                lens.push(quote! {
                    ww_device::chorus::caller::RequestLens::of::<#place::request::#item::#request>(#members)
                });
            };
            match &item.kind {
                ApiItemKindOwned::Method {
                    args,
                    return_ty,
                    errors,
                } => {
                    of_item("Call");
                    let mut docs = item.docs.clone();
                    if let Some(errors) = errors {
                        let err_ty = method_err_ty(return_ty.as_ref(), api_bundle);
                        docs.extend(error_list_doc(errors, err_ty, api_bundle));
                    }
                    fns.push(self.method(item, args, &docs, since)?);
                }
                ApiItemKindOwned::Property { ty, access, .. } => {
                    let (reads, writes) = match access {
                        PropertyAccess::Const | PropertyAccess::ReadOnly { .. } => (true, false),
                        PropertyAccess::ReadWrite { .. } => (true, true),
                        PropertyAccess::WriteOnly => (false, true),
                    };
                    if reads {
                        of_item("Read");
                        items.extend(self.published(item, ty, since)?);
                    }
                    if writes {
                        of_item("Write");
                    }
                    fns.push(self.property(item, reads, writes, since)?);
                }
                ApiItemKindOwned::Trait { .. } => {
                    let below_level = Level {
                        cx: self.cx,
                        level: item.get_as_level(api_bundle)?,
                        path: self.path.of_item(item),
                        since,
                        role: quote! { use super::ROLE; },
                        wire: self.wire,
                        members: self.members,
                    };
                    let module = item_fn(item);
                    below.push(below_level.module(&module, &quote! { #place::#module }, lens)?);
                    fns.push(self.level_fn(item)?);
                }
                ApiItemKindOwned::Stream { .. }
                | ApiItemKindOwned::StreamFn { .. }
                | ApiItemKindOwned::FlowSink { .. }
                | ApiItemKindOwned::Keys { .. }
                | ApiItemKindOwned::Mount { .. } => {
                    not_on_bus.push(format!("`{}`", item.ident));
                    continue;
                }
            }
            if item.multiplicity != Multiplicity::Flat {
                lens.push({
                    let item = ident(&item.ident);
                    quote! {
                        ww_device::chorus::caller::RequestLens::of::<#place::request::#item::ValidIndices>(1)
                    }
                });
                fns.push(self.valid_indices(item, since));
            }
        }
        let mut doc = format!(
            " Requests for the trait `{}`, to the nodes it was made for.",
            level.trait_name
        );
        if !not_on_bus.is_empty() {
            doc += &format!(
                "\n\n Not here, as they need a connection to one node: {}.",
                not_on_bus.join(", ")
            );
        }
        let role = &self.role;
        let item = scope_struct(
            &quote! { #[doc = #doc] },
            &name,
            &self.path.chain().struct_field_def(),
        );
        Ok(quote! {
            #[doc = #doc]
            pub mod #module {
                #source_marker
                #[allow(unused_imports)]
                use super::*;
                #[allow(unused_imports)]
                use wire_weaver::shrink_wrap::prelude::*;

                #[allow(dead_code)]
                #role
                #requests
                #item

                #[allow(dead_code, clippy::wrong_self_convention)]
                impl<'p, C> #name<'p, C> {
                    #(#fns)*
                }
                #(#items)*
                #(#below)*
            }
        })
    }

    /// The parameter of an array's element, after `self`.
    fn index_param(&self, item: &ApiItemOwned) -> Result<TokenStream> {
        Ok(match &item.multiplicity {
            Multiplicity::Flat => quote! {},
            Multiplicity::Array {
                index_type_idx: None,
            } => quote! { , index: u32 },
            Multiplicity::Array {
                index_type_idx: Some(ty),
            } => {
                let ty = ty_def_by_idx(self.cx.api_bundle, ty.0, false, TyPos::Arg)?;
                quote! { , index: #ty }
            }
        })
    }

    /// Makes `index_chain`, the path of `item`, and how long it is.
    fn chain(&self, item: &ApiItemOwned) -> (TokenStream, usize) {
        let is_array = item.multiplicity != Multiplicity::Flat;
        let chain = self.path.call(&ident(&item.ident), "path", is_array);
        (chain, self.path.of_item(item).chain().len())
    }

    fn method(
        &self,
        item: &ApiItemOwned,
        args: &[ArgumentOwned],
        docs: &[String],
        since: Option<WireVersion>,
    ) -> Result<TokenStream> {
        let api_bundle = self.cx.api_bundle;
        let (name, module) = (item_fn(item), ident(&item.ident));
        let docs = doc_attrs(docs, &format!("Calls `{}`.", item.ident));
        let idents: Vec<_> = args.iter().map(|arg| ident(&arg.ident)).collect();
        let mut tys = vec![];
        let mut is_borrowed = false;
        for arg in args {
            is_borrowed |= api_bundle.is_lifetime(&arg.ty)?;
            tys.push(ty_def(api_bundle, &arg.ty, false, TyPos::Def)?);
        }
        let value = match args {
            [] => quote! { () },
            // a `#[flatten]` argument is the args struct itself (EVO-22)
            [arg] if arg.is_flatten() => quote! { #(#idents)* },
            _ => {
                let ty = args_struct_ident(&item.ident, true);
                quote! { request::#module::#ty { #(#idents),* } }
            }
        };
        let (generics, of_args) = if is_borrowed {
            (quote! { <'i> }, quote! { 'i })
        } else {
            (quote! {}, quote! { 'static })
        };
        let index = self.index_param(item)?;
        let (chain, len) = self.chain(item);
        let since = optional_version(since);
        Ok(quote! {
            #docs
            pub fn #name #generics(
                self #index #(, #idents: #tys)*
            ) -> ww_device::chorus::caller::BusCall<'p, #of_args, C, request::#module::Call, #len> {
                #chain
                self.scope.call(ROLE, index_chain, #since, #value)
            }
        })
    }

    fn property(
        &self,
        item: &ApiItemOwned,
        reads: bool,
        writes: bool,
        since: Option<WireVersion>,
    ) -> Result<TokenStream> {
        let ApiItemKindOwned::Property {
            write_err_ty,
            errors,
            ..
        } = &item.kind
        else {
            bail!("`{}` is not a property", item.ident);
        };
        let mut docs = item.docs.clone();
        if item.is_staged() {
            docs.push(String::new());
            docs.push(" Staged: a write waits for its sync point.".to_owned());
        }
        if let Some(errors) = errors {
            docs.extend(error_list_doc(
                errors,
                write_err_ty.as_ref(),
                self.cx.api_bundle,
            ));
        }
        let docs = doc_attrs(&docs, &format!("The property `{}`.", item.ident));
        let (name, module) = (item_fn(item), ident(&item.ident));
        let request = |has: bool, ty: &str| {
            let ty = ident(ty);
            if has {
                quote! { request::#module::#ty }
            } else {
                quote! { ww_device::chorus::caller::NoRequest }
            }
        };
        let (read, write) = (request(reads, "Read"), request(writes, "Write"));
        let index = self.index_param(item)?;
        let (chain, len) = self.chain(item);
        let since = optional_version(since);
        Ok(quote! {
            #docs
            pub fn #name(
                self #index
            ) -> ww_device::chorus::caller::BusProperty<'p, C, #read, #write, #len> {
                #chain
                self.scope.property(ROLE, index_chain, #since)
            }
        })
    }

    /// The indices an array has on each node.
    fn valid_indices(&self, item: &ApiItemOwned, since: Option<WireVersion>) -> TokenStream {
        let (name, module) = (
            format_ident!("{}_valid_indices", item_fn(item)),
            ident(&item.ident),
        );
        let doc = format!(" The indices `{}` has on each node.", item.ident);
        let chain = self.path.call(&module, "array_path", false);
        let len = self.path.of_id().chain().len();
        let since = optional_version(since);
        quote! {
            #[doc = #doc]
            pub fn #name(self) -> ww_device::chorus::caller::BusProperty<
                'p,
                C,
                request::#module::ValidIndices,
                ww_device::chorus::caller::NoRequest,
                #len,
            > {
                #chain
                self.scope.property(ROLE, index_chain, #since)
            }
        }
    }

    /// The function that gives the type of the level `item`.
    fn level_fn(&self, item: &ApiItemOwned) -> Result<TokenStream> {
        let level = item.get_as_level(self.cx.api_bundle)?;
        let (module, ty) = (item_fn(item), ident(&level.trait_name));
        let docs = doc_attrs(&item.docs, &format!("The level `{}`.", item.ident));
        let name = item_fn(item);
        let index = self.index_param(item)?;
        let (chain, _) = self.chain(item);
        Ok(quote! {
            #docs
            pub fn #name(self #index) -> #module::#ty<'p, C> {
                #chain
                #module::#ty { index_chain, scope: self.scope }
            }
        })
    }

    /// The property for what other nodes publish of it, as far as its place is fixed and its value needs no buffer.
    fn published(
        &self,
        item: &ApiItemOwned,
        ty: &TypeOwned,
        since: Option<WireVersion>,
    ) -> Result<Option<TokenStream>> {
        let path = self.path.of_item(item);
        let Some(ids) = path.fixed_ids() else {
            return Ok(None);
        };
        if self.cx.api_bundle.is_lifetime(ty)? {
            return Ok(None);
        }
        let name = ident(&item.ident.to_case(Case::Constant));
        let ty = ty_def(self.cx.api_bundle, ty, false, TyPos::Def)?;
        let doc = format!(
            " `{}` as other nodes publish it, for a `ww_device::chorus::caller::Published`.",
            item.ident
        );
        let needs = wire_version(since.unwrap_or(WireVersion::new(self.wire.line.0, 0)));
        Ok(Some(quote! {
            #[doc = #doc]
            #[allow(dead_code)]
            pub const #name: ww_device::chorus::caller::BusItem<#ty> =
                ww_device::chorus::caller::BusItem::new(ROLE.gid, &[#(#ids),*], #needs);
        }))
    }
}

#[cfg(test)]
mod tests {
    use ww_self::ApiBundleOwned;

    use crate::codegen::api_client::{GenClientConfigRaw, SlotLen};
    use crate::transform::CratePaths;
    use crate::{ClientModel, gen_client};

    fn load(api_crate: &str, root: &str) -> ApiBundleOwned {
        let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests");
        crate::load(&tests.join(api_crate), Some(root.into()), false).expect("a test API loads")
    }

    fn generate(api: &ApiBundleOwned, client: &str, slot_len: Option<SlotLen>) -> String {
        let config = GenClientConfigRaw {
            model: ClientModel::EmbeddedBus,
            client_struct_path: Some(crate::codegen::util::str_to_path(client)),
            slot_len,
            crate_paths: CratePaths::default(),
            shared_sub_levels: vec![],
        };
        gen_client(api, config).to_string()
    }

    #[test]
    fn a_client_that_cant_be_made_says_why() {
        let bus = load("chorus_bus_api", "Robot");
        let device = load("properties_api", "Properties");
        let cases = [
            (&device, "RobotBus", None, "is not a #[chorus_bus]"),
            (&bus, "crate::RobotBus", None, "a plain identifier"),
            (&bus, "Leg", None, "two types would be called `Leg`"),
            (&bus, "RobotBus", Some(SlotLen::Auto), "slot_len"),
        ];
        for (api, client, slot_len, why) in cases {
            let code = generate(api, client, slot_len);
            assert!(code.contains("compile_error"), "{client}: {code}");
            assert!(code.contains(why), "{why}: {code}");
        }
    }

    #[test]
    fn a_role_has_its_requests_items_and_levels() {
        let code = generate(&load("chorus_bus_api", "Robot"), "RobotBus", None);
        syn::parse_str::<syn::File>(&code).expect("a module");
        let code: String = code.split_whitespace().collect();
        for part in [
            "pubconstANGLE:ww_device::chorus::caller::BusItem<",
            "BusItem::new(ROLE.gid,&[3u32,0u32],",
            "RequestLens::of::<joint::limits::request::max::Write>(3usize)",
            "pubfnstep(self)->ww_device::chorus::caller::BusSync<'p,C>",
            "self.scope.sync(0u32,1u16)",
            "implww_device::chorus::caller::BusGroupforSpine",
        ] {
            assert!(code.contains(part), "{part}: {code}");
        }
    }
}
