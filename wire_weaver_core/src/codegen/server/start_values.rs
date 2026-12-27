//! `write_start_values` of a server without holds (SRV-118): what a table of holds would write when the device starts.
//!
//! The values go to the handlers past the checks of the levels, a parent's before its children's. Every valid element
//! of an array gets its value: without a table there are no places to run out of.

use crate::codegen::CodegenBundle;
use crate::codegen::api_server::ApiServerCGContext;
use crate::codegen::index_chain::IndexChain;
use crate::codegen::server::property::{apply_write, decode_write};
use crate::codegen::ty_def::TyPos;
use crate::codegen::util::{add_prefix, dotted, maybe_quote};
use proc_macro2::{Ident, Span, TokenStream};
use quote::{format_ident, quote};
use ww_self::TypeOwned;

/// A property with a value for the start of the device.
pub(super) struct StartValue {
    pub(super) ident: String,
    pub(super) ty: TypeOwned,
    pub(super) write_err_ty: Option<TypeOwned>,
    /// The const beside its trait.
    pub(super) value: TokenStream,
    /// `#[cfg(not(..))]` of the property, when a cfg leaves it out.
    pub(super) cfg_attrs: TokenStream,
}

/// The level of some [StartValue]s.
pub(super) struct StartLevel<'a> {
    /// Names of the trait items on the way.
    pub(super) names: Vec<String>,
    /// `valid_indices_<chain>_<array>` of the array it is under or is.
    pub(super) array: Option<&'a Ident>,
    pub(super) cfg_attrs: &'a TokenStream,
    pub(super) values: Vec<&'a StartValue>,
}

/// `write_start_values` and a `fn` for each value, nothing without one. `levels` are parents first.
pub(super) fn write_start_values(
    api_bundle: &CodegenBundle,
    cx: &ApiServerCGContext<'_>,
    server: &syn::Path,
    levels: &[StartLevel<'_>],
) -> TokenStream {
    if levels.iter().all(|level| level.values.is_empty()) {
        return quote! {};
    }
    let (mut writes, mut fns) = (quote! {}, quote! {});
    for level in levels {
        let (level_writes, level_fns) = level_values(api_bundle, cx, level);
        writes.extend(level_writes);
        fns.extend(level_fns);
    }
    let maybe_async = maybe_quote(cx.use_async, quote! { async });
    let out_trait = if cx.use_async {
        quote! { wire_weaver::EventOut }
    } else {
        quote! { wire_weaver::BlockingEventOut }
    };
    let medium_ty = &cx.medium_ty;
    let multi = cx.multi_req;
    let split = maybe_quote(
        !cx.no_alloc,
        quote! {
            let half = scratch.len() / 2;
            let (value_buf, scratch) = scratch.split_at_mut(half);
        },
    );
    quote! {
        impl #server {
            /// Writes the `start` values of the API through the handlers, those of a level that requires a hold too.
            ///
            /// This server has no holds (`holds = false`), so nothing else writes them: call it once when the device
            /// starts, before a host can reach it. `out` takes the events of the handlers, `scratch` their answers.
            ///
            /// # Errors
            ///
            /// When a handler refused its value. The others were written.
            pub(crate) #maybe_async fn write_start_values(
                &mut self,
                scratch: &mut [u8],
                out: &mut impl #out_trait,
                medium: #medium_ty,
            ) -> Result<(), ww_client_server::dispatch::StartNotWritten> {
                #split
                let request = ww_client_server::dispatch::own_request();
                let mut wr = BufWriter::new(scratch);
                let d = ww_client_server::dispatch::Dispatch::<'_, #multi> {
                    request: &request,
                    path: &[],
                    before: wr.save_state(),
                    in_multi: false,
                };
                let mut cx = wire_weaver::Context::new(0, medium, out);
                let mut written = Ok(());
                #writes
                written
            }

            #fns
        }
    }
}

