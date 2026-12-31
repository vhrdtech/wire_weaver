use crate::codegen::api_server::IntrospectCompression;
use crate::codegen::omit::Omissions;
use crate::codegen::util::fixed_err_seq;
use crate::transform::OwnDefinitions;
use convert_case::{Case, Casing};
use proc_macro2::{Ident, Span, TokenStream};
use quote::quote;
use shrink_wrap::SerializeShrinkWrapOwned;
use std::collections::BTreeSet;
use std::path::PathBuf;
use ww_self::signature;
use ww_self::visit::Visit;
use ww_self::{ApiBundleOwned, ApiLevelLocationOwned, TypeLocationOwned};

/// Introspection request handler and API hash consts. With omitted items (API-16) the bundle a device sends
/// lists them, so with `omit_if` conditions the bytes and hashes are generated for each combination, under `#[cfg]`.
/// With `compression` the device keeps and sends `WW_SELF_BYTES` compressed (INT-16), the hashes are those of the
/// uncompressed bytes.
pub(crate) fn introspect(
    api_bundle: &crate::codegen::CodegenBundle,
    omissions: &Omissions,
    enabled: bool,
    include_docs: bool,
    compression: IntrospectCompression,
    use_async: bool,
) -> (TokenStream, TokenStream) {
    let mut bytes_consts = TokenStream::new();
    let mut hash_consts = TokenStream::new();
    let mut tracked = BTreeSet::new();
    for (cfg, active) in omissions.cfg_combinations() {
        let device_bundle = omissions.mark(api_bundle, &active);
        let IntrospectTs {
            introspect_bytes,
            no_docs_bytes,
            no_docs_hash,
            with_docs_hash,
            tracked: read,
        } = introspect_prepare(
            &device_bundle,
            api_bundle.crate_dirs(),
            api_bundle.own_definitions(),
            include_docs,
            compression,
        );
        tracked.extend(read);
        let maybe_cfg = cfg.map(|cfg| quote! { #[cfg(#cfg)] });
        bytes_consts.extend(quote! {
            #maybe_cfg
            pub const WW_SELF_BYTES: #introspect_bytes;
        });
        hash_consts.extend(quote! {
            /// The introspection data without docs and uncompressed: the bytes `API_HASH_NO_DOCS` is the hash of.
            /// The model a module hands its mount slot (SRV-81).
            #maybe_cfg
            pub const WW_SELF_BYTES_NO_DOCS: #no_docs_bytes;
            #maybe_cfg
            pub const API_HASH_NO_DOCS: #no_docs_hash;
            #maybe_cfg
            pub const API_HASH_WITH_DOCS: #with_docs_hash;
        });
    }
    let root = &api_bundle.root;
    let crate_name = api_bundle.trait_module_path(root);
    let full_gid = Ident::new(
        &format!("{}_FULL_GID", root.trait_name).to_case(Case::Constant),
        Span::call_site(),
    );
    // at module level, so that tests and tools see the bytes too, also of a device that doesn't send them (a host
    // seeds its cache with them); flash holds them only where the arm uses them
    let tracked = track_files(&tracked);
    // `n=<short name>` of the API root, API-81
    let short_name = api_bundle
        .short_name
        .as_deref()
        .map(|name| quote! { , #name });
    let api_hash = quote! {
        #tracked
        #bytes_consts
        #hash_consts
        /// API identity string (`ww:<crate>@<version> h=<hash>[ n=<short name>]`), see [wire_weaver::api_id].
        pub const API_ID: &str = wire_weaver::api_id_string!(#crate_name::#full_gid, API_HASH_NO_DOCS #short_name);

        pub fn api_hash() -> wire_weaver::ww_version::ApiHashPair<'static> {
            use wire_weaver::ww_version::ApiHash;
            wire_weaver::ww_version::ApiHashPair {
                no_docs: ApiHash::new(&API_HASH_NO_DOCS),
                with_docs: ApiHash::new(&API_HASH_WITH_DOCS),
            }
        }
    };
    let es0 = fixed_err_seq("INTROSPECT");
    // written in place: `Event`'s serializer would link every `EventKind`'s (SRV-54)
    let send_with = |ser: TokenStream| {
        if use_async {
            quote! { wire_weaver::EventOut::send_with(cx, |scratch| #ser.map(|bytes| bytes.len())).await }
        } else {
            quote! { wire_weaver::BlockingEventOut::send_with_blocking(cx, |scratch| #ser.map(|bytes| bytes.len())) }
        }
    };
    let send_chunk = send_with(quote! {
        ww_client_server::util::ser_stream_data_bytes_event(scratch, request.seq.0, &[], chunk)
    });
    let send_close = send_with(quote! {
        ww_client_server::util::ser_stream_sideband_event(scratch, request.seq.0, &[], ww_client_server::StreamSideband::Close)
    });
    let send_close = quote! {
        __ww_try!(wr, d, #send_close, #es0, ResponseSerFailed);
    };
    // compressed or not, the same answer: the data says what it is (`ww_self::compressed::MAGIC`)
    let send_all = quote! {
        for chunk in WW_SELF_BYTES.chunks(CHUNK) {
            __ww_try!(wr, d, #send_chunk, #es0, ResponseSerFailed);
        }
        #send_close
    };
    let send_all = quote! {
        const CHUNK: usize = 128;
        #send_all
    };
    let handle_introspect = if enabled {
        quote! {
            RequestKind::Introspect => {
                #send_all
                WrAction::Deferred
            }
        }
    } else {
        quote! {
            RequestKind::Introspect => {
                #send_close
                WrAction::Deferred
            }
        }
    };
    (handle_introspect, api_hash)
}

pub(crate) struct IntrospectTs {
    pub(crate) introspect_bytes: TokenStream,
    /// The bytes `no_docs_hash` is computed over: the introspection data without docs, uncompressed.
    pub(crate) no_docs_bytes: TokenStream,
    pub(crate) no_docs_hash: TokenStream,
    pub(crate) with_docs_hash: TokenStream,
    /// The snapshot files read and the index of every walked `api_snapshots/` that has one (EVO-98), for
    /// [track_files].
    pub(crate) tracked: BTreeSet<PathBuf>,
}

/// `include_bytes!` of every file in `paths`, so that cargo compiles the crate again when one of them changes or goes
/// away: a proc macro can't name the files it read otherwise. A file added to a walked `api_snapshots/` changes
/// its index (`ww_snapshots::index`), which is one of them. The bytes are in no item anything uses, so no binary
/// keeps them.
pub(crate) fn track_files(paths: &BTreeSet<PathBuf>) -> TokenStream {
    let paths = paths.iter().map(|path| {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.clone());
        path.to_string_lossy().into_owned()
    });
    quote! {
        #(const _: &[u8] = include_bytes!(#paths);)*
    }
}

/// [IntrospectTs::tracked]: the files `resolver` read, and the index of each of its directories that has one.
fn tracked_files(resolver: &ww_snapshots::Resolver) -> BTreeSet<PathBuf> {
    let mut tracked: BTreeSet<PathBuf> = resolver
        .dirs()
        .map(ww_snapshots::Dir::index_path)
        .filter(|index| index.is_file())
        .collect();
    tracked.extend(resolver.files_read());
    tracked
}

/// Introspection bytes and API hashes.
///
/// Traits and types of other crates known from the walked crates' snapshots are left out ([crate::transform::skip_known]),
/// the root crate's own ones only with [OwnDefinitions::LeftOut] (INT-31), both in what a device sends and in what a client embeds (a client puts them back at runtime). The API hash is calculated
/// over these bytes.
///
/// With `compression` the bytes are compressed (`ww_self::compressed`) after the hashes are taken: a device's API
/// identity doesn't depend on how it keeps its introspection data.
pub(crate) fn introspect_prepare(
    api_bundle: &ApiBundleOwned,
    crate_dirs: &[std::path::PathBuf],
    own: OwnDefinitions,
    include_docs: bool,
    compression: IntrospectCompression,
) -> IntrospectTs {
    let resolver = ww_snapshots::Resolver::new().with_crate_dirs(crate_dirs);
    let sent = match crate::transform::skip_known(api_bundle, &resolver, own) {
        Ok(sent) => sent,
        // a dependency's snapshot file exists but cannot be read: never inline its whole API over this, stop the
        // build instead (EVO-82, the bug that silently bloated usb_io_fw's introspection data 50x)
        Err(e)
            if e.downcast_ref::<crate::transform::UnreadableDependencySnapshot>()
                .is_some() =>
        {
            panic!("{e}")
        }
        Err(e) => {
            eprintln!(
                "Failed to leave known traits and types out of the introspection data: {e:?}"
            );
            api_bundle.clone()
        }
    };
    crate::local_registry::cache_definitions(api_bundle, &sent, &resolver);
    crate::local_registry::cache_snapshots(&resolver);
    let tracked = tracked_files(&resolver);
    let mut contains_docs = ContainsDocs::default();
    contains_docs.visit_api_bundle(api_bundle);
    // a left out definition's reference carries its docs signature (EVO-69): docs too, of the dependencies
    contains_docs.contains |= sent.types.iter().any(|l| {
        matches!(l, TypeLocationOwned::SkippedFullVersion { signature, .. } if signature::docs_part(signature).is_some())
    }) || sent.traits.iter().any(|l| {
        matches!(l, ApiLevelLocationOwned::SkippedFullVersion { signature, .. } if signature::docs_part(signature).is_some())
    });
    // without docs: no doc comment, and references cut to their shape signatures, so a dependency's doc fix changes
    // neither these bytes nor API_HASH_NO_DOCS
    let no_docs = |bundle: &ApiBundleOwned| {
        let mut bundle = bundle.clone();
        signature::drop_docs(&mut bundle);
        bundle
    };

    let sent_no_docs = no_docs(&sent);
    let (sent_no_docs_bytes, no_docs_hash) = ser_hash_and_cache(&sent_no_docs);
    let (sent_with_docs_bytes, with_docs_hash) = if contains_docs.contains {
        ser_hash_and_cache(&sent)
    } else {
        (sent_no_docs_bytes.clone(), bytes_to_ts(&[]))
    };
    let no_docs_bytes = sent_no_docs_bytes.clone();
    let introspect_bytes = if include_docs && contains_docs.contains {
        sent_with_docs_bytes
    } else {
        sent_no_docs_bytes
    };
    let introspect_bytes = match compression {
        IntrospectCompression::None => introspect_bytes,
        IntrospectCompression::Lz4 => ww_self::compressed::compress(&introspect_bytes),
    };
    IntrospectTs {
        introspect_bytes: bytes_to_ts(&introspect_bytes),
        no_docs_bytes: bytes_to_ts(&no_docs_bytes),
        no_docs_hash,
        with_docs_hash,
        tracked,
    }
}

fn ser_hash_and_cache(api_bundle: &ApiBundleOwned) -> (Vec<u8>, TokenStream) {
    let api_bytes = api_bundle.to_ww_bytes_owned().unwrap();
    // crates/host/wire_weaver_client/src/local_registry.rs hashes downloaded bundles with the same function
    let hash = ww_self::signature::api_hash(&api_bytes);
    let hash = &hash[..];
    crate::local_registry::cache_api_bundle(api_bundle, &api_bytes);
    (api_bytes, bytes_to_ts(hash))
}

fn bytes_to_ts(bytes: &[u8]) -> TokenStream {
    let bytes_len = bytes.len();
    quote! {
        [u8; #bytes_len] = [ #(#bytes),* ]
    }
}

#[derive(Default)]
struct ContainsDocs {
    contains: bool,
}

impl Visit<'_> for ContainsDocs {
    fn visit_docs(&mut self, docs: &Vec<String>) {
        if !docs.is_empty() {
            self.contains = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A dependency's snapshot (here `ww_si`'s) that exists in an old model format (EVO-82) must stop codegen with
    /// the same re-save error the checker and `ww_snapshots`' readers give, never fall back to inlining its whole
    /// API into the introspection data: that fallback once bloated usb_io_fw's `WW_SELF_BYTES` 50x and overflowed
    /// its flash with no error or warning.
    #[test]
    #[should_panic(expected = "this tool reads")]
    fn an_unreadable_dependency_snapshot_stops_codegen_instead_of_inlining() {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/skipped_dep_api");
        let (full, _hints, _unreasoned, _paths) =
            crate::load_with_hints(&crate_path, Some("Port".into()), false).unwrap();
        let ww_si_idx = full
            .ext_crates
            .iter()
            .position(|c| c.crate_id == "ww_si")
            .expect("skipped_dep_api depends on ww_si");
        let version = full.ext_crates[ww_si_idx].clone();

        let dir = std::env::temp_dir()
            .join("ww_core_introspect_tests")
            .join(format!("unreadable_dep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let snapshots_dir = dir.join(ww_snapshots::SNAPSHOTS_DIR);
        std::fs::create_dir_all(&snapshots_dir).unwrap();
        let file_name = format!(
            "{}_{}_{}_{}.ron",
            version.crate_id,
            version.version.major.0,
            version.version.minor.0,
            version.version.patch.0
        );
        std::fs::write(
            snapshots_dir.join(file_name),
            "// an old snapshot\n\
             // shrink_wrap sha256: 0000000000000000000000000000000000000000000000000000000000000000\n\
             (ww_self_version: (major: 0, minor: 1, patch: 0))\n",
        )
        .unwrap();

        let crate_dirs = vec![dir.clone()];
        // panics: ww_si's snapshot exists but is unreadable, so this must refuse rather than inline it
        introspect_prepare(
            &full,
            &crate_dirs,
            OwnDefinitions::Sent,
            false,
            IntrospectCompression::None,
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `skipped_dep_api`'s bundle, and the snapshot file of `ww_si` (a dependency it leaves out) its walk finds.
    fn skipped_dep_fixture() -> (ApiBundleOwned, PathBuf) {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/skipped_dep_api");
        let (full, _hints, _unreasoned, paths) =
            crate::load_with_hints(&crate_path, Some("Port".into()), false).unwrap();
        let version = full
            .ext_crates
            .iter()
            .find(|c| c.crate_id == "ww_si")
            .expect("skipped_dep_api depends on ww_si")
            .clone();
        let resolver = ww_snapshots::Resolver::new().with_crate_dirs(paths.crate_dirs());
        assert!(resolver.snapshot(&version).is_some(), "ww_si's snapshot");
        let file = resolver
            .files_read()
            .pop()
            .expect("the file of ww_si's snapshot");
        (full, file)
    }

    /// A crate directory under the temp directory with an empty `api_snapshots/`, given back as (crate, snapshots).
    fn scratch_crate(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir()
            .join("ww_core_introspect_tests")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let snapshots = dir.join(ww_snapshots::SNAPSHOTS_DIR);
        std::fs::create_dir_all(&snapshots).unwrap();
        (dir, snapshots)
    }

    fn tracked(full: &ApiBundleOwned, crate_dir: &Path) -> BTreeSet<PathBuf> {
        introspect_prepare(
            full,
            &[crate_dir.to_path_buf()],
            OwnDefinitions::Sent,
            false,
            IntrospectCompression::None,
        )
        .tracked
    }

    /// EVO-98: codegen names the snapshot it read and the index of the walked directory, so each of a changed, a
    /// removed and an added snapshot changes a file it named.
    #[test]
    fn codegen_tracks_the_snapshots_it_read_and_each_walked_index() {
        let (full, real) = skipped_dep_fixture();
        let (crate_dir, snapshots) = scratch_crate("tracked");
        let index = snapshots.join(ww_snapshots::index::INDEX_FILE);
        let file = snapshots.join(real.file_name().unwrap());

        // added: a directory with an index and no snapshot of ww_si; the saver adds one, which changes the index
        ww_snapshots::index::write(&snapshots).unwrap();
        assert_eq!(tracked(&full, &crate_dir), BTreeSet::from([index.clone()]));
        let before = std::fs::read(&index).unwrap();
        std::fs::copy(&real, &file).unwrap();
        ww_snapshots::index::write(&snapshots).unwrap();
        assert_ne!(
            std::fs::read(&index).unwrap(),
            before,
            "the index names the new file"
        );

        // changed: the snapshot read is tracked itself
        assert_eq!(
            tracked(&full, &crate_dir),
            BTreeSet::from([index.clone(), file.clone()])
        );

        // removed: tracked before, so the build runs again and then tracks the index alone
        std::fs::remove_file(&file).unwrap();
        assert_eq!(tracked(&full, &crate_dir), BTreeSet::from([index.clone()]));

        // no index (another repository's checkout): the snapshot read is still tracked, and it is no error
        std::fs::remove_file(&index).unwrap();
        std::fs::copy(&real, &file).unwrap();
        assert_eq!(tracked(&full, &crate_dir), BTreeSet::from([file.clone()]));
        std::fs::remove_dir_all(&crate_dir).unwrap();
    }

    /// EVO-98: what [track_files] emits makes cargo compile a crate again when a snapshot it names changes or goes
    /// away, or a file is added to a directory whose index it names; an unchanged one stays fresh.
    #[test]
    fn the_tracked_files_rebuild_a_crate_through_cargo_fingerprints() {
        let (full, real) = skipped_dep_fixture();
        let (crate_dir, snapshots) = scratch_crate("fingerprint");
        let file = snapshots.join(real.file_name().unwrap());
        std::fs::copy(&real, &file).unwrap();
        ww_snapshots::index::write(&snapshots).unwrap();
        let tracked = tracked(&full, &crate_dir);
        assert_eq!(tracked.len(), 2, "the snapshot and the index: {tracked:?}");

        let probe = crate_dir.join("probe");
        std::fs::create_dir_all(probe.join("src")).unwrap();
        std::fs::write(
            probe.join("Cargo.toml"),
            "[package]\nname = \"tracked_probe\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n",
        )
        .unwrap();
        std::fs::write(probe.join("src/lib.rs"), track_files(&tracked).to_string()).unwrap();
        let build = || {
            let cargo = env!("CARGO");
            let mut command = std::process::Command::new(cargo);
            for (key, _) in std::env::vars_os() {
                let key = key.to_string_lossy();
                if (key.starts_with("CARGO_") && key != "CARGO_HOME")
                    || key.starts_with("RUSTC")
                    || key.starts_with("RUSTFLAGS")
                    || key == "RUSTDOCFLAGS"
                {
                    command.env_remove(key.as_ref());
                }
            }
            let rustc = Path::new(cargo).with_file_name("rustc");
            if rustc.is_file() {
                command.env("RUSTC", rustc);
            }
            let output = command
                .args(["build", "--offline", "--target-dir"])
                .arg(crate_dir.join("target"))
                .current_dir(&probe)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            (
                stderr.contains("Compiling tracked_probe"),
                output.status.success(),
                stderr,
            )
        };
        let (compiled, ok, stderr) = build();
        assert!(compiled && ok, "{stderr}");
        let (compiled, _, stderr) = build();
        assert!(!compiled, "nothing changed, nothing compiles: {stderr}");

        // changed
        let mut bytes = std::fs::read(&file).unwrap();
        bytes.extend_from_slice(b"\n");
        std::fs::write(&file, bytes).unwrap();
        let (compiled, ok, stderr) = build();
        assert!(compiled && ok, "a changed snapshot: {stderr}");

        // added: the saver adds a file and writes the index again
        std::fs::write(snapshots.join("other_0_1_0.ron"), "added").unwrap();
        ww_snapshots::index::write(&snapshots).unwrap();
        let (compiled, ok, stderr) = build();
        assert!(compiled && ok, "a file added to the directory: {stderr}");

        // removed: compiled again, where codegen would read the directory anew; this probe's source still names it
        std::fs::remove_file(&file).unwrap();
        let (compiled, _, stderr) = build();
        assert!(compiled, "a removed snapshot: {stderr}");
        std::fs::remove_dir_all(&crate_dir).unwrap();
    }
}
