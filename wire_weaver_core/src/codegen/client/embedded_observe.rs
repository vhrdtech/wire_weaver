//! Observed properties of the async client of firmware (CLT-128): `observe_<name>(&STATIC, mode)` per property, for
//! one declared `+batched` also `sample_<name>(&STATIC, ..)`, and per level the function that passes the slots of its
//! updates.
//!
//! The rules of which property can be observed are those of the std client (`client/observe.rs`). A value that borrows
//! can't stay in a cell: such a property has no method, but its slot is passed.

use proc_macro2::{Ident, Span, TokenStream};
use quote::{format_ident, quote};
use ww_self::{ApiLevelOwned, TypeOwned};

use crate::codegen::CodegenBundle;
use crate::codegen::client::embedded::{Front, Method};
use crate::codegen::client::observe::observable_props;
use crate::codegen::client::request::LevelPath;
use crate::codegen::ty_def::{TyPos, ty_def};

/// Whether this property gets methods.
fn is_observed(method: &Method, ty: &TypeOwned) -> Option<bool> {
    let prop = observable_props(method.level)
        .into_iter()
        .find(|prop| prop.index == method.item.id.0)?;
    let has_cell = method.receiver.front == Front::Async
        && !method.path.is_in_array()
        && !method.is_lifetime(ty);
    has_cell.then_some(prop.batched)
}

/// The methods that observe a property.
pub(super) fn methods(method: &Method, ident: &Ident, ty: &TypeOwned) -> TokenStream {
    let Some(is_batched) = is_observed(method, ty) else {
        return quote! {};
    };
    let ty =
        ty_def(method.cx.api_bundle, ty, false, TyPos::Def).expect("a type the walker resolved");
    let docs = &method.item.docs;
    let observe = Ident::new("observe", Span::call_site());
    let chain = method.path.call(&observe, "path", false);
    let since = method.since();
    let this = &method.receiver.this;
    let index = method.item.id.0;
    let new = Ident::new(
        if is_batched { "batched" } else { "new" },
        Span::call_site(),
    );
    let property = quote! { ww_device::client::observe::Property::#new(#index, observed_slots) };
    let name = format_ident!("observe_{ident}");
    let samples = is_batched.then(|| {
        let name = format_ident!("sample_{ident}");
        quote! {
            #(#[doc = #docs])*
            ///
            /// Takes every sample, one per `every` (0 for all), at most `max_age` late. The loop asks the board, and
            /// again after a reconnect.
            pub fn #name<const BYTES: usize>(
                #this,
                samples: &'p ww_device::client::Samples<#ty, BYTES>,
                every: ww_device::client::ww_client_server::ww_si::Micros<UNib32>,
                max_age: ww_device::client::ww_client_server::ww_si::Micros<UNib32>,
            ) -> Result<
                ww_device::client::observe::SampleReader<'p, #ty>,
                ww_device::client::RouteError,
            > {
                #chain
                self.client.sample(samples, index_chain, #since, #property, every, max_age)
            }
        }
    });
    quote! {
        #(#[doc = #docs])*
        ///
        /// Observes the property: its static has the newest value. The loop asks the board, and again after a
        /// reconnect.
        pub fn #name(
            #this,
            observed: &'p ww_device::client::Observed<#ty>,
            mode: ww_device::client::ww_client_server::observe::ObserveMode,
        ) -> Result<
            ww_device::client::observe::Watch<'p, #ty>,
            ww_device::client::RouteError,
        > {
            #chain
            self.client.observe(observed, index_chain, #since, #property, mode)
        }
        #samples
    }
}

/// `observed_slots`, a `ww_device::client::observe::SlotReader`: passes the slots of the level's update in front of
/// one.
pub(super) fn slot_reader(
    api_bundle: &CodegenBundle,
    level: &ApiLevelOwned,
    path: &LevelPath,
) -> TokenStream {
    let props = observable_props(level);
    if props.is_empty() || path.is_in_array() {
        return quote! {};
    }
    let slots = props.iter().map(|prop| {
        let index = prop.index;
        let ty =
            ty_def(api_bundle, prop.ty, false, TyPos::Def).expect("a type the walker resolved");
        let ty = if prop.batched {
            quote! { ww_device::client::ww_client_server::observe::Batched<'i, #ty> }
        } else {
            ty
        };
        quote! {
            if until <= #index {
                return Ok(());
            }
            slots.read_slot::<#ty>(#index)?;
        }
    });
    quote! {
        /// Passes the slots of an update of this trait in front of the slot `until`.
        #[allow(dead_code)]
        fn observed_slots<'i>(
            slots: &mut wire_weaver::shrink_wrap::option_any_vec::OptionAnyVecIter<'i>,
            until: u32,
        ) -> Result<(), wire_weaver::shrink_wrap::Error> {
            #(#slots)*
            Ok(())
        }
    }
}
