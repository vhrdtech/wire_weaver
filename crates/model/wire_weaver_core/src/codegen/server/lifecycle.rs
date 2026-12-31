//! Lifecycle of a server's levels (API-85, SRV-118): what `#[lifecycle(..)]` and `#[safe(..)]` generate.
//!
//! Generated only for an API with a declaration: any other server has no code and no data for it.

use exact_units::Millis;
use proc_macro2::TokenStream;
use quote::quote;
use shrink_wrap::UNib32;
use ww_self::{HoldDecl, LifecycleDeclOwned, SafeDeclOwned, StepsDeclOwned};

/// `decl` as an expression of `Option<ww_self::LifecycleDeclOwned>`.
pub(crate) fn decl_tokens(decl: Option<&LifecycleDeclOwned>) -> TokenStream {
    let Some(LifecycleDeclOwned { hold, steps, none }) = decl else {
        return quote! { None };
    };
    let hold = match hold {
        Some(HoldDecl {
            required,
            keep_going,
            time,
            time_max,
        }) => {
            let time = millis_tokens(*time);
            let time_max = match time_max {
                Some(max) => {
                    let max = millis_tokens(*max);
                    quote! { Some(#max) }
                }
                None => quote! { None },
            };
            quote! {
                Some(wire_weaver::ww_self::HoldDecl {
                    required: #required,
                    keep_going: #keep_going,
                    time: #time,
                    time_max: #time_max,
                })
            }
        }
        None => quote! { None },
    };
    let steps = match steps {
        Some(StepsDeclOwned { what, limit }) => {
            let limit = millis_tokens(*limit);
            quote! {
                Some(wire_weaver::ww_self::StepsDeclOwned {
                    what: ::std::string::String::from(#what),
                    limit: #limit,
                })
            }
        }
        None => quote! { None },
    };
    let none = text_tokens(none.as_deref());
    quote! {
        Some(wire_weaver::ww_self::LifecycleDeclOwned { hold: #hold, steps: #steps, none: #none })
    }
}

/// `safe` as an expression of `Option<ww_self::SafeDeclOwned>`.
pub(crate) fn safe_tokens(safe: Option<&SafeDeclOwned>) -> TokenStream {
    let Some(SafeDeclOwned {
        lost,
        closed,
        going_down,
        start,
    }) = safe
    else {
        return quote! { None };
    };
    let [lost, closed, going_down, start] =
        [lost, closed, going_down, start].map(|value| text_tokens(value.as_deref()));
    quote! {
        Some(wire_weaver::ww_self::SafeDeclOwned {
            lost: #lost,
            closed: #closed,
            going_down: #going_down,
            start: #start,
        })
    }
}

fn text_tokens(text: Option<&str>) -> TokenStream {
    match text {
        Some(text) => quote! { Some(::std::string::String::from(#text)) },
        None => quote! { None },
    }
}

fn millis_tokens(time: Millis<UNib32>) -> TokenStream {
    let ms = time.get().0;
    quote! {
        wire_weaver::ww_self::exact_units::Millis::new(wire_weaver::shrink_wrap::UNib32(#ms))
    }
}
