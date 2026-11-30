//! `own_snapshot!`: a crate's own saved snapshot as consts (EVO-86), read from its `api_snapshots/` when it compiles.

use proc_macro2::{Literal, TokenStream};
use quote::quote;
use std::env::var;
use std::path::{Path, PathBuf};
use syn::parse::{Parse, ParseStream};
use syn::{Ident, LitStr, Token};
use ww_snapshots::SNAPSHOTS_DIR;
use ww_snapshots::file::{self, root_of_file_name};
use ww_snapshots::ww_version::{FullVersionOwned, VersionOwned};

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
                "own_snapshot! takes nothing, or `root = \"module::Trait\"` for a crate with several API roots",
            ));
        }
        input.parse::<Token![=]>()?;
        let root: LitStr = input.parse()?;
        Ok(Args {
            root: Some(root.value()),
        })
    }
}

/// A snapshot file found for the crate, read and checked.
#[derive(Debug)]
pub(crate) struct Found {
    /// The file name in `api_snapshots/`.
    pub(crate) file_name: String,
    /// The shrink_wrap bytes the file stands for.
    pub(crate) bytes: Vec<u8>,
}

pub(crate) fn own_snapshot(args: TokenStream) -> TokenStream {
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
    let crate_name = var("CARGO_PKG_NAME").map_err(|e| e.to_string())?;
    let (major, minor, patch) = crate::version::get_version();
    let version = FullVersionOwned::new(crate_name, VersionOwned::new(major, minor, patch));
    let found = find(&manifest_dir, &version, args.root.as_deref())?;
    let hash = ww_snapshots::ww_self::hash::api_hash(&found.bytes);
    let bytes = Literal::byte_string(&found.bytes);
    // a dependency on the file, so cargo builds the crate again when the snapshot is saved again
    let tracked = format!("/{SNAPSHOTS_DIR}/{}", found.file_name);
    let bundle_doc = format!(
        "The crate's API bundle (`ww_self::ApiBundle`) in shrink_wrap, from `{SNAPSHOTS_DIR}/{}`: its own definitions \
         in full, other crates' named by crate, version and signature.",
        found.file_name
    );
    Ok(quote! {
        #[doc = #bundle_doc]
        pub const SNAPSHOT_BUNDLE: &[u8] = #bytes;
        /// The API hash of [SNAPSHOT_BUNDLE]: the first 8 bytes of its SHA-256, as a device and a tape name it.
        pub const SNAPSHOT_API_HASH: [u8; 8] = [#(#hash),*];
        const _: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), #tracked));
    })
}

/// The snapshot of `version` (the crate's own) in `manifest_dir`'s `api_snapshots/`: the whole-crate file, or for
/// `root` the newest file of that root saved by this crate version or an earlier one (a root unchanged since keeps
/// its file, EVO-38).
pub(crate) fn find(
    manifest_dir: &Path,
    version: &FullVersionOwned,
    root: Option<&str>,
) -> Result<Found, String> {
    let dir = manifest_dir.join(SNAPSHOTS_DIR);
    let file_name = match root {
        None => Some(file::file_name(version)),
        Some(root) => newest_root_file(&dir, version, root)?,
    };
    let missing = || {
        format!(
            "no snapshot of {} {}{} in {}: save one with `ww api save {}` and commit {SNAPSHOTS_DIR}/ \
             (docs/evolution/snapshots.md#embedding-a-crate-s-own-snapshot)",
            version.crate_id,
            file::triplet(&version.version),
            root.map_or(String::new(), |root| format!(", API root `{root}`,")),
            dir.display(),
            manifest_dir.display()
        )
    };
    let Some(file_name) = file_name else {
        return Err(missing());
    };
    let snapshot = file::read_if_exists(&dir.join(&file_name))
        .map_err(|e| format!("{e:#}"))?
        .ok_or_else(missing)?;
    Ok(Found {
        file_name,
        bytes: snapshot.bytes,
    })
}

/// File name of the newest snapshot of `root` with a crate version not newer than `version`, `None` when there is
/// none.
fn newest_root_file(
    dir: &Path,
    version: &FullVersionOwned,
    root: &str,
) -> Result<Option<String>, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    let own = &version.version;
    let own = (own.major.0, own.minor.0, own.patch.0);
    let mut newest = None;
    for entry in entries {
        let name = entry
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .file_name()
            .to_string_lossy()
            .into_owned();
        let Some(of) = root_of_file_name(&name) else {
            continue;
        };
        if of.crate_id != version.crate_id || of.root != root || of.version > own {
            continue;
        }
        let key = (of.version, of.wire.line.0, of.wire.revision.0);
        if newest.as_ref().is_none_or(|(newest, _)| key > *newest) {
            newest = Some((key, name));
        }
    }
    Ok(newest.map(|(_, name)| name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("own_snapshot_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(SNAPSHOTS_DIR)).expect("a scratch directory");
        dir
    }

    fn version(major: u32, minor: u32, patch: u32) -> FullVersionOwned {
        FullVersionOwned::new("demo_api".into(), VersionOwned::new(major, minor, patch))
    }

    #[test]
    fn missing_snapshot_names_ww_api_save() {
        let dir = temp_dir("missing");
        let e = find(&dir, &version(0, 1, 0), None).unwrap_err();
        assert!(e.starts_with("no snapshot of demo_api 0.1.0 in "), "{e}");
        assert!(e.contains("save one with `ww api save "), "{e}");
        let e = find(&dir, &version(0, 1, 0), Some("wire_v2::Thermo")).unwrap_err();
        assert!(
            e.contains("demo_api 0.1.0, API root `wire_v2::Thermo`, in"),
            "{e}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn newest_root_file_not_newer_than_the_crate() {
        let dir = temp_dir("roots");
        let snapshots = dir.join(SNAPSHOTS_DIR);
        for name in [
            "demo_api_0_1_0.wire_v2.Thermo@w2.0.ron",
            "demo_api_0_2_0.wire_v2.Thermo@w2.1.ron",
            "demo_api_0_3_0.wire_v2.Thermo@w2.2.ron",
            "demo_api_0_2_0.wire_v1.Thermo@w1.4.ron",
            "other_api_0_2_0.wire_v2.Thermo@w2.1.ron",
        ] {
            std::fs::write(snapshots.join(name), "").unwrap();
        }
        let newest = |v| newest_root_file(&snapshots, &v, "wire_v2::Thermo").unwrap();
        assert_eq!(
            newest(version(0, 2, 5)).as_deref(),
            Some("demo_api_0_2_0.wire_v2.Thermo@w2.1.ron")
        );
        assert_eq!(
            newest(version(0, 3, 0)).as_deref(),
            Some("demo_api_0_3_0.wire_v2.Thermo@w2.2.ron")
        );
        assert_eq!(newest(version(0, 0, 9)), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
