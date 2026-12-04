//! `source_bundle!`: a crate's bundle made from its source when it compiles, with every definition in-line.

use proc_macro2::{Literal, TokenStream};
use quote::quote;
use std::env::var;
use std::path::PathBuf;
use syn::parse::{Parse, ParseStream};
use syn::{Ident, LitStr, Token};
use ww_snapshots::ww_self;

/// The macro's arguments: nothing, or `root = "wire_v2::Thermo"` for one root of a crate with several.
struct Args {
    root: Option<String>,
}

impl Parse for Args {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.is_empty() {
            return Ok(Args { root: None });
        }
        let key: Ident = input.parse()?;
        if key != "root" {
            return Err(syn::Error::new(
                key.span(),
                "source_bundle! takes nothing, or `root = \"module::Trait\"` for a crate with several API roots",
            ));
        }
        input.parse::<Token![=]>()?;
        let root: LitStr = input.parse()?;
        Ok(Args {
            root: Some(root.value()),
        })
    }
}

pub(crate) fn source_bundle(args: TokenStream) -> TokenStream {
    let args: Args = match syn::parse2(args) {
        Ok(args) => args,
        Err(e) => return e.to_compile_error(),
    };
    match expand(&args) {
        Ok(tokens) => tokens,
        Err(msg) => quote! { compile_error!(#msg); },
    }
}

fn expand(args: &Args) -> Result<TokenStream, String> {
    // the crate being compiled, not this proc macro: rustc runs the macro with the caller's environment
    let manifest_dir = PathBuf::from(var("CARGO_MANIFEST_DIR").map_err(|e| e.to_string())?);
    let bundle = wire_weaver_core::load_crate_inlined(&manifest_dir, args.root.as_deref())
        .map_err(|e| format!("source_bundle!: {e:#}"))?;
    let bytes = ww_self::snapshot::encode(&bundle).map_err(|e| format!("source_bundle!: {e:#}"))?;
    let hash = ww_self::hash::api_hash(&bytes);
    let bytes = Literal::byte_string(&bytes);
    let what = args
        .root
        .as_ref()
        .map_or("the crate's".to_owned(), |root| format!("`{root}`'s"));
    let bundle_doc = format!(
        "{what} API bundle (`ww_self::ApiBundle`) in shrink_wrap, made from the source when the crate compiled: its \
         own definitions and those of other crates it uses, all in-line."
    );
    Ok(quote! {
        #[doc = #bundle_doc]
        pub const SOURCE_BUNDLE: &[u8] = #bytes;
        /// The API hash of [SOURCE_BUNDLE]: the first 8 bytes of its SHA-256, as a device and a tape name it.
        pub const SOURCE_API_HASH: [u8; 8] = [#(#hash),*];
        // the wire version and API roots are in the manifest, which no module includes
        const _: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
    })
}
