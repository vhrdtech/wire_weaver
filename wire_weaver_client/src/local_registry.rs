//! Device bundles by API hash, through a resolver ([Resolver::device_bundle]): the introspection data of a device
//! that does not send it, or sent it before.
//!
//! Filled by codegen (see `wire_weaver_core/src/local_registry.rs`) and by bundles downloaded from devices, into the
//! cache's `snapshots/bundles/` ([ww_snapshots::bundles]); found there, in embedded sets, and in the
//! `api_snapshots/bundles/` of the crate the device names. The version a device reports names the file looked at
//! first; it is for display only and may name another crate than the bundle's root, so a miss looks by hash.

use anyhow::{Context, Result, bail};
use tracing::{debug, warn};
use wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned;
use ww_self::ApiBundleOwned;
use ww_snapshots::Resolver;
use ww_snapshots::bundles::Hash;
use ww_version::{ApiHashOwned, ApiHashPairOwned, FullVersionOwned};

/// A bundle matching the hash pair, preferring the one with doc strings, and its size as sent (uncompressed).
/// `version` is the one the device reports. A file that does not decode is logged and treated as a miss.
pub(crate) fn load(
    resolver: &Resolver,
    version: Option<&FullVersionOwned>,
    hash: &ApiHashPairOwned,
) -> Option<(ApiBundleOwned, usize)> {
    for hash in [&hash.with_docs, &hash.no_docs] {
        let Some(hash) = as_hash(hash) else {
            continue;
        };
        let Some(found) = resolver.device_bundle(version, &hash) else {
            continue;
        };
        match ApiBundleOwned::from_ww_bytes_owned(&found.bytes) {
            Ok(bundle) => {
                debug!("API bundle {} from {:?}", found.file_name, found.origin);
                return Some((bundle, found.bytes.len()));
            }
            Err(e) => warn!("API bundle {} does not decode: {e:?}", found.file_name),
        }
    }
    None
}

/// The bundle of hash pair `hash` that `resolver` finds by hash alone (its sets, cache and directories), preferring
/// the one with doc strings; a file that does not decode is logged and treated as a miss.
pub fn load_by_hash(resolver: &Resolver, hash: &ApiHashPairOwned) -> Option<ApiBundleOwned> {
    load(resolver, None, hash).map(|(bundle, _)| bundle)
}

/// The product name of the API with hash `no_docs` (its hash without doc strings, what a CAN node's info carries):
/// the API's short name (API-81), else its root crate's name; `None` when `resolver` finds no bundle of that hash.
pub fn product_by_hash(resolver: &Resolver, no_docs: &[u8]) -> Option<String> {
    let hash = ApiHashPairOwned {
        no_docs: ApiHashOwned {
            hash: no_docs.to_vec(),
        },
        with_docs: ApiHashOwned { hash: Vec::new() },
    };
    let bundle = load_by_hash(resolver, &hash)?;
    if let Some(short) = bundle.short_name {
        return Some(short);
    }
    let root = bundle.crate_version(bundle.root.crate_idx.0).ok()?;
    Some(root.crate_id.to_string())
}

/// A device reported hash as a bundle file's hash; `None` for an empty one (no docs) or one of another length.
fn as_hash(hash: &ApiHashOwned) -> Option<Hash> {
    hash.hash.as_slice().try_into().ok()
}

/// Cache a bundle downloaded from a device, logging a failure ([store_checked]).
pub(crate) fn store(
    resolver: &Resolver,
    api_bundle: &ApiBundleOwned,
    ww_self_bytes: &[u8],
    hash: &ApiHashPairOwned,
) {
    if let Err(e) = store_checked(resolver, api_bundle, ww_self_bytes, hash) {
        warn!("Failed to cache API bundle: {e:?}");
    }
}

