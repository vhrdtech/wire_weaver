//! Device bundles by API hash, through a resolver ([Resolver::device_bundle]): the introspection data of a device
//! that does not send it, or sent it before.
//!
//! Filled by codegen (see `crates/model/wire_weaver_core/src/local_registry.rs`) and by bundles downloaded from devices, into the
//! cache's `snapshots/bundles/` ([ww_snapshots::bundles]); found there, in embedded sets, and in the
//! `api_snapshots/bundles/` of the crate the device names. The version a device reports names the file looked at
//! first; it is for display only and may name another crate than the bundle's root, so a miss looks by hash.

use anyhow::{Context, Result, anyhow, bail};
use std::path::PathBuf;
use tracing::{debug, warn};
use wire_weaver::shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned};
use ww_self::ApiBundleOwned;
use ww_snapshots::Resolver;
use ww_snapshots::bundles::Hash;
use ww_version::{ApiHashOwned, ApiHashPairOwned, FullVersionOwned};

/// Which sources of the resolver a lookup asks.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Search {
    /// The quick ones ([Resolver::device_bundle_nearby]): what is asked before the device
    Nearby,
    /// All of them, also the scan of `CARGO_HOME` and the fetch: for a device that did not send its data
    Everywhere,
}

/// A bundle matching the hash pair, preferring the one with doc strings, and its size as sent (uncompressed).
/// `version` is the one the device reports. A file that does not decode is logged and treated as a miss.
pub(crate) fn load(
    resolver: &Resolver,
    version: Option<&FullVersionOwned>,
    hash: &ApiHashPairOwned,
    search: Search,
) -> Option<(ApiBundleOwned, usize)> {
    if let Some(found) = load_one(resolver, version, &hash.with_docs, search) {
        store_no_docs(resolver, &found.0, hash);
        return Some(found);
    }
    let plain = load_one(resolver, version, &hash.no_docs, search)?;
    Some(stored_with_docs(resolver, &plain.0, hash).unwrap_or(plain))
}

/// The bundle of one hash, see [load].
fn load_one(
    resolver: &Resolver,
    version: Option<&FullVersionOwned>,
    hash: &ApiHashOwned,
    search: Search,
) -> Option<(ApiBundleOwned, usize)> {
    let hash = as_hash(hash)?;
    let found = match search {
        Search::Nearby => resolver.device_bundle_nearby(version, &hash),
        Search::Everywhere => resolver.device_bundle(version, &hash),
    }?;
    match ApiBundleOwned::from_ww_bytes_owned(&found.bytes) {
        Ok(bundle) => {
            debug!("API bundle {} from {:?}", found.file_name, found.origin);
            Some((bundle, found.bytes.len()))
        }
        Err(e) => {
            warn!("API bundle {} does not decode: {e:?}", found.file_name);
            None
        }
    }
}

/// Whether the cache has the documented form of the bundle `sent`, which was sent without docs.
pub(crate) fn has_docs_for(
    resolver: &Resolver,
    sent: &ApiBundleOwned,
    sent_bytes: &[u8],
    hash: &ApiHashPairOwned,
) -> bool {
    let Some(with_docs) = as_hash(&hash.with_docs) else {
        return false;
    };
    ww_self::signature::api_hash(sent_bytes)[..] != with_docs
        && sent
            .crate_version(sent.root.crate_idx.0)
            .ok()
            .and_then(|api_crate| bundle_file(resolver, api_crate, &with_docs))
            .is_some_and(|file| file.exists())
}

/// The form with docs of `plain` when the cache has it by now: another connect may have stored both forms, the one
/// with docs first ([store_no_docs]), between the two lookups of [load].
fn stored_with_docs(
    resolver: &Resolver,
    plain: &ApiBundleOwned,
    hash: &ApiHashPairOwned,
) -> Option<(ApiBundleOwned, usize)> {
    let api_crate = plain.crate_version(plain.root.crate_idx.0).ok()?;
    let file = bundle_file(resolver, api_crate, &as_hash(&hash.with_docs)?)?;
    file.exists()
        .then(|| load_one(resolver, Some(api_crate), &hash.with_docs, Search::Nearby))?
}

/// Where the cache of `resolver` keeps the bundle of `hash`, `None` without a cache.
fn bundle_file(resolver: &Resolver, version: &FullVersionOwned, hash: &Hash) -> Option<PathBuf> {
    let dir = ww_snapshots::cache::snapshots_dir(resolver.cache_root()?).bundles_dir();
    Some(dir.join(ww_snapshots::bundles::file_name(version, hash)))
}

