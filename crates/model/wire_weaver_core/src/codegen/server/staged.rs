//! Staged properties (API-66): `StagedState` with a shadow per `#[staged]` property, and `ww_commit`, which gives the
//! shadows' values to the handlers a plain write would have called.
//!
//! Generated only for an API with `#[staged]` properties: any other server answers a commit as a kind its items don't
//! take, with no code for it.

use crate::codegen::CodegenBundle;
use crate::codegen::api_server::{ApiServerCGContext, check_index};
use crate::codegen::index_chain::IndexChain;
use crate::codegen::omit::{Omission, Omissions};
use crate::codegen::server::property::apply_write;
use crate::codegen::ty_def::TyPos;
use crate::codegen::util::{add_prefix, dotted, fixed_err_seq, maybe_quote};
use convert_case::{Case, Casing};
use proc_macro2::{Ident, Span, TokenStream};
use quote::{format_ident, quote};
use ww_self::{ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, Multiplicity};

/// Elements of a staged property under a resource array that wait for a commit at the same time, unless
/// `staged_elements = K` says otherwise.
pub(crate) const DEFAULT_ELEMENTS: usize = 4;

/// The staged properties of an API, in declaration order.
pub(crate) struct Staged {
    props: Vec<Prop>,
    elements: usize,
}

/// One `#[staged]` property.
struct Prop {
    /// With the trait item chain prefix: its field in `StagedState`, its handlers' names
    prefixed: Ident,
    ty: TokenStream,
    /// The item ids on the way to it, `None` where an array's index goes
    at: Vec<Option<u32>>,
    /// Array indices in its chain
    depth: usize,
    /// `#[cfg(not(..))]` of the optional items on the way that are left out by a cfg
    cfg_attrs: TokenStream,
    /// `ww_commit_<name>`, and whether it is an `async fn`
    commit_fn: TokenStream,
    is_async: bool,
}

/// Where the walk is: what a level adds for the levels under it.
#[derive(Clone)]
struct At<'i> {
    cx: ApiServerCGContext<'i>,
    item_path: Vec<String>,
    level_name_chain: String,
    path: Vec<Option<u32>>,
    /// `valid_indices_<chain>_<array>` of every array on the way, outermost first
    valid: Vec<Ident>,
    index_chain: IndexChain,
    cfg_attrs: TokenStream,
}

impl At<'_> {
    /// The path to `item`, with its index when it is an array.
    fn enter(&mut self, item: &ApiItemOwned) {
        self.path.push(Some(item.id.0));
        if let Multiplicity::Array { .. } = item.multiplicity {
            self.path.push(None);
            self.valid.push(format_ident!(
                "valid_indices_{}_{}",
                self.level_name_chain,
                item.ident.to_case(Case::Snake)
            ));
            self.index_chain.increment_length();
        }
    }
}

impl Staged {
    /// The staged properties of the API `cx` generates a server of, or why one of them can't wait in a shadow.
    pub(crate) fn collect(
        api_bundle: &CodegenBundle,
        omissions: &Omissions,
        cx: &ApiServerCGContext<'_>,
        elements: Option<usize>,
    ) -> Result<Self, String> {
        let mut staged = Staged {
            props: vec![],
            elements: elements.unwrap_or(DEFAULT_ELEMENTS).max(1),
        };
        let root = At {
            cx: ApiServerCGContext {
                commit: true,
                ..cx.clone()
            },
            item_path: vec![],
            level_name_chain: "root".into(),
            path: vec![],
            valid: vec![],
            index_chain: IndexChain::new(),
            cfg_attrs: quote! {},
        };
        staged.walk(api_bundle, omissions, &api_bundle.root, &root)?;
        Ok(staged)
    }