/// Keep `ww_self_bytes` (uncompressed, `api_bundle` decoded) in the cache of `resolver`, named after the bundle's
/// root crate. The bytes are hashed as codegen hashes them; bytes matching neither hash of `hash` are an error, as is
/// a root crate name that is not a crate name (it comes from the device and names the file). The file is written
/// whole and renamed into place. `Ok(false)` when the resolver has no cache.
pub(crate) fn store_checked(
    resolver: &Resolver,
    api_bundle: &ApiBundleOwned,
    ww_self_bytes: &[u8],
    hash: &ApiHashPairOwned,
) -> Result<bool> {
    let digest = ww_self::signature::api_hash(ww_self_bytes);
    if [&hash.no_docs, &hash.with_docs]
        .into_iter()
        .filter_map(as_hash)
        .all(|reported| reported != digest)
    {
        bail!(
            "API bundle hash {} matches none of the device reported hashes {hash:?}, not caching it",
            hex::encode(digest)
        );
    }
    let api_crate = api_bundle.crate_version(api_bundle.root.crate_idx.0)?;
    let Some(name) = resolver
        .store_device_bundle(api_crate, ww_self_bytes)
        .with_context(|| format!("caching the API bundle of {}", api_crate.crate_id))?
    else {
        return Ok(false);
    };
    debug!("cached API bundle: {name}");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use wire_weaver::shrink_wrap::SerializeShrinkWrapOwned;
    use ww_snapshots::bundles;
    use ww_version::VersionOwned;

    fn scratch(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("ww_local_registry_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn pair(no_docs: &[u8], with_docs: &[u8]) -> ApiHashPairOwned {
        ApiHashPairOwned {
            no_docs: ApiHashOwned {
                hash: no_docs.to_vec(),
            },
            with_docs: ApiHashOwned {
                hash: with_docs.to_vec(),
            },
        }
    }

    fn bundle_bytes() -> (ApiBundleOwned, Vec<u8>) {
        let bundle = crate::compat::tests::bundle("client", "0.1.0", crate::compat::tests::BLINKY);
        let bytes = bundle.to_ww_bytes_owned().unwrap();
        (bundle, bytes)
    }

    /// A bundle stored as a download stores it is found again by the version the device reports, by another crate's
    /// version (the reported one is for display) and by hash alone.
    #[test]
    fn a_stored_bundle_is_found_by_version_and_by_hash() {
        let root = scratch("found");
        let resolver = Resolver::new().with_cache(&root);
        let (bundle, bytes) = bundle_bytes();
        let hash = ww_self::signature::api_hash(&bytes);
        let reported = pair(&hash, &[]);
        assert!(store_checked(&resolver, &bundle, &bytes, &reported).unwrap());
        let root_crate = bundle.crate_version(bundle.root.crate_idx.0).unwrap();
        let file = ww_snapshots::cache::snapshots_dir(&root)
            .bundles_dir()
            .join(bundles::file_name(root_crate, &hash));
        assert_eq!(fs::read(&file).unwrap(), bytes);

        let other = FullVersionOwned::new("reported_api".into(), VersionOwned::new(0, 3, 0));
        for version in [Some(root_crate), Some(&other), None] {
            let resolver = Resolver::new().with_cache(&root);
            let (found, size) = load(&resolver, version, &reported).unwrap();
            assert_eq!(found.to_ww_bytes_owned().unwrap(), bytes);
            assert_eq!(size, bytes.len());
        }
        let resolver = Resolver::new().with_cache(&root);
        assert!(load_by_hash(&resolver, &reported).is_some());
        assert!(load_by_hash(&resolver, &pair(&[1; 8], &[])).is_none());
        fs::remove_dir_all(&root).unwrap();
    }

    /// A CAN node's product is its API's short name, else its root crate's name, found by the hash it reports.
    #[test]
    fn a_product_is_named_by_its_api_hash() {
        let root = scratch("product");
        let resolver = Resolver::new().with_cache(&root);
        let (mut bundle, _) = bundle_bytes();
        for short in [None, Some("bl")] {
            bundle.short_name = short.map(str::to_owned);
            let bytes = bundle.to_ww_bytes_owned().unwrap();
            let hash = ww_self::signature::api_hash(&bytes);
            assert!(store_checked(&resolver, &bundle, &bytes, &pair(&hash, &[])).unwrap());
            let root_crate = bundle.crate_version(bundle.root.crate_idx.0).unwrap();
            let expected = short.map_or_else(|| root_crate.crate_id.to_string(), str::to_owned);
            assert_eq!(product_by_hash(&resolver, &hash), Some(expected));
        }
        assert_eq!(product_by_hash(&resolver, &[1; 8]), None);
        fs::remove_dir_all(&root).unwrap();
    }

    /// Bytes that match neither reported hash are not kept.
    #[test]
    fn bytes_of_another_hash_are_refused() {
        let root = scratch("refused");
        let resolver = Resolver::new().with_cache(&root);
        let (bundle, bytes) = bundle_bytes();
        let e = store_checked(&resolver, &bundle, &bytes, &pair(&[1; 8], &[2; 8])).unwrap_err();
        assert!(format!("{e}").contains("matches none"), "{e}");
        assert!(
            load_by_hash(&resolver, &pair(&ww_self::signature::api_hash(&bytes), &[])).is_none()
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// The root crate's name comes from the device and names the file: anything but a crate name writes nothing.
    #[test]
    fn only_a_crate_name_names_a_cache_file() {
        let root = scratch("names");
        let resolver = Resolver::new().with_cache(&root);
        let version = |name: &str| FullVersionOwned::new(name.into(), VersionOwned::new(0, 1, 0));
        assert!(
            resolver
                .store_device_bundle(&version("ww_gpio"), b"x")
                .is_ok()
        );
        for name in ["", "../.bashrc", "/tmp/x", "a/b", "a\\b", "ünïcode"] {
            assert!(
                resolver.store_device_bundle(&version(name), b"x").is_err(),
                "{name:?}"
            );
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
