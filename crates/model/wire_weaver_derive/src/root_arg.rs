//! The `root = "module::Trait"` argument of the macros that read one API root of a crate with several (EVO-37).

use proc_macro2::TokenStream;
use syn::parse::{ParseStream, Parser};
use syn::{Ident, LitStr, Token};

/// The API root `macro_name!(root = "wire_v2::Thermo")` names, `None` for `macro_name!()`; any other argument is an
/// error at its span that says what the macro takes.
pub(crate) fn parse_root_arg(args: TokenStream, macro_name: &str) -> syn::Result<Option<String>> {
    let parser = |input: ParseStream| {
        if input.is_empty() {
            return Ok(None);
        }
        let key: Ident = input.parse()?;
        if key != "root" {
            return Err(syn::Error::new(
                key.span(),
                format!(
                    "{macro_name}! takes nothing, or `root = \"module::Trait\"` for a crate with several API roots"
                ),
            ));
        }
        input.parse::<Token![=]>()?;
        let root: LitStr = input.parse()?;
        Ok(Some(root.value()))
    };
    parser.parse2(args)
}