    fn walk(
        &mut self,
        api_bundle: &CodegenBundle,
        omissions: &Omissions,
        level: &ApiLevelOwned,
        at: &At<'_>,
    ) -> Result<(), String> {
        let omitted = omissions.level(&at.item_path);
        for item in &level.items {
            let mut at = at.clone();
            match omitted.get(&item.id.0) {
                Some(Omission::Always) => continue,
                Some(Omission::When(cfg)) => at.cfg_attrs.extend(quote! { #[cfg(not(#cfg))] }),
                None => {}
            }
            if item.is_staged() {
                at.enter(item);
                self.props.push(prop(api_bundle, item, &at)?);
            } else if let ApiItemKindOwned::Trait { .. } = item.kind {
                at.enter(item);
                at.cx.push_suffix(&item.ident);
                at.item_path.push(item.ident.clone());
                at.level_name_chain = format!("{}_{}", at.level_name_chain, item.ident);
                let child = item
                    .get_as_level(api_bundle)
                    .map_err(|e| format!("`{}`: {e}", item.ident))?;
                self.walk(api_bundle, omissions, child, &at)?;
            }
        }
        Ok(())
    }

    pub(crate) fn is_enabled(&self) -> bool {
        !self.props.is_empty()
    }

    /// Whether `ww_commit` is an `async fn`: one of the handlers it calls is.
    pub(crate) fn is_async(&self) -> bool {
        self.props.iter().any(|p| p.is_async)
    }

    /// Shadows of `p`: one outside arrays.
    fn shadows(&self, p: &Prop) -> usize {
        if p.depth == 0 { 1 } else { self.elements }
    }

    /// `StagedState`, which the server struct keeps.
    pub(crate) fn items(&self) -> TokenStream {
        if !self.is_enabled() {
            return quote! {};
        }
        let cfg_attrs: Vec<_> = self.props.iter().map(|p| &p.cfg_attrs).collect();
        let fields: Vec<_> = self.props.iter().map(|p| &p.prefixed).collect();
        let tys = self.props.iter().map(|p| {
            let (ty, depth, shadows) = (&p.ty, p.depth, self.shadows(p));
            quote! { ww_client_server::staged::Shadows<#ty, #depth, #shadows> }
        });
        let docs = self.props.iter().map(|p| {
            let path: Vec<String> =
                p.at.iter()
                    .map(|id| id.map_or("[]".into(), |id| id.to_string()))
                    .collect();
            format!(" Written to `/{}` and not committed yet", path.join("/"))
        });
        quote! {
            /// Values written to `#[staged]` properties that wait for a commit (API-66). The server struct holds it
            /// and hands it out with `fn staged_state(&mut self) -> &mut StagedState`; `new` is `const`, so a
            /// firmware keeps it in a `static`.
            pub struct StagedState {
                #(
                    #[doc = #docs]
                    #cfg_attrs
                    pub #fields: #tys,
                )*
            }

            impl StagedState {
                /// Nothing staged.
                pub const fn new() -> Self {
                    StagedState {
                        #(#cfg_attrs #fields: ww_client_server::staged::Shadows::new(),)*
                    }
                }

                /// Forgets every staged value, e.g., when the host that staged it is gone: no handler runs.
                #[allow(dead_code)]
                pub fn clear(&mut self) {
                    #(#cfg_attrs self.#fields.clear();)*
                }

                /// Whether nothing waits for a commit.
                #[allow(dead_code)]
                pub fn is_empty(&self) -> bool {
                    let mut empty = true;
                    #(#cfg_attrs { empty &= self.#fields.is_empty(); })*
                    empty
                }
            }

            impl Default for StagedState {
                fn default() -> Self {
                    Self::new()
                }
            }
        }
    }

    /// `ww_commit` and one `ww_commit_<name>` per property, for the server's `impl` block.
    pub(crate) fn methods(&self, cx: &ApiServerCGContext<'_>) -> TokenStream {
        if !self.is_enabled() {
            return quote! {};
        }
        let maybe_async = maybe_quote(self.is_async(), quote! { async });
        let multi = cx.multi_req;
        let context_ty = cx.context_ty();
        let commits = self.props.iter().map(|p| {
            let Prop {
                prefixed,
                cfg_attrs,
                ..
            } = p;
            let at = p.at.iter().map(|id| match id {
                Some(id) => quote! { Some(#id) },
                None => quote! { None },
            });
            let commit_fn = commit_fn(prefixed);
            let maybe_await = maybe_quote(p.is_async, quote! { .await });
            let chain_arg = maybe_quote(p.depth != 0, quote! { element, });
            let commit = quote! {
                let action = self.#commit_fn(#chain_arg value, wr, &commit.dispatch(d), cx)#maybe_await;
                commit.applied(wr, action);
            };
            let commit = if p.depth == 0 {
                quote! {
                    if let Some((_, value)) = self.staged_state().#prefixed.take(d.path, AT) {
                        #commit
                    }
                }
            } else {
                let shadows = self.shadows(p);
                quote! {
                    for _ in 0..#shadows {
                        let Some((element, value)) = self.staged_state().#prefixed.take(d.path, AT) else {
                            break;
                        };
                        #commit
                    }
                }
            };
            quote! {
                #cfg_attrs
                {
                    const AT: &ww_client_server::staged::StagedAt = &[#(#at),*];
                    if commit.reaches(d, AT) {
                        #commit
                    }
                }
            }
        });
        let commit_fns = self.props.iter().map(|p| &p.commit_fn);
        quote! {
            /// Applies what is staged at or under the path, in declaration order (API-66): every handler runs, the
            /// first error is the answer.
            #maybe_async fn ww_commit(
                &mut self,
                wr: &mut BufWriter<'_>,
                d: &ww_client_server::dispatch::Dispatch<'_, #multi>,
                cx: &mut #context_ty,
            ) -> WrAction {
                let mut commit = ww_client_server::staged::Commit::new(d);
                #(#commits)*
                commit.finish(wr, d)
            }

            #(#commit_fns)*
        }
    }
}

/// `ww_commit_<name>` of a property.
fn commit_fn(prefixed: &Ident) -> Ident {
    format_ident!("ww_commit_{prefixed}")
}

/// `item` at `at`, entered already.
fn prop(api_bundle: &CodegenBundle, item: &ApiItemOwned, at: &At<'_>) -> Result<Prop, String> {
    let ApiItemKindOwned::Property {
        ty, write_err_ty, ..
    } = &item.kind
    else {
        return Err(format!("`{}` is #[staged] but not a property", item.ident));
    };
    let cx = &at.cx;
    let ident = Ident::new(&item.ident, Span::call_site());
    let prefixed = add_prefix(cx.ident_prefix.as_ref(), &ident);
    let borrows = api_bundle
        .is_lifetime(ty)
        .map_err(|e| format!("`{}`: {e}", item.ident))?;
    if cx.no_alloc && borrows {
        return Err(format!(
            "#[staged] property `{}`: its type borrows from the request (bytes, a string, a vector), which is gone \
             by the commit; use a type that owns its data (`ArrayVec`, an array) or a server with `no_alloc = false`",
            dotted(&at.item_path, &item.ident)
        ));
    }
    let value_ty = cx.value_ty(api_bundle, ty, TyPos::Static);
    let is_async = cx.handlers.is_async(&dotted(&cx.level_path, &item.ident))
        || (cx.async_valid_indices && !at.valid.is_empty());
    let maybe_async = maybe_quote(is_async, quote! { async });
    let name = commit_fn(&prefixed);
    let chain_def = at.index_chain.fun_argument_def();
    let checks = element_checks(&at.valid, cx);
    // the hold (SRV-118) may have ended, or the lock (CBUS-26) closed, since the value was staged
    let gate = cx.gate_of(item);
    let apply = apply_write(
        api_bundle,
        at.index_chain,
        cx,
        &ident,
        write_err_ty.as_ref(),
    );
    let multi = cx.multi_req;
    let context_ty = cx.context_ty();
    let cfg_attrs = &at.cfg_attrs;
    Ok(Prop {
        commit_fn: quote! {
            #cfg_attrs
            #maybe_async fn #name(
                &mut self,
                #chain_def
                value: #value_ty,
                wr: &mut BufWriter<'_>,
                d: &ww_client_server::dispatch::Dispatch<'_, #multi>,
                cx: &mut #context_ty,
            ) -> WrAction {
                #checks
                #gate
                #apply
            }
        },
        prefixed,
        ty: value_ty,
        at: at.path.clone(),
        depth: at.index_chain.len(),
        cfg_attrs: at.cfg_attrs.clone(),
        is_async,
    })
}

