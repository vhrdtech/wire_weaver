//! `source_bundle!`: a crate's bundle made from its source when it compiles, with every definition in-line.

use proc_macro2::{Literal, TokenStream};
use quote::quote;
use std::env::var;
use std::path::{Path, PathBuf};
use wire_weaver_core::internal::WireVersion;
use ww_snapshots::ww_self;

pub(crate) fn source_bundle(args: TokenStream) -> TokenStream {
    let root = match crate::root_arg::parse_root_arg(args, "source_bundle") {
        Ok(root) => root,
        Err(e) => return e.to_compile_error(),
    };
    // the crate being compiled, not this proc macro: rustc runs the macro with the caller's environment
    let manifest_dir = match var("CARGO_MANIFEST_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(e) => {
            let msg = format!("source_bundle!: CARGO_MANIFEST_DIR: {e}");
            return quote! { compile_error!(#msg); };
        }
    };
    match expand(root.as_deref(), &manifest_dir) {
        Ok(tokens) => tokens,
        Err(msg) => quote! { compile_error!(#msg); },
    }
}

fn expand(root: Option<&str>, manifest_dir: &Path) -> Result<TokenStream, String> {
    let bundle = wire_weaver_core::load_crate_inlined(manifest_dir, root)
        .map_err(|e| format!("source_bundle!: {e:#}"))?;
    let bytes = ww_self::snapshot::encode(&bundle).map_err(|e| format!("source_bundle!: {e:#}"))?;
    let hash = ww_self::hash::api_hash(&bytes);
    let bytes = Literal::byte_string(&bytes);
    let what = root.map_or("the crate's".to_owned(), |root| format!("`{root}`'s"));
    let wire = wire_version(bundle.wire);
    let declared = bundle
        .wire
        .map_or("`None`: it declares none".to_owned(), |w| format!("`{w}`"));
    let wire_doc = format!(
        "Wire version of {what} types, as `[package.metadata.wire_weaver]` in the crate's `Cargo.toml` declares it and \
         `ww api check` reads it: {declared}. The type of a tape's `TypeRef::wire`, which takes it as it is."
    );
    let bundle_doc = format!(
        "{what} API bundle (`ww_self::ApiBundle`) in shrink_wrap, made from the source when the crate compiled: its \
         own definitions and those of other crates it uses, all in-line."
    );
    let ww_version = crate::crate_paths::ww_version();
    Ok(quote! {
        #[doc = #bundle_doc]
        pub const SOURCE_BUNDLE: &[u8] = #bytes;
        /// The API hash of [SOURCE_BUNDLE]: the first 8 bytes of its SHA-256, as a device and a tape name it.
        pub const SOURCE_API_HASH: [u8; 8] = [#(#hash),*];
        #[doc = #wire_doc]
        pub const SOURCE_WIRE: ::core::option::Option<#ww_version::WireVersion> = #wire;
        // the wire version and API roots are in the manifest, which no module includes
        const _: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
    })
}

/// `Some(WireVersion::new(line, revision))` of `wire` as tokens, `None` for none: the line the walker read from the
/// crate's `Cargo.toml` (`[package.metadata.wire_weaver] wire`, or the root's in `[package.metadata.wire_weaver.roots]`),
/// the one `ww api check` compares against the snapshots.
fn wire_version(wire: Option<WireVersion>) -> TokenStream {
    let ww_version = crate::crate_paths::ww_version();
    match wire {
        Some(wire) => {
            let (line, revision) = (wire.line.0, wire.revision.0);
            quote! { ::core::option::Option::Some(#ww_version::WireVersion::new(#line, #revision)) }
        }
        None => quote! { ::core::option::Option::None },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A crate in a scratch directory whose `Cargo.toml` declares `wire`.
    fn crate_declaring(name: &str, wire: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("source_bundle_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).expect("a scratch directory");
        let manifest = format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
             [package.metadata.wire_weaver]\nwire = \"{wire}\"\n"
        );
        std::fs::write(dir.join("Cargo.toml"), manifest).expect("writes");
        std::fs::write(
            dir.join("src/lib.rs"),
            "pub struct Sample { pub level: u8 }\n",
        )
        .expect("writes");
        dir
    }

    /// A wire line that does not read is a compile error naming the line, never a constant with another version.
    #[test]
    fn unreadable_wire_line_is_a_compile_error() {
        for wire in ["1.0", "0.4.2", "w1"] {
            let dir = crate_declaring("unreadable_wire", wire);
            let e = expand(None, &dir).unwrap_err();
            assert!(
                e.contains("[package.metadata.wire_weaver] wire") && e.contains(wire),
                "{wire}: {e}"
            );
            std::fs::remove_dir_all(&dir).expect("removes the scratch crate");
        }
    }
}
