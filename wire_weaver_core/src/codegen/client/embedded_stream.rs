//! Streams of the async client of firmware (CLT-127): per stream `StreamOf` for its `Open` request, which names the
//! type of its items and its delivery, and the method that opens it on a `ww_device::client::Stream`.
//!
//! What needs `ww_device`'s feature `client-streams` is wrapped in its macro `__client_streams!`: an API with streams
//! compiles without it, and its client has no method for them then. A batched stream has none yet (CLT-132).

use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use ww_self::{Delivery, StreamFnRef, TypeOwned};

use crate::codegen::CodegenBundle;
use crate::codegen::client::embedded::{Borrows, Front, Method};
use crate::codegen::ty_def::{TyPos, ty_def};

/// The methods of a stream: `name(&STATIC, args)` and, when the device counts it, `name_status()`.
pub(super) fn methods(method: &Method, ident: &Ident, stream: &StreamFnRef<'_>) -> TokenStream {
    let status = (stream.delivery != Delivery::Plain).then(|| status(method, ident));
    // opened by the loop of an async client
    if method.receiver.front == Front::Blocking || stream.batched.is_some() {
        return quote! { #status };
    }
    let docs = &method.item.docs;
    let index = method.index_param();
    let (params, args) = method.args_at(ident, stream.args, TyPos::Arg);
    let chain = method.path.call(ident, "path", method.is_array());
    let since = method.since();
    let this = &method.receiver.this;
    quote! {
        ww_device::__client_streams! {
            #(#[doc = #docs])*
            ///
            /// Opens the stream on its static, which the loop has in its list: the loop sends the open, and again
            /// after a reconnect.
            pub fn #ident<const BYTES: usize, const ARGS: usize>(
                #this,
                stream: &'p ww_device::client::Stream<request::#ident::Open, BYTES, ARGS>
                #index #params
            ) -> Result<
                ww_device::client::stream::StreamReader<'p, request::#ident::Open>,
                ww_device::client::RouteError,
            > {
                #chain
                self.client.open_stream(stream, index_chain, #since, &#args)
            }
        }
        #status
    }
}

/// The state of a stream or a credit sink on the device.
pub(super) fn status(method: &Method, ident: &Ident) -> TokenStream {
    let docs = [format!(
        " Reads the state of `{ident}` on the device: open or not, session, positions."
    )];
    let borrows = Borrows {
        args: false,
        answer: false,
    };
    let name = format_ident!("{ident}_status");
    method.request(&docs, &name, "Status", quote! {}, quote! { () }, borrows)
}

/// `StreamOf` for the stream's `request::<ident>::Open`, beside the client struct of its level.
pub(super) fn stream_of(
    api_bundle: &CodegenBundle,
    ident: &Ident,
    stream: &StreamFnRef<'_>,
) -> TokenStream {
    if stream.batched.is_some() {
        return quote! {};
    }
    let delivery = match stream.delivery {
        Delivery::Plain => quote! { PlainStream },
        Delivery::Counted => quote! { CountedStream },
        Delivery::Reliable => quote! { ReliableStream },
    };
    let item = item_ty(api_bundle, stream.ty);
    quote! {
        ww_device::__client_streams! {
            impl ww_device::client::stream::StreamOf for request::#ident::Open {
                type Item<'i> = #item;
                type Delivery = ww_device::client::stream::#delivery;
            }
        }
    }
}

/// An item of a stream or a sink, its lifetime `'i`.
pub(super) fn item_ty(api_bundle: &CodegenBundle, ty: &TypeOwned) -> TokenStream {
    if ty
        .is_byte_slice(api_bundle)
        .expect("a type the walker resolved")
    {
        quote! { wire_weaver::shrink_wrap::tail_bytes::TailBytes<'i> }
    } else {
        ty_def(api_bundle, ty, false, TyPos::Def).expect("a type the walker resolved")
    }
}
