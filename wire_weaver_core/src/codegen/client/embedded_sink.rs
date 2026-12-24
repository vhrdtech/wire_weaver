//! Sinks of the async client of firmware (CLT-129): per sink `SinkOf` for its `request::<name>::Sink`, which names the
//! type of its items and its flow control, and the methods that open it: `name(&STATIC)` for a
//! `ww_device::client::Sink`, and for a credit sink of bytes `name_from(&STATIC)` for a `ww_device::client::SinkFrom`.
//!
//! In `ww_device::__client_streams!`, as the streams.

use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use ww_self::TypeOwned;

use crate::codegen::CodegenBundle;
use crate::codegen::client::embedded::{Front, Method};
use crate::codegen::client::embedded_stream::{item_ty, status};

/// A sink of the API.
#[derive(Copy, Clone)]
pub(super) struct SinkItem<'a> {
    pub(super) ty: &'a TypeOwned,
    pub(super) is_credit: bool,
}

impl SinkItem<'_> {
    fn is_bytes(&self, api_bundle: &CodegenBundle) -> bool {
        self.ty
            .is_byte_slice(api_bundle)
            .expect("a type the walker resolved")
    }
}

/// The methods of a sink.
pub(super) fn methods(method: &Method, ident: &Ident, sink: SinkItem) -> TokenStream {
    let status = sink.is_credit.then(|| status(method, ident));
    if method.receiver.front == Front::Blocking {
        return quote! { #status };
    }
    let docs = &method.item.docs;
    let index = method.index_param();
    let chain = method.path.call(ident, "path", method.is_array());
    let since = method.since();
    let this = &method.receiver.this;
    let from = (sink.is_credit && sink.is_bytes(method.cx.api_bundle)).then(|| {
        let name = format_ident!("{ident}_from");
        quote! {
            #(#[doc = #docs])*
            ///
            /// Opens the sink on its static, whose function gives the bytes when they are sent.
            pub fn #name<F: ww_device::client::sink::SinkSource, const BYTES: usize, const ITEMS: usize>(
                #this,
                sink: &'p ww_device::client::SinkFrom<request::#ident::Sink, F, BYTES, ITEMS>
                #index
            ) -> Result<ww_device::client::sink::SinkFeed<'p>, ww_device::client::RouteError> {
                #chain
                self.client.open_sink_from(sink, index_chain, #since)
            }
        }
    });
    quote! {
        ww_device::__client_streams! {
            #(#[doc = #docs])*
            ///
            /// Opens the sink on its static, which the loop has in its list: the loop sends the open and the items,
            /// and opens it again after a reconnect.
            pub fn #ident<const BYTES: usize, const ITEMS: usize>(
                #this,
                sink: &'p ww_device::client::Sink<request::#ident::Sink, BYTES, ITEMS>
                #index
            ) -> Result<
                ww_device::client::sink::SinkWriter<'p, request::#ident::Sink>,
                ww_device::client::RouteError,
            > {
                #chain
                self.client.open_sink(sink, index_chain, #since)
            }

            #from
        }
        #status
    }
}

/// `SinkOf` for the sink's `request::<ident>::Sink`, beside the client struct of its level.
pub(super) fn sink_of(api_bundle: &CodegenBundle, ident: &Ident, sink: SinkItem) -> TokenStream {
    let item = item_ty(api_bundle, sink.ty);
    let flow = if sink.is_credit {
        quote! { CreditSink }
    } else {
        quote! { PlainSink }
    };
    let is_bytes = sink.is_bytes(api_bundle);
    quote! {
        ww_device::__client_streams! {
            impl ww_device::client::sink::SinkOf for request::#ident::Sink {
                type Item<'i> = #item;
                type Flow = ww_device::client::sink::#flow;
                const IS_BYTES: bool = #is_bytes;
            }
        }
    }
}
