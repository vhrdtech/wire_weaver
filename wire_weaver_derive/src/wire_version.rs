//! `wire_version!`: the wire version a crate's `Cargo.toml` declares, read when the crate compiles (EVO-91).

use proc_macro2::TokenStream;
use quote::quote;
use std::env::var;
use std::path::{Path, PathBuf};

pub(crate) fn wire_version(args: TokenStream) -> TokenStream {
    let root = match crate::root_arg::parse_root_arg(args, "wire_version") {
        Ok(root) => root,
        Err(e) => return e.to_compile_error(),
    };
    // the crate being compiled, not this proc macro: rustc runs the macro with the caller's environment
    let (manifest_dir, crate_name) = match (var("CARGO_MANIFEST_DIR"), var("CARGO_PKG_NAME")) {
        (Ok(dir), Ok(name)) => (PathBuf::from(dir), name),
        (Err(e), _) | (_, Err(e)) => {
            let msg = format!("wire_version!: {e}");
            return quote! { compile_error!(#msg) };
        }
    };
    match expand(root.as_deref(), &manifest_dir, &crate_name) {
        Ok(tokens) => tokens,
        Err(msg) => quote! { compile_error!(#msg) },
    }
}

/// The `WireVersion` expression of the line the crate at `manifest_dir` declares, or the error to show. The message
/// names the crate, not the directory, so it reads the same on every machine.
fn expand(
    root: Option<&str>,
    manifest_dir: &Path,
    crate_name: &str,
) -> Result<TokenStream, String> {
    let wire = wire_weaver_core::declared_wire(manifest_dir, root)
        .map_err(|e| format!("wire_version!: {e:#}"))?;
    let Some(wire) = wire else {
        return Err(format!(
            "wire_version!: {crate_name} declares no wire version: add `[package.metadata.wire_weaver]` with \
             `wire = \"w1.0\"` to its Cargo.toml, or name an API root with `wire_version!(root = \"module::Trait\")`"
        ));
    };
    let ww_version = crate::crate_paths::ww_version();
    let (line, revision) = (wire.line.0, wire.revision.0);
    Ok(quote! {
        {
            // the wire version is in the manifest, which no module includes
            const _: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
            #ww_version::WireVersion::new(#line, #revision)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A crate in a scratch directory with `metadata` as its `[package.metadata.wire_weaver]` tables.
    fn crate_with(name: &str, metadata: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wire_version_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        let manifest = format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n{metadata}"
        );
        std::fs::write(dir.join("Cargo.toml"), manifest).expect("writes");
        dir
    }

    #[test]
    fn declared_line_and_roots() {
        let dir = crate_with(
            "roots",
            "[package.metadata.wire_weaver]\nwire = \"w1.4\"\n\n\
             [package.metadata.wire_weaver.roots]\n\"wire_v2::Thermo\" = \"w2.1\"\n",
        );
        let tokens = |root| expand(root, &dir, "roots").unwrap().to_string();
        assert!(
            tokens(None).contains("WireVersion :: new (1u32 , 4u32)"),
            "{}",
            tokens(None)
        );
        let thermo = tokens(Some("wire_v2::Thermo"));
        assert!(
            thermo.contains("WireVersion :: new (2u32 , 1u32)"),
            "{thermo}"
        );
        let e = expand(Some("wire_v3::Thermo"), &dir, "roots").unwrap_err();
        assert!(
            e.contains("`wire_v3::Thermo` is not an API root") && e.contains("`wire_v2::Thermo`"),
            "{e}"
        );
        std::fs::remove_dir_all(&dir).expect("removes the scratch crate");
    }

    /// A crate that declares no line, or one that does not read, is a compile error, never a made-up version.
    #[test]
    fn missing_or_unreadable_line_is_a_compile_error() {
        let dir = crate_with("undeclared", "");
        let e = expand(None, &dir, "undeclared").unwrap_err();
        assert!(e.contains("undeclared declares no wire version"), "{e}");
        std::fs::remove_dir_all(&dir).expect("removes the scratch crate");
        let dir = crate_with(
            "unreadable",
            "[package.metadata.wire_weaver]\nwire = \"1.0\"\n",
        );
        let e = expand(None, &dir, "unreadable").unwrap_err();
        assert!(e.contains("[package.metadata.wire_weaver] wire"), "{e}");
        std::fs::remove_dir_all(&dir).expect("removes the scratch crate");
    }
}
