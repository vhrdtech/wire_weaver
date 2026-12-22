//! A property's write on the server: the value decoded, then given to the handler or the field, and the answer.

use crate::codegen::CodegenBundle;
use crate::codegen::api_server::ApiServerCGContext;
use crate::codegen::index_chain::IndexChain;
use crate::codegen::server::observe::mark_changed_ident;
use crate::codegen::ty_def::TyPos;
use crate::codegen::util::{add_prefix, item_err_seq, maybe_quote_cl};
use crate::property_model::PropertyModelKind;
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use ww_self::TypeOwned;

/// The arm of a getter's or setter's error, `user_err` (STD-16): the API's own error written in place, a common error
/// as an error event. A property without an error type of its own fails with a common error only.
pub(crate) fn user_err_arm(
    api_bundle: &CodegenBundle,
    cx: &ApiServerCGContext<'_>,
    user_error_ty: Option<&TypeOwned>,
) -> TokenStream {
    let detail = api_bundle.detail_arg();
    let es_handler = item_err_seq("property", "HANDLER");
    let Some(ty) = user_error_ty else {
        return quote! {
            let common: wire_weaver::CommonError<'_ #detail> = user_err;
            ww_client_server::dispatch::common_error(wr, d, #es_handler, &common)
        };
    };
    let es = item_err_seq("property", "USER_ERROR");
    let user_err_ty = cx.value_ty(api_bundle, ty, TyPos::Annotation);
    let write_user_err = cx.write_value(quote! { user_err });
    let ser_user_err = cx.ser_growable(
        false,
        quote! {{
            ErrorBuilder::new(#es, wr).and_then(|builder| {
                #write_user_err?;
                builder.finish_with_kind(ErrorKindDiscriminants::UserBytes, wr)
            })
        }},
        &es,
    );
    quote! {
        let user_err: wire_weaver::Error<'_, #user_err_ty #detail> = user_err;
        match user_err {
            wire_weaver::Error::Api(user_err) => {
                #ser_user_err
                WrAction::WrittenErr
            }
            wire_weaver::Error::Common(c) => ww_client_server::dispatch::common_error(wr, d, #es_handler, &c),
        }
    }
}

/// `value`, a `value_ty`, from the `data` of a write; one that doesn't decode is answered `PropertyDesFailed`.
pub(crate) fn decode_write(cx: &ApiServerCGContext<'_>, value_ty: &TokenStream) -> TokenStream {
    let es = item_err_seq("property", "WRITE_DECODE");
    if cx.no_alloc {
        return quote! {
            let Some(value) = ww_client_server::dispatch::des::<#value_ty>(data.as_slice()) else {
                return ww_err(wr, d, #es, ErrorKindDiscriminants::PropertyDesFailed);
            };
        };
    }
    let des_value = cx.des_value(value_ty);
    quote! {
        let mut rd = BufReader::new(data.as_slice());
        let value = __ww_try!(wr, d, #des_value(&mut rd), #es, PropertyDesFailed);
    }
}

/// Gives the decoded `value` to the property's handler, or to its field and `changed_..` handler, and answers.
pub(crate) fn apply_write(
    api_bundle: &CodegenBundle,
    index_chain: IndexChain,
    cx: &ApiServerCGContext<'_>,
    ident: &Ident,
    user_error_ty: Option<&TypeOwned>,
) -> TokenStream {
    let prefixed_ident = add_prefix(cx.ident_prefix.as_ref(), ident);
    let chain_arg = index_chain.fun_argument_call();
    // SRV-57: an observed property is marked changed by the generated code after a successful write, so a host's own
    // write reaches every observer even when the handler doesn't mark it
    let mark_changed = maybe_quote_cl(cx.observable.contains(&prefixed_ident.to_string()), || {
        let mark_changed = mark_changed_ident(&prefixed_ident);
        // an element of a resource array is marked by its chain (API-63)
        quote! { self.#mark_changed(#chain_arg); }
    });
    let model = cx
        .property_model
        .pick(ident.to_string().as_str())
        .unwrap_or(PropertyModelKind::GetSet);
    match model {
        PropertyModelKind::GetSet => {
            let set_property = format_ident!("set_{prefixed_ident}");
            let set_call = cx.call(ident, quote! { self.#set_property(cx, #chain_arg value) });
            if cx.no_alloc {
                reply_set(api_bundle, cx, user_error_ty, &set_call, &mark_changed)
            } else {
                let ev_kind_builder = cx.prepare_event_kind_builder();
                let user_err_arm = user_err_arm(api_bundle, cx, user_error_ty);
                let es_handler = item_err_seq("property", "HANDLER");
                quote! {
                    match #set_call {
                        SetResult::Set => {
                            #mark_changed
                            #ev_kind_builder
                            WrAction::WrittenOk
                        },
                        SetResult::SetError(user_err) => {
                            // always send errors back, even if they won't reach a user call site, they will show up in logs
                            #user_err_arm
                        }
                        SetResult::Unimplemented => {
                            ww_err(wr, d, #es_handler, ErrorKindDiscriminants::Unimplemented)
                        }
                        SetResult::Failed(f) => ww_client_server::dispatch::failed(wr, d, #es_handler, &f),
                    }
                }
            }
        }
        PropertyModelKind::ValueOnChanged => {
            let indices = index_chain.array_indices();
            let changed_property = format_ident!("changed_{prefixed_ident}");
            let changed_call = cx.call(ident, quote! { self.#changed_property(cx, #chain_arg) });
            quote! {
                if self.#prefixed_ident #indices != value {
                    self.#prefixed_ident #indices = value;
                    #mark_changed
                    #changed_call;
                }
                ww_client_server::dispatch::reply_ok(wr, d)
            }
        }
    }
}

/// The setter's call and its answer through the shared reply paths of a `no_alloc` server (SRV-51), by whether the
/// property has a user error type.
fn reply_set(
    api_bundle: &CodegenBundle,
    cx: &ApiServerCGContext<'_>,
    user_error_ty: Option<&TypeOwned>,
    set_call: &TokenStream,
    mark_changed: &TokenStream,
) -> TokenStream {
    let detail = api_bundle.detail_arg();
    let (reply_set, result_ty) = match user_error_ty {
        Some(ty) => {
            let user_err_ty = cx.value_ty(api_bundle, ty, TyPos::Annotation);
            (
                quote! { ww_client_server::dispatch::reply_set },
                quote! { SetResult<wire_weaver::Error<'_, #user_err_ty #detail>> },
            )
        }
        None => (
            quote! { ww_client_server::dispatch::reply_set_common },
            quote! { SetResult<wire_weaver::CommonError<'_ #detail>> },
        ),
    };
    if mark_changed.is_empty() {
        return quote! {
            let result: #result_ty = #set_call;
            #reply_set(wr, d, result)
        };
    }
    // marked after the reply, so a set error borrowing `self` has ended
    quote! {
        let result: #result_ty = #set_call;
        let set = matches!(result, SetResult::Set);
        let action = #reply_set(wr, d, result);
        if set {
            #mark_changed
        }
        action
    }
}
