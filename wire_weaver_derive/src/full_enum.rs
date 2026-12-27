//! `#[full_enum("reason")]`: checks that the reason is written and the item is an enum, and leaves it as it is.

use proc_macro2::TokenStream;

pub(crate) fn full_enum(attr: TokenStream, item: TokenStream) -> TokenStream {
    match check(&attr, &item) {
        Ok(()) => item,
        Err(e) => {
            let mut tokens = e.to_compile_error();
            tokens.extend(item);
            tokens
        }
    }
}

fn check(attr: &TokenStream, item: &TokenStream) -> syn::Result<()> {
    const TAKES: &str = "#[full_enum(\"..\")] takes the reason why the enum never needs another variant, as a string";
    if attr.is_empty() {
        return Err(syn::Error::new(proc_macro2::Span::call_site(), TAKES));
    }
    let reason = syn::parse2::<syn::LitStr>(attr.clone())
        .map_err(|_not_a_string| syn::Error::new_spanned(attr, TAKES))?;
    if reason.value().trim().is_empty() {
        return Err(syn::Error::new_spanned(&reason, TAKES));
    }
    syn::parse2::<syn::ItemEnum>(item.clone())
        .map(|_| ())
        .map_err(|e| syn::Error::new(e.span(), format!("#[full_enum(..)] goes on an enum: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;

    #[test]
    fn an_enum_with_a_reason_stays_as_it_is() {
        let item = quote!(
            pub enum Switch {
                Off,
                On,
            }
        );
        let out = full_enum(quote!("a switch has two states"), item.clone());
        assert_eq!(out.to_string(), item.to_string());
    }

    #[test]
    fn no_reason_or_no_enum_does_not_compile() {
        let item = quote!(
            enum Switch {
                Off,
                On,
            }
        );
        for wrong in [quote!(), quote!(""), quote!(" "), quote!(two_states)] {
            let out = full_enum(wrong.clone(), item.clone()).to_string();
            assert!(out.contains("compile_error"), "{wrong}: {out}");
            assert!(out.contains("takes the reason"), "{wrong}: {out}");
        }
        let out = full_enum(
            quote!("a reason"),
            quote!(
                struct Switch;
            ),
        )
        .to_string();
        assert!(out.contains("goes on an enum"), "{out}");
    }
}
