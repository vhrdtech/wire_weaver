//! The promise client of an API's root local trait (CLT-102): its functions as `im_promise` promises for an immediate
//! mode UI, run on a runtime the client holds, the answer waking the UI. Generated where `ww_codegen!(crate :: Api,
//! local_trait = "Name", promise_client = "NamePromises")` is invoked; the API crate turns on wire_weaver's `promise`
//! feature.
//!
//! A call, read or write is a `Promise` of its `Result`'s two sides; a stream or a `+observe` property's values a
//! `Follow` of its items. Reads, `read` methods and the key lookups of a `keyed!` array are tried again after a
//! transient error, property writes too (they set a value); other methods are commands, sent once. A retry sends the
//! arguments again, so their types are `Clone`.
//!
//! Every call carries the client's `CallContext`, the caller's. A nested level is a sub-client, `NamePromisesSub` for
//! the level `sub`, holding the root's trait object and the indices on its way: each try reaches the level through the
//! accessors again, a missing element of an array failing the call.
//!
//! A stream whose open answers a value beside it gives that value as its first item. Left out, and listed in each
//! client's docs: mount slots, sinks and resumes of counted streams; reach them through the trait object (`inner()`).
//! A hold on a level is a promise by the `take_promise` of the generated client's `hold()` (SRV-118): the crate of this
//! client doesn't depend on the client runtime.
use crate::codegen::CodegenBundle;
use crate::codegen::local_trait::{LocalFn, LocalFnKind, TraitPaths, local_level};
use crate::transform::CratePaths;
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use ww_self::Effects;