/// The bundle of hash pair `hash` that `resolver` finds by hash alone (its sets, cache and directories), preferring
/// the one with doc strings; a file that does not decode is logged and treated as a miss.
pub fn load_by_hash(resolver: &Resolver, hash: &ApiHashPairOwned) -> Option<ApiBundleOwned> {
    load(resolver, None, hash, Search::Everywhere).map(|(bundle, _)| bundle)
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
pub(crate) fn as_hash(hash: &ApiHashOwned) -> Option<Hash> {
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
    store_no_docs(resolver, api_bundle, hash);
    Ok(true)
}

/// Keeps `api_bundle`, sent with docs, in the cache of `resolver` in both forms, as codegen does: a CAN node's info
/// carries only the hash without docs. The form with docs is written first, and a bundle sent without them writes
/// nothing: [load] would take a form without docs that is there alone, and never ask the device for its docs. Nothing
/// when the form without docs is there already or the resolver has no cache; a failure is logged.
pub(crate) fn store_no_docs(
    resolver: &Resolver,
    api_bundle: &ApiBundleOwned,
    hash: &ApiHashPairOwned,
) {
    let (Some(no_docs), Some(with_docs)) = (as_hash(&hash.no_docs), as_hash(&hash.with_docs))
    else {
        return;
    };
    let encoded = |bundle: &ApiBundleOwned| {
        bundle
            .to_ww_bytes_owned()
            .map_err(|e| anyhow!("encoding it: {e:?}"))
    };
    let stored = || -> Result<()> {
        let api_crate = api_bundle.crate_version(api_bundle.root.crate_idx.0)?;
        if bundle_file(resolver, api_crate, &no_docs).is_none_or(|file| file.exists()) {
            return Ok(());
        }
        let sent = encoded(api_bundle)?;
        if ww_self::signature::api_hash(&sent) != with_docs {
            return Ok(());
        }
        let mut bundle = api_bundle.clone();
        ww_self::signature::drop_docs(&mut bundle);
        let bytes = encoded(&bundle)?;
        let digest = ww_self::signature::api_hash(&bytes);
        if digest != no_docs {
            bail!(
                "it hashes to {}, the device reports {}",
                hex::encode(digest),
                hex::encode(no_docs)
            );
        }
        resolver.store_device_bundle(api_crate, &sent)?;
        resolver.store_device_bundle(api_crate, &bytes)?;
        Ok(())
    };
    if let Err(e) = stored() {
        warn!("Failed to cache the API bundle without docs: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::introspect::ApiOf;
    use crate::config::IntrospectBundle;
    use crate::learned::{self, Whose};
    use std::fs;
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
            let (found, size) = load(&resolver, version, &reported, Search::Everywhere).unwrap();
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

    /// A device that sends its API with docs is named by its hash without docs, all a CAN node's info carries: after
    /// a download, after a connection that found only the bundle with docs, and after one that used a learned record.
    #[test]
    fn a_bundle_with_docs_is_found_by_its_hash_without_docs() {
        let documented = crate::compat::tests::bundle(
            "documented",
            "0.1.0",
            "/// A lamp\n#[ww_api_root(wire = \"w1.0\")] #[effect(edit)] pub trait Lamp { /// On\nfn on(); }",
        );
        let with_docs = documented.to_ww_bytes_owned().unwrap();
        let mut plain = documented.clone();
        ww_self::signature::drop_docs(&mut plain);
        let no_docs = plain.to_ww_bytes_owned().unwrap();
        assert_ne!(no_docs, with_docs, "the API has docs");
        let reported = pair(
            &ww_self::signature::api_hash(&no_docs),
            &ww_self::signature::api_hash(&with_docs),
        );
        let product = |root: &PathBuf| {
            let resolver = Resolver::new().with_cache(root);
            product_by_hash(&resolver, &reported.no_docs.hash)
        };

        let root = scratch("docs_download");
        let resolver = Resolver::new().with_cache(&root);
        assert!(store_checked(&resolver, &documented, &with_docs, &reported).unwrap());
        assert_eq!(product(&root).as_deref(), Some("test_api"));
        fs::remove_dir_all(&root).unwrap();

        let root = scratch("docs_cached");
        let resolver = Resolver::new().with_cache(&root);
        let api_crate = documented
            .crate_version(documented.root.crate_idx.0)
            .unwrap();
        resolver.store_device_bundle(api_crate, &with_docs).unwrap();
        assert_eq!(product(&root), None);
        assert!(load(&resolver, None, &reported, Search::Everywhere).is_some());
        assert_eq!(product(&root).as_deref(), Some("test_api"));
        fs::remove_dir_all(&root).unwrap();

        // a connect that uses a learned record does not look for the bundle
        let root = scratch("docs_learned");
        let resolver = Resolver::new().with_cache(&root);
        let device = Whose::Device { client: None };
        let learn = |sent: &ApiBundleOwned, bytes: &[u8]| {
            let api_of = ApiOf::Device { client: None };
            let hash = reported.clone();
            let (sent, size) = (sent.clone(), bytes.len());
            let mut learned =
                IntrospectBundle::from_sent_to_keep(sent, hash, size, &resolver, api_of).unwrap();
            learned::store(&resolver, &mut learned, device, None);
            assert!(learned::load(&resolver, &reported, device).is_some());
        };
        // sent without docs: that form alone would hide the docs from the next connect
        learn(&plain, &no_docs);
        assert_eq!(product(&root), None);
        learn(&documented, &with_docs);
        assert_eq!(product(&root).as_deref(), Some("test_api"));
        let resolver = Resolver::new().with_cache(&root);
        let (found, _) = load(&resolver, None, &reported, Search::Everywhere).unwrap();
        assert_eq!(found.to_ww_bytes_owned().unwrap(), with_docs);
        // both forms stored after a lookup missed the one with docs, and before it looked for the other
        let (found, _) = stored_with_docs(&resolver, &plain, &reported).unwrap();
        assert_eq!(found.to_ww_bytes_owned().unwrap(), with_docs);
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
