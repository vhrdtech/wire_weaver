//! `snapshot_set!`: the API snapshots of every crate in the build's `Cargo.lock`, as a `ww_snapshots::Set`.

use proc_macro2::{Literal, TokenStream};
use quote::quote;
use std::env::var;
use std::path::{Path, PathBuf};
use syn::parse::{Parse, ParseStream};
use syn::{Ident, LitStr, Token};
use ww_snapshots::Dir;
use ww_snapshots::build::{SetFile, locked_crate_dirs, set_files};
use ww_snapshots::cargo::CargoSources;

/// The macro's arguments: nothing, or `siblings_of = "package"` for the crates beside a package of the lock.
struct Args {
    siblings_of: Option<String>,
}

impl Parse for Args {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.is_empty() {
            return Ok(Args { siblings_of: None });
        }
        let key: Ident = input.parse()?;
        if key != "siblings_of" {
            return Err(syn::Error::new(
                key.span(),
                "snapshot_set! takes nothing, or `siblings_of = \"package\"` for the crates beside a package",
            ));
        }
        input.parse::<Token![=]>()?;
        let package: LitStr = input.parse()?;
        Ok(Args {
            siblings_of: Some(package.value()),
        })
    }
}

pub(crate) fn snapshot_set(args: TokenStream) -> TokenStream {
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
    let mut sources = CargoSources::default();
    sources.entry_dir = Some(manifest_dir);
    let (lock, crate_dirs) = locked_crate_dirs(&mut sources, args.siblings_of.as_deref())
        .map_err(|e| format!("snapshot_set!: {e:#}"))?;
    let files = set_files(&crate_dirs).map_err(|e| format!("snapshot_set!: {e:#}"))?;
    let entries = |files: &[SetFile]| {
        files
            .iter()
            .map(|f| {
                let name = &f.name;
                let bytes = Literal::byte_string(&f.bytes);
                quote! { (#name, #bytes) }
            })
            .collect::<Vec<_>>()
    };
    let snapshots = entries(&files.snapshots);
    let superseded = entries(&files.superseded);
    let bundles = entries(&files.bundles);
    // the crate compiles again when one of these files changes; a file added to a directory changes its index
    // (EVO-98), a directory without one isn't seen again until then
    let indexes: Vec<PathBuf> = crate_dirs
        .iter()
        .map(|dir| Dir::of_crate(dir).index_path())
        .filter(|index| index.is_file())
        .collect();
    let read: Vec<String> = std::iter::once(lock.as_path())
        .chain(indexes.iter().map(PathBuf::as_path))
        .chain(files.snapshots.iter().map(|f| f.path.as_path()))
        .chain(files.superseded.iter().map(|f| f.path.as_path()))
        .chain(files.bundles.iter().map(|f| f.path.as_path()))
        .map(Path::to_string_lossy)
        .map(String::from)
        .collect();
    Ok(quote! {
        {
            #(const _: &[u8] = include_bytes!(#read);)*
            ::ww_snapshots::Set::new(&[#(#snapshots),*], &[#(#superseded),*], &[#(#bundles),*])
        }
    })
}
