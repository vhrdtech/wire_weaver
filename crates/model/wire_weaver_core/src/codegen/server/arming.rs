//! Levels a program arms through `ww_arming::Arming` (SRV-122): what the server generates in place of handlers.
//!
//! `ww_device::arming` answers `arm`, `ping` and `disarm` as they arrive, from the table `ARMING`. One that reaches the
//! dispatcher would run later or for nobody, so it is refused there. The property `state` has a generated getter; a
//! server that leaves it out has no code for the trait but one shared refusal.

use crate::codegen::CodegenBundle;
use crate::codegen::api_server::ApiServerCGContext;
use crate::codegen::omit::{Omission, Omissions};
use crate::codegen::server::observe::mark_changed_ident;
use crate::codegen::ty_def::TyPos;
use crate::codegen::util::{dotted, maybe_quote};
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use ww_self::{ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, LifecycleDeclOwned};

/// The property with who has the level.
const STATE: &str = "state";

/// Whether `level` is the trait `ww_arming::Arming`.
pub(crate) fn is_arming(bundle: &ApiBundleOwned, level: &ApiLevelOwned) -> bool {
    level.trait_name == "Arming"
        && level
            .crate_name(bundle)
            .is_ok_and(|name| name == "ww_arming")
}

/// A mount of the trait.
struct Found<'b> {
    /// Of the items on the way to its level
    names: Vec<String>,
    /// Its item there
    item: &'b ApiItemOwned,
    /// The trait's level
    level: &'b ApiLevelOwned,
    /// Its level says for how long a program has it: `hold = ..`
    is_held: bool,
}

fn find_all(bundle: &ApiBundleOwned) -> Vec<Found<'_>> {
    let mut found = vec![];
    let root = bundle.root.meta.as_ref();
    let decl = root.and_then(|meta| meta.lifecycle.as_ref());
    collect(bundle, (&bundle.root, decl), &mut vec![], &mut found);
    found
}

/// The mounts of the trait a server leaves out: the names of the items on the way to its level, and its item id there.
///
/// Without armed levels (`holds = false`) that is every one. With them it is an `#[optional]` one in a level that
/// doesn't say for how long a program has it: a trait of a library offers the arming, and each API decides.
pub(crate) fn left_out(
    bundle: &ApiBundleOwned,
    holds: bool,
) -> impl Iterator<Item = (Vec<String>, u32)> {
    let found = find_all(bundle).into_iter();
    found
        .filter(move |found| !holds || (found.item.optional.is_some() && !found.is_held))
        .map(|found| (found.names, found.item.id.0))
}

/// The dotted path of each mount.
pub(crate) fn mount_paths(bundle: &ApiBundleOwned) -> Vec<String> {
    let found = find_all(bundle).into_iter();
    found
        .map(|found| dotted(&found.names, &found.item.ident))
        .collect()
}

fn collect<'b>(
    bundle: &'b ApiBundleOwned,
    (level, decl): (&'b ApiLevelOwned, Option<&LifecycleDeclOwned>),
    path: &mut Vec<String>,
    found: &mut Vec<Found<'b>>,
) {
    for item in &level.items {
        let ApiItemKindOwned::Trait { .. } = item.kind else {
            continue;
        };
        let Ok(child) = item.get_as_level(bundle) else {
            continue;
        };
        if is_arming(bundle, child) {
            found.push(Found {
                names: path.clone(),
                item,
                level: child,
                is_held: decl.is_some_and(|decl| decl.none.is_none() && decl.hold.is_some()),
            });
        }
        path.push(item.ident.clone());
        collect(bundle, (child, item.lifecycle(bundle)), path, found);
        path.pop();
    }
}

/// The mount of the trait in a level with places.
pub(crate) struct Mount {
    /// Its item id.
    id: u32,
    /// The inside of a `#[cfg(..)]` under which it is left out.
    omitted: Option<TokenStream>,
    /// `motor_arming_state`, with the cfg it is left out under; `None` when it always is.
    state: Option<(Ident, Option<TokenStream>)>,
}

