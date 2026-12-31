//! `#[full_enum("reason")]` on an enum (EVO-115): its numbers are all given out on purpose, so the evolution checker
//! doesn't warn about the last one. Read from the source for the checker, not part of the API model.

use anyhow::{Result, anyhow};
use syn::{Attribute, LitStr, Meta};
use ww_version::FullVersionOwned;

/// An enum marked `#[full_enum("reason")]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FullEnum {
    /// The crate that defines it.
    pub crate_version: FullVersionOwned,
    /// Its path in that crate, `settings::Parity` ([ww_self::qualified_name]).
    pub name: String,
    /// Why it never needs another variant, as written.
    pub reason: String,
}

const EXPECTED: &str = "expected #[full_enum(\"why it never needs another variant\")]";

/// The reason of the `#[full_enum(..)]` among `attrs`, `None` without one. An attribute without a reason is an
/// error, as it is for the attribute macro that rustc runs.
pub(crate) fn full_enum_reason(attrs: &[Attribute]) -> Result<Option<String>> {
    let Some(attr) = attrs.iter().find(|a| a.path().is_ident("full_enum")) else {
        return Ok(None);
    };
    let Meta::List(list) = &attr.meta else {
        return Err(anyhow!(EXPECTED));
    };
    let reason: LitStr = list
        .parse_args()
        .map_err(|e| anyhow!("#[full_enum({})]: {e}; {EXPECTED}", list.tokens))?;
    let reason = reason.value();
    if reason.trim().is_empty() {
        return Err(anyhow!("the reason is empty; {EXPECTED}"));
    }
    Ok(Some(reason))
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    #[test]
    fn a_reason_is_read() {
        let marked: Attribute = parse_quote!(#[full_enum("a switch has two states")]);
        assert_eq!(
            full_enum_reason(&[marked]).unwrap().as_deref(),
            Some("a switch has two states")
        );
        let other: Attribute = parse_quote!(#[derive_shrink_wrap(ww_repr = u1)]);
        assert_eq!(full_enum_reason(&[other]).unwrap(), None);
    }

    #[test]
    fn a_missing_reason_is_an_error() {
        let wrong: [Attribute; 5] = [
            parse_quote!(#[full_enum]),
            parse_quote!(#[full_enum()]),
            parse_quote!(#[full_enum("  ")]),
            parse_quote!(#[full_enum(two_states)]),
            parse_quote!(#[full_enum = "two states"]),
        ];
        for attr in wrong {
            let e = full_enum_reason(std::slice::from_ref(&attr)).unwrap_err();
            assert!(e.to_string().contains("expected #[full_enum("), "{e}");
        }
    }
}