/// The calls that write the values of `level`, and the `fn`s they call.
fn level_values(
    api_bundle: &CodegenBundle,
    cx: &ApiServerCGContext<'_>,
    level: &StartLevel<'_>,
) -> (TokenStream, TokenStream) {
    let mut at = cx.clone();
    for name in &level.names {
        at.push_suffix(name);
    }
    let mut index_chain = IndexChain::new();
    if level.array.is_some() {
        index_chain.increment_length();
    }
    let (mut writes, mut fns) = (quote! {}, quote! {});
    for value in &level.values {
        let (write, write_fn) = value_write(api_bundle, &at, index_chain, level, value);
        writes.extend(write);
        fns.extend(write_fn);
    }
    let level_cfg = level.cfg_attrs;
    let Some(valid) = level.array else {
        return (quote! { #level_cfg { #writes } }, fns);
    };
    let maybe_await = maybe_quote(cx.async_valid_indices, quote! { .await });
    let writes = quote! {
        #level_cfg
        for n in 0usize.. {
            let Some(element) = ww_nth_index(&self.#valid()#maybe_await, n) else {
                break;
            };
            let index_chain = ww_client_server::resource_path([element]);
            #writes
        }
    };
    (writes, fns)
}

fn value_write(
    api_bundle: &CodegenBundle,
    cx: &ApiServerCGContext<'_>,
    index_chain: IndexChain,
    level: &StartLevel<'_>,
    of: &StartValue,
) -> (TokenStream, TokenStream) {
    let StartValue {
        ident: name,
        ty,
        write_err_ty,
        value,
        cfg_attrs,
    } = of;
    let ident = Ident::new(name, Span::call_site());
    let write_fn = format_ident!("ww_start_{}", add_prefix(cx.ident_prefix.as_ref(), &ident));
    let path = dotted(&level.names, name);
    let is_async = cx.handlers.is_async(&path);
    let maybe_async = maybe_quote(is_async, quote! { async });
    let maybe_await = maybe_quote(is_async, quote! { .await });
    let (chain_def, chain_arg) = (
        index_chain.fun_argument_def(),
        index_chain.fun_argument_call(),
    );
    let context_ty = cx.context_ty();
    let multi = cx.multi_req;
    let level_cfg = level.cfg_attrs;
    let apply = apply_write(api_bundle, index_chain, cx, &ident, write_err_ty.as_ref());
    let not_written = quote! {
        ww_client_server::dispatch::StartNotWritten::note(&mut written, #path);
    };
    let write = quote! {
        wr.restore_state(d.before);
        if let WrAction::WrittenErr | WrAction::Failed(_) =
            self.#write_fn(#chain_arg value, &mut wr, &d, &mut cx)#maybe_await
        {
            #not_written
        }
    };
    // the handlers of a server with alloc take an owned value: made as from a request
    let (arg, decode, write) = if cx.no_alloc {
        let value_ty = cx.value_ty(api_bundle, ty, TyPos::Annotation);
        (
            quote! { value: #value_ty },
            quote! {},
            quote! { let value = #value; #write },
        )
    } else {
        let decode = decode_write(cx, &cx.value_ty(api_bundle, ty, TyPos::Expr));
        let write = quote! {
            match #value.to_ww_bytes(value_buf) {
                Ok(value) => {
                    let value = TailBytes(value);
                    #write
                }
                Err(_) => { #not_written }
            }
        };
        (quote! { data: TailBytes<'_> }, decode, write)
    };
    let write_fn = quote! {
        #level_cfg
        #cfg_attrs
        #[allow(dead_code, unused_variables)]
        #maybe_async fn #write_fn(
            &mut self,
            #chain_def
            #arg,
            wr: &mut BufWriter<'_>,
            d: &ww_client_server::dispatch::Dispatch<'_, #multi>,
            cx: &mut #context_ty,
        ) -> WrAction {
            #decode
            #apply
        }
    };
    (quote! { #cfg_attrs { #write } }, write_fn)
}