/// The promise client `name` of the local trait `root` of the API's root level, and the sub-clients of its nested
/// levels.
pub fn gen_promise_client(
    api_bundle: &ww_self::ApiBundleOwned,
    crate_paths: &CratePaths,
    root: &Ident,
    name: &Ident,
) -> TokenStream {
    let api_bundle = &CodegenBundle::new(api_bundle, crate_paths);
    let paths = TraitPaths::Own { root };
    let client = Client {
        api_bundle,
        paths: &paths,
        root_name: name,
    };
    let mut out = TokenStream::new();
    match client.level(&api_bundle.root, name, &[], &mut out) {
        Ok(()) => out,
        Err(e) => quote! { compile_error!(#e); },
    }
}

/// One step from the root to a nested level: the parent's companion trait, its accessor, an array's index type.
#[derive(Clone)]
struct Step {
    parent_dyn: TokenStream,
    accessor: Ident,
    index: Option<TokenStream>,
}

impl Step {
    /// The field of a sub-client holding the index of step `k`.
    fn index_field(k: usize) -> Ident {
        format_ident!("index_{k}")
    }
}

/// What every level's client is generated from.
struct Client<'a> {
    api_bundle: &'a CodegenBundle<'a>,
    paths: &'a TraitPaths<'a>,
    root_name: &'a Ident,
}

impl Client<'_> {
    /// The client `name` of `level`, reached from the root by `steps`, then the clients of its nested levels.
    fn level(
        &self,
        level: &ww_self::ApiLevelOwned,
        name: &Ident,
        steps: &[Step],
        out: &mut TokenStream,
    ) -> Result<(), String> {
        let local = local_level(self.api_bundle, level, true)?;
        let root_dyn = self
            .paths
            .path(self.api_bundle, &self.api_bundle.root, true)?;
        let dyn_path = self.paths.path(self.api_bundle, level, true)?;
        let runtime = quote! { wire_weaver::promise::im_promise::Runtime };
        let indices = steps
            .iter()
            .enumerate()
            .filter_map(|(k, s)| s.index.as_ref().map(|ty| (Step::index_field(k), ty)))
            .collect::<Vec<_>>();
        let index_names = indices.iter().map(|(f, _)| f).collect::<Vec<_>>();
        let index_defs = indices.iter().map(|(f, ty)| quote! { #f: #ty });

        let mut fns = vec![];
        let mut left_out: Vec<String> = local.skipped.clone();
        for a in &local.accessors {
            let child = format_ident!("{name}{}", a.assoc);
            let mut child_steps = steps.to_vec();
            child_steps.push(Step {
                parent_dyn: dyn_path.clone(),
                accessor: a.ident.clone(),
                index: a.index.clone(),
            });
            self.level(a.level, &child, &child_steps, out)?;
            let ident = &a.ident;
            let docs = a.docs.iter().map(|d| quote! { #[doc = #d] });
            let (index_def, index_init) = match &a.index {
                Some(ty) => {
                    let field = Step::index_field(steps.len());
                    (quote! { index: #ty }, quote! { #field: index, })
                }
                None => (quote! {}, quote! {}),
            };
            fns.push(quote! {
                #(#docs)*
                pub fn #ident(&self, #index_def) -> #child {
                    #child {
                        inner: ::std::sync::Arc::clone(&self.inner),
                        runtime: ::core::clone::Clone::clone(&self.runtime),
                        cx: self.cx,
                        #(#index_names: ::core::clone::Clone::clone(&self.#index_names),)*
                        #index_init
                    }
                }
            });
        }
        for f in &local.fns {
            match promise_fn(level, &dyn_path, steps, f) {
                Some(ts) => fns.push(ts),
                None => left_out.push(format!("`{}`", f.ident)),
            }
        }

        let api_name = &level.trait_name;
        let root_name = self.root_name;
        let mut docs = if steps.is_empty() {
            vec![
                format!(
                    " The `{api_name}` API for an immediate mode UI (CLT-102): each function returns an `im_promise` promise, run on the client's runtime with the client's `CallContext`; its answer wakes the UI, dropping it cancels."
                ),
                format!(
                    " Wraps any implementor of the local trait, local or a remote client, as an `Arc<dyn {root_dyn}>`. A nested level is a sub-client, from its accessor."
                ),
            ]
        } else {
            let path = steps
                .iter()
                .map(|s| match s.index {
                    Some(_) => format!("{}[]", s.accessor),
                    None => s.accessor.to_string(),
                })
                .collect::<Vec<_>>()
                .join(".");
            vec![format!(
                " The level `{path}` (`{api_name}`) of [`{root_name}`]: each try reaches it through the accessors again, a missing element failing the call."
            )]
        };
        if !left_out.is_empty() {
            docs.push(String::new());
            docs.push(format!(
                " Not in this client: {}; call them on `inner()`.",
                left_out.join(", ")
            ));
        }
        let docs = docs.iter().map(|d| quote! { #[doc = #d] });
        let new = steps.is_empty().then(|| {
            quote! {
                /// Calls on `inner` with `cx`, run on `runtime`.
                pub fn new(
                    inner: ::std::sync::Arc<dyn #root_dyn>,
                    runtime: #runtime,
                    cx: wire_weaver::CallContext,
                ) -> Self {
                    Self { inner, runtime, cx }
                }

                /// Runs the calls `make` builds from the root's implementation and the client's context, as one
                /// promise on the client's runtime, as `spec` says: a read of several calls, answered together.
                /// `make` builds them again for each try.
                pub fn run<T, E, M, F>(
                    &self,
                    spec: wire_weaver::promise::im_promise::Spec<E>,
                    mut make: M,
                ) -> wire_weaver::promise::im_promise::Promise<T, E>
                where
                    T: wire_weaver::promise::im_promise::MaybeSend + 'static,
                    E: wire_weaver::promise::im_promise::MaybeSend + 'static,
                    M: FnMut(::std::sync::Arc<dyn #root_dyn>, wire_weaver::CallContext) -> F
                        + wire_weaver::promise::im_promise::MaybeSend
                        + 'static,
                    F: ::core::future::Future<Output = Result<T, E>>
                        + wire_weaver::promise::im_promise::MaybeSend
                        + 'static,
                {
                    let inner = ::std::sync::Arc::clone(&self.inner);
                    let cx = self.cx;
                    wire_weaver::promise::im_promise::Promise::call(&self.runtime, spec, move || {
                        make(::std::sync::Arc::clone(&inner), cx)
                    })
                }
            }
        });
        out.extend(quote! {
            #(#docs)*
            #[derive(Clone)]
            pub struct #name {
                inner: ::std::sync::Arc<dyn #root_dyn>,
                runtime: #runtime,
                cx: wire_weaver::CallContext,
                #(#index_defs,)*
            }

            impl #name {
                #new

                /// The root's implementation the promises call.
                pub fn inner(&self) -> &::std::sync::Arc<dyn #root_dyn> {
                    &self.inner
                }

                /// The runtime the promises run on.
                pub fn runtime(&self) -> &#runtime {
                    &self.runtime
                }

                /// The context every call carries.
                pub fn context(&self) -> &wire_weaver::CallContext {
                    &self.cx
                }

                /// The same client, its calls carrying `cx`.
                #[must_use]
                pub fn with_context(mut self, cx: wire_weaver::CallContext) -> Self {
                    self.cx = cx;
                    self
                }

                #(#fns)*
            }
        });
        Ok(())
    }
}

/// One function of a level's client: a promise of a one-shot call, a follow of a stream, `None` for what the
/// client leaves out.
fn promise_fn(
    level: &ww_self::ApiLevelOwned,
    dyn_path: &TokenStream,
    steps: &[Step],
    f: &LocalFn,
) -> Option<TokenStream> {
    let ident = &f.ident;
    let output = &f.output;
    let defs = f.arg_defs();
    let names = f.arg_names();
    let call_name = format!("{}::{}", level.trait_name, ident);
    let docs = f.docs.iter().map(|d| quote! { #[doc = #d] });
    let index_names = steps
        .iter()
        .enumerate()
        .filter(|(_, s)| s.index.is_some())
        .map(|(k, _)| Step::index_field(k))
        .collect::<Vec<_>>();
    let mut reach = vec![];
    let mut at = quote! { &*inner };
    for (k, s) in steps.iter().enumerate() {
        let (parent, accessor) = (&s.parent_dyn, &s.accessor);
        let level = format_ident!("level_{k}");
        reach.push(match s.index {
            Some(_) => {
                let index = Step::index_field(k);
                quote! { let #level = #parent::#accessor(#at, #index)?; }
            }
            None => quote! { let #level = #parent::#accessor(#at); },
        });
        at = quote! { &*#level };
    }
    let make = quote! {
        let inner = ::std::sync::Arc::clone(&self.inner);
        let cx = self.cx;
        #(let #index_names = ::core::clone::Clone::clone(&self.#index_names);)*
        move || {
            let inner = ::std::sync::Arc::clone(&inner);
            #(let #index_names = ::core::clone::Clone::clone(&#index_names);)*
            #(let #names = ::core::clone::Clone::clone(&#names);)*
            async move {
                #(#reach)*
                #dyn_path::#ident(#at, &cx, #(#names),*).await
            }
        }
    };
    let promise = quote! { wire_weaver::promise::im_promise::Promise };
    let spec = quote! { wire_weaver::promise::im_promise::Spec };
    let answer = quote! { wire_weaver::promise::Answer };
    let read_only = level
        .items
        .get(f.item)
        .is_some_and(|item| item.effects() == Effects::READ);
    let spec = match f.kind {
        LocalFnKind::Read | LocalFnKind::ValidIndices | LocalFnKind::IndexOf | LocalFnKind::Key => {
            quote! { #spec::read(#call_name) }
        }
        LocalFnKind::Method if read_only => quote! { #spec::read(#call_name) },
        LocalFnKind::Method => quote! { #spec::command(#call_name) },
        LocalFnKind::Write => quote! { #spec::command(#call_name).idempotent() },
        LocalFnKind::Stream | LocalFnKind::Observe | LocalFnKind::Keys => {
            if !opens_stream(output) {
                return None;
            }
            let follow = quote! { wire_weaver::promise::im_promise::Follow };
            let item = quote! { <#output as wire_weaver::promise::Opens>::Item };
            return Some(quote! {
                #(#docs)*
                pub fn #ident(&self, #(#defs),*) -> #follow<#item> {
                    let open = { #make };
                    let mut open = open;
                    #follow::spawn(&self.runtime, #call_name, move || <#output as wire_weaver::promise::Opens>::opened(open()))
                }
            });
        }
        LocalFnKind::StreamResume | LocalFnKind::Sink | LocalFnKind::Mount => return None,
    };
    Some(quote! {
        #(#docs)*
        pub fn #ident(&self, #(#defs),*) -> #promise<<#output as #answer>::Ok, <#output as #answer>::Err> {
            #promise::call(&self.runtime, #spec, { #make })
        }
    })
}

/// A stream whose open answers the stream, `Result<ItemStream<T>, Error>`, or a value beside it,
/// `Result<Result<(A, ItemStream<T>), E>, Error>`: what [wire_weaver::promise::Opens] covers.
fn opens_stream(output: &TokenStream) -> bool {
    let output: String = output.to_string().split_whitespace().collect();
    output.starts_with("Result<wire_weaver::call::ItemStream<")
        || ((output.starts_with("Result<Result<(") || output.starts_with("Result<("))
            && output.contains(",wire_weaver::call::ItemStream<"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_with_and_without_an_open_value_are_followed() {
        let plain =
            quote! { Result<wire_weaver::call::ItemStream<Level>, wire_weaver::call::Error> };
        let answered = quote! { Result<Result<(Level, wire_weaver::call::ItemStream<Level>), PlantError>, wire_weaver::call::Error> };
        let valued = quote! { Result<(Level, wire_weaver::call::ItemStream<Level>), wire_weaver::call::Error> };
        assert!(opens_stream(&valued), "{valued}");
        let resumed = quote! { Result<(), wire_weaver::call::Error> };
        assert!(opens_stream(&plain), "{plain}");
        assert!(opens_stream(&answered), "{answered}");
        let broken = "Result < Result <\n(crate :: Level, wire_weaver :: call :: ItemStream < crate :: Level >), crate\n:: PlantError > , wire_weaver :: call :: Error >";
        let broken: TokenStream = broken.parse().expect("a type");
        assert!(opens_stream(&broken), "printed over lines: {broken}");
        assert!(!opens_stream(&resumed), "{resumed}");
    }
}
