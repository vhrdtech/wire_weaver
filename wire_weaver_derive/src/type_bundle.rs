//! `type_bundle!`: the bundle of one struct or enum of the crate, made from the source when it compiles (EVO-114).

use proc_macro2::{Literal, TokenStream};
use quote::quote;
use std::env::var;
use std::path::{Path, PathBuf};
use ww_snapshots::ww_self;

pub(crate) fn type_bundle(args: TokenStream) -> TokenStream {
    let path = match parse_type_path(args) {
        Ok(path) => path,
        Err(e) => return e.to_compile_error(),
    };
    // the crate being compiled, not this proc macro: rustc runs the macro with the caller's environment
    let made = var("CARGO_MANIFEST_DIR")
        .map_err(|e| format!("CARGO_MANIFEST_DIR: {e}"))
        .and_then(|dir| expand(&path, &PathBuf::from(dir)));
    match made {
        Ok(tokens) => tokens,
        Err(msg) => {
            let msg = format!("type_bundle!: {msg}");
            quote! { compile_error!(#msg) }
        }
    }
}

/// `settings::Text` of `crate::settings::Text`. The walker reads the crate from its root and has no notion of the
/// module the macro is called in, so any other path is an error at its span.
fn parse_type_path(args: TokenStream) -> syn::Result<String> {
    const TAKES: &str = "type_bundle! takes the path of a struct or an enum of this crate from its root, without \
                         arguments: `crate::settings::Text`";
    if args.is_empty() {
        return Err(syn::Error::new(proc_macro2::Span::call_site(), TAKES));
    }
    let path = syn::parse2::<syn::Path>(args.clone())
        .map_err(|_not_a_path| syn::Error::new_spanned(&args, TAKES))?;
    let plain = path.leading_colon.is_none() && path.segments.iter().all(|s| s.arguments.is_none());
    let mut names = path.segments.iter().map(|s| s.ident.to_string());
    let from_root = names.next().is_some_and(|first| first == "crate");
    let rest: Vec<String> = names.collect();
    if !plain || !from_root || rest.is_empty() {
        return Err(syn::Error::new_spanned(&path, TAKES));
    }
    Ok(rest.join("::"))
}

fn expand(path: &str, manifest_dir: &Path) -> Result<TokenStream, String> {
    let bundle =
        wire_weaver_core::load_type_inlined(manifest_dir, path).map_err(|e| format!("{e:#}"))?;
    let bytes = ww_self::snapshot::encode(&bundle).map_err(|e| format!("{e:#}"))?;
    let bytes = Literal::byte_string(&bytes);
    Ok(quote! {
        {
            // the wire version is in the manifest, which no module includes
            const _: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
            const TYPE_BUNDLE: &[u8] = #bytes;
            TYPE_BUNDLE
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a plain path from the crate root is taken.
    #[test]
    fn paths_the_macro_takes() {
        let parse = |src: &str| parse_type_path(src.parse().expect("tokens"));
        assert_eq!(parse("crate::Text").expect("a path"), "Text");
        assert_eq!(parse("crate::a::b::Text").expect("a path"), "a::b::Text");
        for wrong in [
            "",
            "Text",
            "crate",
            "self::Text",
            "::other::Text",
            "crate::List<u8>",
            "crate::Text, 1",
            "\"Text\"",
        ] {
            let e = parse(wrong).expect_err(wrong).to_string();
            assert!(e.contains("crate::settings::Text"), "{wrong}: {e}");
        }
    }
}