/// The indices of the element checked again, outermost first: it may have gone since its value was staged.
fn element_checks(valid: &[Ident], cx: &ApiServerCGContext<'_>) -> TokenStream {
    let mut checks = quote! {};
    let mut outer = IndexChain::new();
    for (i, valid_indices) in valid.iter().enumerate() {
        let check = check_index(valid_indices, outer, cx);
        let outer_def = maybe_quote(i != 0, {
            let indices = (0..i).map(|i| quote! { element[#i] });
            quote! { let index_chain = [#(#indices),*]; }
        });
        checks.extend(quote! {{
            let (element, index) = (&index_chain, index_chain[#i]);
            #outer_def
            #check
        }});
        outer.increment_length();
    }
    checks
}

/// Keeps the decoded `value` of a write in the property's shadow and answers `Written`.
pub(crate) fn stage_write(index_chain: IndexChain, prefixed: &Ident) -> TokenStream {
    let element = if index_chain.is_empty() {
        quote! { [] }
    } else {
        quote! { index_chain }
    };
    let es = fixed_err_seq("STAGED_FULL");
    quote! {
        match self.staged_state().#prefixed.stage(#element, value) {
            Ok(()) => ww_client_server::dispatch::reply_ok(wr, d),
            Err(ww_client_server::staged::ShadowsFull) => {
                ww_err(wr, d, #es, ErrorKindDiscriminants::Overloaded)
            }
        }
    }
}
