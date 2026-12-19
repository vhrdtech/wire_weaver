//! The promise client of an API's root local trait (CLT-102): its functions as `im_promise` promises for an immediate
//! mode UI, run on a runtime the client holds, the answer waking the UI. Generated where `ww_codegen!(crate :: Api,
//! local_trait = "Name", promise_client = "NamePromises")` is invoked; the API crate turns on wire_weaver's `promise`
//! feature.
//!
//! A call, read or write is a `Promise` of its `Result`'s two sides; a plain stream or a `+observe` property's values a
//! `Follow` of its items. Reads, `read` methods and the key lookups of a `keyed!` array are tried again after a
//! transient error, property writes too (they set a value); other methods are commands, sent once. A retry sends the
//! arguments again, so their types are `Clone`.
//!
//! Left out, and listed in the client's docs: nested levels, mount slots, sinks, resumes of counted streams and streams
//! that answer their open with a value; reach them through the trait object (`inner()`).
use crate::codegen::CodegenBundle;
use crate::codegen::local_trait::{LocalFn, LocalFnKind, TraitPaths, local_level};
use crate::transform::CratePaths;
use proc_macro2::{Ident, TokenStream};
use quote::quote;
use ww_self::Effects;

/// The promise client `name` of the local trait `root` of the API's root level.
pub fn gen_promise_client(
    api_bundle: &ww_self::ApiBundleOwned,
    crate_paths: &CratePaths,
    root: &Ident,
    name: &Ident,
) -> TokenStream {
    let api_bundle = &CodegenBundle::new(api_bundle, crate_paths);
    let paths = TraitPaths::Own { root };
    match promise_client(api_bundle, &paths, name) {
        Ok(ts) => ts,
        Err(e) => quote! { compile_error!(#e); },
    }
}

fn promise_client(
    api_bundle: &CodegenBundle,
    paths: &TraitPaths<'_>,
    name: &Ident,
) -> Result<TokenStream, String> {
    let level = &api_bundle.root;
    let local = local_level(api_bundle, level, true)?;
    let dyn_path = paths.path(api_bundle, level, true)?;
    let api_name = &level.trait_name;
    let runtime = quote! { wire_weaver::promise::im_promise::Runtime };
    let mut fns = vec![];
    let mut left_out: Vec<String> = local.skipped.clone();
    left_out.extend(
        local
            .accessors
            .iter()
            .map(|a| format!("`{}` (a level)", a.ident)),
    );
    for f in &local.fns {
        match promise_fn(level, &dyn_path, f) {
            Some(ts) => fns.push(ts),
            None => left_out.push(format!("`{}`", f.ident)),
        }
    }
    let mut docs = vec![
        format!(
            " The `{api_name}` API for an immediate mode UI (CLT-102): each function returns an `im_promise` promise, run on the client's runtime; its answer wakes the UI, dropping it cancels."
        ),
        format!(
            " Wraps any implementor of the local trait, local or a remote client, as an `Arc<dyn {dyn_path}>`."
        ),
    ];
    if !left_out.is_empty() {
        docs.push(String::new());
        docs.push(format!(
            " Not in this client: {}; call them on `inner()`.",
            left_out.join(", ")
        ));
    }
    let docs = docs.iter().map(|d| quote! { #[doc = #d] });
    Ok(quote! {
        #(#docs)*
        #[derive(Clone)]
        pub struct #name {
            inner: ::std::sync::Arc<dyn #dyn_path>,
            runtime: #runtime,
        }

        impl #name {
            /// Calls on `inner`, run on `runtime`.
            pub fn new(inner: ::std::sync::Arc<dyn #dyn_path>, runtime: #runtime) -> Self {
                Self { inner, runtime }
            }

            /// The implementation the promises call.
            pub fn inner(&self) -> &::std::sync::Arc<dyn #dyn_path> {
                &self.inner
            }

            /// The runtime the promises run on.
            pub fn runtime(&self) -> &#runtime {
                &self.runtime
            }

            #(#fns)*
        }
    })
}

/// One function of the client: a promise of a one-shot call, a follow of a plain stream, `None` for what the client
/// leaves out.
fn promise_fn(
    level: &ww_self::ApiLevelOwned,
    dyn_path: &TokenStream,
    f: &LocalFn,
) -> Option<TokenStream> {
    let ident = &f.ident;
    let output = &f.output;
    let defs = f.arg_defs();
    let names = f.arg_names();
    let call_name = format!("{}::{}", level.trait_name, ident);
    let docs = f.docs.iter().map(|d| quote! { #[doc = #d] });
    let make = quote! {
        let inner = ::std::sync::Arc::clone(&self.inner);
        move || {
            let inner = ::std::sync::Arc::clone(&inner);
            #(let #names = ::core::clone::Clone::clone(&#names);)*
            async move {
                let cx = wire_weaver::CallContext::local();
                #dyn_path::#ident(&*inner, &cx, #(#names),*).await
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
            if !opens_plain_stream(output) {
                return None;
            }
            let follow = quote! { wire_weaver::promise::im_promise::Follow };
            let item = quote! { <#output as wire_weaver::promise::Opens>::Item };
            return Some(quote! {
                #(#docs)*
                pub fn #ident(&self, #(#defs),*) -> #follow<#item> {
                    let open = { #make };
                    let mut open = open;
                    #follow::spawn(&self.runtime, #call_name, move || wire_weaver::promise::opened(open()))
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

/// A stream whose open answers only the stream: `Result<ItemStream<T>, Error>`, not a value beside it.
fn opens_plain_stream(output: &TokenStream) -> bool {
    output
        .to_string()
        .replace(' ', "")
        .starts_with("Result<wire_weaver::call::ItemStream<")
}