impl Mount {
    /// `names` are those on the way to the level that has `item`.
    pub(crate) fn new(
        item: &ApiItemOwned,
        child: &ApiLevelOwned,
        names: &[String],
        omissions: &Omissions,
    ) -> Self {
        let cfg_of = |omission: Option<&Omission>| match omission {
            Some(Omission::When(cfg)) => Some(cfg.clone()),
            _ => None,
        };
        let mut path = names.to_vec();
        path.push(item.ident.clone());
        let inside = omissions.level(&path);
        let state = child.items.iter().find(|item| item.ident == STATE);
        let state = state.and_then(|state| {
            let omission = inside.get(&state.id.0);
            let ident = format_ident!("{}_{STATE}", path.join("_"));
            (!matches!(omission, Some(Omission::Always))).then(|| (ident, cfg_of(omission)))
        });
        Mount {
            id: item.id.0,
            omitted: cfg_of(omissions.level(names).get(&item.id.0)),
            state,
        }
    }

    /// Whether the server has the property `state` of it.
    pub(crate) fn has_state(&self) -> bool {
        self.state.is_some()
    }

    /// Its entry in `ArmTable::items`.
    fn item(&self) -> TokenStream {
        let id = self.id;
        match &self.omitted {
            Some(cfg) => quote! { if cfg!(#cfg) { None } else { Some(#id) } },
            None => quote! { Some(#id) },
        }
    }
}

/// A level with places, as far as the trait needs it.
pub(crate) struct Armed<'a> {
    pub(crate) mount: Option<&'a Mount>,
    pub(crate) first: usize,
    pub(crate) elements: usize,
    pub(crate) in_array: bool,
    /// Of the level itself.
    pub(crate) cfg_attrs: &'a TokenStream,
}

/// `ARMING`, the getters of `state` and what tells its observers of a change. An API without the trait has the first
/// alone: its safe values are written when the device starts and goes down.
pub(crate) fn items(
    api_bundle: &CodegenBundle,
    cx: &ApiServerCGContext<'_>,
    server: &syn::Path,
    levels: &[Armed<'_>],
) -> TokenStream {
    let is_mounted = levels.iter().any(|level| level.mount.is_some());
    let of_trait = arming_trait(api_bundle, cx).filter(|_| is_mounted);
    let version = of_trait.as_ref().map(|(crate_idx, _)| {
        let version = &api_bundle
            .crate_version(*crate_idx)
            .expect("a trait of the API is of one of its crates")
            .version;
        let (major, minor, patch) = (version.major.0, version.minor.0, version.patch.0);
        quote! { Some(wire_weaver::ww_version::Version::new(#major, #minor, #patch)) }
    });
    let version = version.unwrap_or_else(|| quote! { None });
    let state_ty = of_trait.map(|(_, state_ty)| state_ty);
    let table = levels.iter().map(|level| {
        let cfg_attrs = level.cfg_attrs;
        let item = level
            .mount
            .map_or_else(|| quote! { None }, |mount| mount.item());
        quote! { #cfg_attrs #item }
    });
    let shown: Vec<_> = levels
        .iter()
        .filter_map(|level| {
            let mount = level.mount?;
            let (ident, omitted) = mount.state.as_ref()?;
            let not =
                |cfg: &Option<TokenStream>| cfg.as_ref().map(|cfg| quote! { #[cfg(not(#cfg))] });
            let (mount_attr, state_attr, of) = (not(&mount.omitted), not(omitted), level.cfg_attrs);
            Some((
                level,
                ident,
                quote! { #of #mount_attr #state_attr },
                omitted,
            ))
        })
        .collect();
    let getters = shown.iter().map(|(level, ident, cfg_attrs, _)| {
        let get = format_ident!("get_{ident}");
        let (first, elements) = (level.first as u32, level.elements as u32);
        let chain = maybe_quote(
            level.in_array,
            quote! { , index_chain: [ww_client_server::ResourceIndex; 1] },
        );
        let place = if level.in_array {
            quote! {
                match index_chain[0].get().0 {
                    element if element < #elements => {
                        wire_weaver::lifecycle::Place::new((#first + element) as u8)
                    }
                    _ => None,
                }
            }
        } else {
            quote! { wire_weaver::lifecycle::Place::new(#first as u8) }
        };
        quote! {
            #cfg_attrs
            fn #get(
                &self,
                _cx: &mut wire_weaver::Context<'_, impl Sized, impl Copy>
                #chain
            ) -> #state_ty {
                GetResult::Value(self.arming().state(#place))
            }
        }
    });
    let marks = shown
        .iter()
        // an item with a condition isn't observed
        .filter(|(level, ident, _, omitted)| {
            omitted.is_none()
                && level.mount.is_some_and(|mount| mount.omitted.is_none())
                && level.cfg_attrs.is_empty()
                && cx.observable.contains(&ident.to_string())
        })
        .map(|(level, ident, ..)| {
            let mark = mark_changed_ident(ident);
            let (first, elements) = (level.first as u32, level.elements as u32);
            if level.in_array {
                quote! {
                    for element in 0..#elements {
                        if changed & (1 << (#first + element)) != 0 {
                            self.#mark(ww_client_server::resource_path([element]));
                        }
                    }
                }
            } else {
                quote! {
                    if changed & (1 << #first) != 0 {
                        self.#mark();
                    }
                }
            }
        });
    let take_armed = maybe_quote(
        has_observed_state(api_bundle, &cx.observable),
        quote! {
            /// Marks the property `state` of every level that was armed or ended since the last call as changed.
            fn ww_take_armed(&mut self) {
                let changed = self.arming().take_changed();
                if changed == 0 {
                    return;
                }
                #(#marks)*
            }
        },
    );
    let accessor = maybe_quote(
        !shown.is_empty(),
        quote! {
            #[allow(dead_code)]
            impl #server {
                #(#getters)*
                #take_armed
            }
        },
    );
    quote! {
        /// The levels a program arms through `ww_arming::Arming` (SRV-122), for the firmware's one
        /// `static ARMS: ww_device::arming::Arms<{ PLACES }>`. A server that shows the property `state` hands it out
        /// with `fn arming(&self) -> &ww_device::arming::Arms<{ PLACES }>`.
        pub static ARMING: wire_weaver::lifecycle::ArmTable = wire_weaver::lifecycle::ArmTable {
            levels: WW_LEVELS,
            items: &[#(#table),*],
            version: #version,
        };

        #accessor
    }
}

/// Whether hosts of this server can observe `state` anywhere.
pub(crate) fn has_observed_state(
    bundle: &ApiBundleOwned,
    observable: &std::collections::BTreeSet<String>,
) -> bool {
    find_all(bundle).iter().any(|found| {
        let names = found.names.iter();
        let prefix: String = names.map(|name| format!("{name}_")).collect();
        observable.contains(&format!("{prefix}{}_{STATE}", found.item.ident))
    })
}

/// The crate of the trait, and what a getter of its `state` returns.
fn arming_trait(
    api_bundle: &CodegenBundle,
    cx: &ApiServerCGContext<'_>,
) -> Option<(u32, TokenStream)> {
    let level = find_all(api_bundle).into_iter().next()?.level;
    let state = level.items.iter().find(|item| item.ident == STATE)?;
    let ApiItemKindOwned::Property { ty, .. } = &state.kind else {
        return None;
    };
    let ty = cx.value_ty(api_bundle, ty, TyPos::Annotation);
    let detail = api_bundle.detail_arg();
    let returned = quote! { GetResult<#ty, wire_weaver::CommonError<'_ #detail>> };
    Some((level.crate_idx.0, returned))
}

/// The arm of a method of the trait, or of the whole mount when its `state` is left out: `id` is the one asked for.
pub(crate) fn refusal(id: TokenStream) -> TokenStream {
    quote! { ww_client_server::dispatch::write_arming_refused(wr, &d.before, #id) }
}

/// Whether the mount at `path` (its own name included) has no code of its own: `state` is left out.
pub(crate) fn is_bare(level: &ApiLevelOwned, path: &[String], omissions: &Omissions) -> bool {
    let inside = omissions.level(path);
    let state = level.items.iter().find(|item| item.ident == STATE);
    state.is_none_or(|state| matches!(inside.get(&state.id.0), Some(Omission::Always)))
}
