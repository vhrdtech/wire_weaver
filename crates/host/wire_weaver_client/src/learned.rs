//! Checked results of learning an API, kept in the cache by API hash (CLT-99): a connect that met a device's API
//! before, with the same client, skips the snapshot reads, signature checks and the resource comparison.
//!
//! A record holds what [IntrospectBundle::from_sent] and the API match computed: the introspection data as sent, the
//! bundle with its skipped definitions put back (before generics are instantiated), the definitions put back from
//! the definition cache, the messages the put-back logged, and for a device's API compared with a generated client's
//! of another hash, the verdict of every client resource. Records live in `<cache root>/learned/`, one file per
//! client and device API pair. Only a complete put-back is kept: one that left a definition skipped is learned again
//! next time, when a snapshot may have arrived.
//!
//! The cache is untrusted input. A record file has a fixed header (magic, [FORMAT], payload length, SHA-256 of the
//! payload) and a shrink_wrap payload; the file name comes from the key, never from the file. A file past
//! [LEARNED_FILE_BYTES_MAX], of another format, with another length or checksum, or whose payload doesn't decode or
//! holds another key, is ignored: the API is learned in full and the file written again. A loaded put-back still goes
//! through [ww_self::generics::prepare], which checks its structure, and the sent bytes are checked against the API
//! hash. Definitions are not checked against their signatures again: a record is as trusted as the cache directory.

use crate::compat::ApiCompat;
use crate::config::IntrospectBundle;
use crate::local_registry;
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{debug, info, warn};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned;
use ww_self::ApiBundleOwned;
use ww_self::definition_cache::Kind;
use ww_self::inline::FromCache;
use ww_snapshots::Resolver;
use ww_version::{ApiHashPairOwned, FullVersionOwned, WireVersion};

/// The record format. Bump it when the record, the put-back ([ww_self::inline]) or the resource comparison
/// ([crate::compat]) change what they produce: records of another format are learned again.
const FORMAT: u16 = 2;

/// First bytes of a record file.
const MAGIC: [u8; 8] = *b"wwlearn\0";

/// Magic, format, payload length, SHA-256 of the payload.
const HEADER_LEN: usize = MAGIC.len() + 2 + 4 + 32;

/// Directory of the records under the cache root.
pub(crate) const LEARNED_DIR: &str = "learned";

/// A record file: two bundles of one API (each at most `BUNDLE_FILE_BYTES_MAX`) and the verdicts of its resources.
pub(crate) const LEARNED_FILE_BYTES_MAX: u64 = 40 << 20;

/// Whose API a record holds.
#[derive(Clone, Copy)]
pub(crate) enum Whose<'a> {
    /// A generated client's own
    Client,
    /// A device's, learned for the generated client of `client`'s hash, or for a dynamic client (`None`)
    Device {
        client: Option<&'a ApiHashPairOwned>,
    },
}

/// What a fresh put-back leaves for [store]: the parts of a record [IntrospectBundle] doesn't hold.
#[derive(Debug)]
pub(crate) struct Fresh {
    /// The bundle with its skipped definitions put back, before [ww_self::generics::prepare]
    pub(crate) put_back: Vec<u8>,
    pub(crate) warnings: Vec<String>,
    pub(crate) infos: Vec<String>,
}

/// A record found for an API.
pub(crate) struct Hit {
    pub(crate) bundle: IntrospectBundle,
    /// The client's resources against the device's, when the record has them
    pub(crate) compat: Option<ApiCompat>,
}

#[derive_shrink_wrap(owned, final_structure)]
struct KeyOwned {
    /// `wire_weaver_client`'s version: the put-back and the comparison are its code
    crate_version: String,
    whose: WhoseOwned,
    api: ApiHashPairOwned,
}

#[derive_shrink_wrap(owned, final_structure, ww_repr = unib32)]
enum WhoseOwned {
    Client,
    Device { client: Option<ApiHashPairOwned> },
}

#[derive_shrink_wrap(owned, final_structure)]
struct RecordOwned {
    /// The encoded [KeyOwned] the record was learned for
    key: Vec<u8>,
    /// The introspection data as sent: its hash is one of `key.api`
    sent: Vec<u8>,
    /// The bundle with its skipped definitions put back, before generics are instantiated
    put_back: Vec<u8>,
    from_cache: Vec<FromCacheOwned>,
    /// Logged as warnings again when the record is used
    warnings: Vec<String>,
    /// Logged as infos again when the record is used
    infos: Vec<String>,
    /// The client's resources against the device's, [ApiCompat::to_flat]
    compat: Option<Vec<FlatNodeOwned>>,
}

#[derive_shrink_wrap(owned, final_structure)]
struct FromCacheOwned {
    is_trait: bool,
    crate_version: FullVersionOwned,
    name: String,
    signature: Vec<u8>,
    snapshot_signature: Option<Vec<u8>>,
}

/// One resource of an [ApiCompat] tree, listed parents first.
#[derive_shrink_wrap(owned, final_structure, derive(Clone, Debug))]
pub(crate) struct FlatNodeOwned {
    /// Position of the parent in the list, before this one; `None` at the root
    pub(crate) parent: Option<u32>,
    pub(crate) id: u32,
    pub(crate) ident: String,
    pub(crate) is_array: bool,
    pub(crate) is_keys: bool,
    pub(crate) is_property: bool,
    pub(crate) since: Option<FlatSinceOwned>,
    pub(crate) verdict: FlatVerdictOwned,
}

#[derive_shrink_wrap(owned, final_structure, derive(Clone, Debug))]
pub(crate) struct FlatSinceOwned {
    pub(crate) since: WireVersion,
    pub(crate) crate_id: String,
    pub(crate) root: bool,
    pub(crate) device_wire: Option<WireVersion>,
}

#[derive_shrink_wrap(owned, final_structure, derive(Clone, Debug), ww_repr = unib32)]
pub(crate) enum FlatVerdictOwned {
    Compatible,
    Missing,
    Omitted,
    Incompatible { reason: String },
    Unknown,
}

impl Whose<'_> {
    /// The encoded key of `api`'s record.
    fn key(&self, api: &ApiHashPairOwned) -> Result<Vec<u8>> {
        let key = KeyOwned {
            crate_version: env!("CARGO_PKG_VERSION").to_owned(),
            whose: match self {
                Whose::Client => WhoseOwned::Client,
                Whose::Device { client } => WhoseOwned::Device {
                    client: client.cloned(),
                },
            },
            api: api.clone(),
        };
        key.to_ww_bytes_owned()
            .map_err(|e| anyhow::anyhow!("{e:?}"))
            .context("encoding the key")
    }
}

/// The record of `api`, `None` without a cache, without a record, or with one that can't be used (logged).
pub(crate) fn load(resolver: &Resolver, api: &ApiHashPairOwned, whose: Whose<'_>) -> Option<Hit> {
    resolver.cache_root()?;
    let key = whose.key(api).inspect_err(|e| debug!("{e:#}")).ok()?;
    let path = path(resolver, &key)?;
    let bytes = match read(&path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return None,
        Err(e) => {
            warn!("{}: {e:#}, learning the API again", path.display());
            return None;
        }
    };
    let record = match payload(&bytes) {
        Ok(Some(record)) => record,
        Ok(None) => {
            debug!("{} is of another format", path.display());
            return None;
        }
        Err(e) => {
            warn!("{}: {e:#}, learning the API again", path.display());
            return None;
        }
    };
    if record.key != key {
        debug!("{} is of another client build", path.display());
        return None;
    }
    let sent = record.sent.clone();
    match hit(record, api) {
        Ok(hit) => {
            if let Whose::Device { .. } = whose
                && local_registry::has_docs_for(resolver, &hit.bundle.sent_api_bundle, &sent, api)
            {
                debug!("the cache has the docs by now, learning the API again");
                return None;
            }
            if let Whose::Device { .. } = whose {
                local_registry::store_no_docs(resolver, &hit.bundle.sent_api_bundle, api);
            }
            Some(hit)
        }
        Err(e) => {
            warn!("{}: {e:#}, learning the API again", path.display());
            None
        }
    }
}

/// Keeps what `bundle` learned of `api`, when it was learned fresh ([IntrospectBundle::fresh]) and the resolver has
/// a cache; `compat`: the device's resources checked against the client's. Failing to write is logged.
pub(crate) fn store(
    resolver: &Resolver,
    bundle: &mut IntrospectBundle,
    whose: Whose<'_>,
    compat: Option<&ApiCompat>,
) {
    let Some(fresh) = bundle.fresh.take() else {
        return;
    };
    if resolver.cache_root().is_none() {
        return;
    }
    let key = match whose.key(&bundle.api_hash) {
        Ok(key) => key,
        Err(e) => {
            debug!("{e:#}");
            return;
        }
    };
    let Some(path) = path(resolver, &key) else {
        return;
    };
    if let Err(e) = write(&path, key, bundle, &fresh, compat) {
        debug!("not keeping the learned API in {}: {e:#}", path.display());
    }
}

/// The file of the encoded `key`: its name is the key's hash, nothing of a file names another.
fn path(resolver: &Resolver, key: &[u8]) -> Option<PathBuf> {
    let root = resolver.cache_root()?;
    let name = hex::encode(&Sha256::digest(key)[..16]);
    Some(root.join(LEARNED_DIR).join(format!("{name}.swl")))
}

/// The file's bytes, `Ok(None)` when there is none; refused past [LEARNED_FILE_BYTES_MAX].
fn read(path: &std::path::Path) -> Result<Option<Vec<u8>>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context("opening"),
    };
    let mut bytes = vec![];
    file.take(LEARNED_FILE_BYTES_MAX + 1)
        .read_to_end(&mut bytes)
        .context("reading")?;
    ensure!(
        bytes.len() as u64 <= LEARNED_FILE_BYTES_MAX,
        "larger than {LEARNED_FILE_BYTES_MAX} bytes"
    );
    Ok(Some(bytes))
}

/// The record in a file's `bytes`, `Ok(None)` for another format.
fn payload(bytes: &[u8]) -> Result<Option<RecordOwned>> {
    let Some((header, payload)) = bytes.split_at_checked(HEADER_LEN) else {
        bail!("shorter than its header");
    };
    let (magic, rest) = header.split_at(MAGIC.len());
    ensure!(magic == MAGIC, "not a learned API record");
    let (format, rest) = rest.split_at(2);
    if u16::from_le_bytes([format[0], format[1]]) != FORMAT {
        return Ok(None);
    }
    let (len, checksum) = rest.split_at(4);
    let len = u32::from_le_bytes([len[0], len[1], len[2], len[3]]);
    ensure!(
        u64::from(len) == payload.len() as u64,
        "{} payload bytes, the header says {len}",
        payload.len()
    );
    ensure!(
        Sha256::digest(payload).as_slice() == checksum,
        "checksum mismatch"
    );
    let record = RecordOwned::from_ww_bytes_owned(payload)
        .map_err(|e| anyhow::anyhow!("{e:?}"))
        .context("decoding")?;
    Ok(Some(record))
}

fn hit(record: RecordOwned, api: &ApiHashPairOwned) -> Result<Hit> {
    ensure!(
        sent_matches(&record.sent, api),
        "introspection data of another hash"
    );
    let sent = ApiBundleOwned::from_ww_bytes_owned(&record.sent)
        .map_err(|e| anyhow::anyhow!("{e:?}"))
        .context("decoding the introspection data")?;
    let mut api_bundle = ApiBundleOwned::from_ww_bytes_owned(&record.put_back)
        .map_err(|e| anyhow::anyhow!("{e:?}"))
        .context("decoding the put-back bundle")?;
    ww_self::generics::prepare(&mut api_bundle).context("malformed put-back bundle")?;
    let compat = match record.compat {
        Some(flat) => Some(ApiCompat::from_flat(flat).context("malformed resource verdicts")?),
        None => None,
    };
    for warning in &record.warnings {
        warn!("{warning}");
    }
    for info in &record.infos {
        info!("{info}");
    }
    let from_cache: Vec<FromCache> = record.from_cache.into_iter().map(Into::into).collect();
    Ok(Hit {
        bundle: IntrospectBundle {
            api_bundle: Arc::new(api_bundle),
            api_hash: api.clone(),
            sent_api_bundle: Arc::new(sent),
            sent_size: record.sent.len(),
            from_cache: from_cache.into(),
            detail: None,
            fresh: None,
        },
        compat,
    })
}

fn write(
    path: &std::path::Path,
    key: Vec<u8>,
    bundle: &IntrospectBundle,
    fresh: &Fresh,
    compat: Option<&ApiCompat>,
) -> Result<()> {
    let record = RecordOwned {
        key,
        sent: bundle
            .sent_api_bundle
            .to_ww_bytes_owned()
            .map_err(|e| anyhow::anyhow!("{e:?}"))?,
        put_back: fresh.put_back.clone(),
        from_cache: bundle.from_cache.iter().map(Into::into).collect(),
        warnings: fresh.warnings.clone(),
        infos: fresh.infos.clone(),
        compat: compat.map(ApiCompat::to_flat),
    };
    ensure!(
        sent_matches(&record.sent, &bundle.api_hash),
        "the introspection data encodes to bytes of another hash"
    );
    let payload = record
        .to_ww_bytes_owned()
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let len = u32::try_from(payload.len()).context("payload length")?;
    let mut bytes = Vec::with_capacity(HEADER_LEN + payload.len());
    bytes.extend_from_slice(&MAGIC);
    bytes.extend_from_slice(&FORMAT.to_le_bytes());
    bytes.extend_from_slice(&len.to_le_bytes());
    bytes.extend_from_slice(&Sha256::digest(&payload));
    bytes.extend_from_slice(&payload);
    ensure!(
        bytes.len() as u64 <= LEARNED_FILE_BYTES_MAX,
        "{} bytes, more than {LEARNED_FILE_BYTES_MAX}",
        bytes.len()
    );
    let (dir, name) = (
        path.parent().context("record path without a directory")?,
        path.file_name().context("record path without a name")?,
    );
    ww_snapshots::cache::store_file(dir, &name.to_string_lossy(), &bytes)?;
    Ok(())
}

/// Whether `sent` are the bytes one of `api`'s hashes names.
fn sent_matches(sent: &[u8], api: &ApiHashPairOwned) -> bool {
    let digest = ww_self::signature::api_hash(sent);
    [&api.no_docs, &api.with_docs]
        .iter()
        .any(|h| !h.hash.is_empty() && h.hash == digest)
}

impl From<&FromCache> for FromCacheOwned {
    fn from(f: &FromCache) -> Self {
        FromCacheOwned {
            is_trait: f.kind == Kind::Trait,
            crate_version: f.crate_version.clone(),
            name: f.name.clone(),
            signature: f.signature.clone(),
            snapshot_signature: f.snapshot_signature.clone(),
        }
    }
}

impl From<FromCacheOwned> for FromCache {
    fn from(f: FromCacheOwned) -> Self {
        FromCache {
            kind: if f.is_trait { Kind::Trait } else { Kind::Type },
            crate_version: f.crate_version,
            name: f.name,
            signature: f.signature,
            snapshot_signature: f.snapshot_signature,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::introspect::ApiOf;
    use crate::compat::tests::{BLINKY, bundle};
    use std::path::Path;
    use wire_weaver::shrink_wrap::SerializeShrinkWrapOwned;
    use ww_version::ApiHashOwned;

    /// Blinky without `led_off`: the client's `led_off` is missing on such a device.
    const BLINKY_ON_ONLY: &str = r#"
        #[ww_api_root(wire = "w1.0")]
        #[effect(edit)]
        pub trait Blinky {
            fn led_on();
        }
    "#;

    /// Blinky with a blink: another API than both.
    const BLINKY_BLINK: &str = r#"
        #[ww_api_root(wire = "w1.0")]
        #[effect(edit)]
        pub trait Blinky {
            fn led_on();
            fn led_off();
            fn blink();
        }
    "#;

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("ww_learned_{name}_{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        root
    }

    /// The bytes of the API in `lib_rs` and its hash pair, as codegen gives a generated client.
    fn api(name: &str, lib_rs: &str) -> (Vec<u8>, ApiHashPairOwned) {
        hashed(&bundle(name, "0.1.0", lib_rs))
    }

    fn hashed(bundle: &ApiBundleOwned) -> (Vec<u8>, ApiHashPairOwned) {
        let bytes = bundle.to_ww_bytes_owned().unwrap();
        let hash = ApiHashPairOwned {
            no_docs: ApiHashOwned {
                hash: ww_self::signature::api_hash(&bytes).to_vec(),
            },
            with_docs: ApiHashOwned { hash: vec![] },
        };
        (bytes, hash)
    }

    /// The generated client's API learned by a new resolver on the cache at `root`, as a new process does, and the
    /// put-backs it ran.
    fn client(
        root: &Path,
        (bytes, hash): &(Vec<u8>, ApiHashPairOwned),
    ) -> (IntrospectBundle, usize) {
        let resolver = Resolver::new().with_cache(root);
        let bundle = IntrospectBundle::from_client(bytes, hash.clone(), None, &resolver).unwrap();
        (bundle, resolver.inline_runs())
    }

    /// The only record under `root`.
    fn record(root: &Path) -> PathBuf {
        let files: Vec<_> = fs::read_dir(root.join(LEARNED_DIR))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1, "{files:?}");
        files.into_iter().next().unwrap()
    }

    fn encoded(bundle: &IntrospectBundle) -> (Vec<u8>, Vec<u8>, usize) {
        (
            bundle.api_bundle.to_ww_bytes_owned().unwrap(),
            bundle.sent_api_bundle.to_ww_bytes_owned().unwrap(),
            bundle.sent_size,
        )
    }

    #[test]
    fn a_hit_skips_the_put_back() {
        let root = scratch("hit");
        let api = api("learned_hit", BLINKY);
        let (learned, runs) = client(&root, &api);
        assert_eq!(runs, 1);
        let (hit, runs) = client(&root, &api);
        assert_eq!(runs, 0, "a hit puts nothing back");
        assert_eq!(encoded(&hit), encoded(&learned));
        assert_eq!(hit.api_hash.no_docs.hash, api.1.no_docs.hash);
        fs::remove_dir_all(&root).unwrap();
    }

    /// A put-back that left a definition skipped is not kept: one a snapshot that arrives later has is put back
    /// next time.
    #[test]
    fn an_incomplete_put_back_is_not_kept() {
        let root = scratch("incomplete");
        let source = r#"
            #[ww_api_root(wire = "w1.0")]
            #[effect(edit)]
            pub trait Api {
                ww_impl!(sub: Subgroup);
            }

            #[ww_trait]
            #[effect(edit)]
            trait Subgroup {
                fn m1();
            }
        "#;
        let sent =
            crate::compat::tests::skip_subgroup(bundle("learned_incomplete", "0.1.0", source));
        let api = hashed(&sent);
        for _ in 0..2 {
            let (_, runs) = client(&root, &api);
            assert_eq!(runs, 1);
            assert!(!root.join(LEARNED_DIR).exists(), "nothing is kept");
        }
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn a_damaged_record_is_learned_again_and_rewritten() {
        let root = scratch("damaged");
        let api = api("learned_damaged", BLINKY);
        client(&root, &api);
        let path = record(&root);
        let good = fs::read(&path).unwrap();
        let mut flipped = good.clone();
        *flipped.last_mut().unwrap() ^= 1;
        let mut other_format = good.clone();
        other_format[MAGIC.len()] ^= 0xff;
        let mut other_magic = good.clone();
        other_magic[0] ^= 1;
        let mut longer = good.clone();
        longer.push(0);
        let damaged = [
            ("a flipped payload byte", flipped),
            ("another format", other_format),
            ("another magic", other_magic),
            ("a byte appended", longer),
            ("half of it", good[..good.len() / 2].to_vec()),
            ("less than its header", good[..HEADER_LEN - 1].to_vec()),
            ("nothing", vec![]),
        ];
        for (what, bytes) in damaged {
            fs::write(&path, &bytes).unwrap();
            let (_, runs) = client(&root, &api);
            assert_eq!(runs, 1, "{what}: learned again");
            assert_eq!(fs::read(&path).unwrap(), good, "{what}: written again");
            let (_, runs) = client(&root, &api);
            assert_eq!(runs, 0, "{what}: used once rewritten");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_past_the_size_limit_is_not_read() {
        let root = scratch("oversized");
        let api = api("learned_oversized", BLINKY);
        client(&root, &api);
        let path = record(&root);
        let good = fs::read(&path).unwrap();
        // sparse: nothing is written, the length alone is past the limit
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(LEARNED_FILE_BYTES_MAX + 1)
            .unwrap();
        let (_, runs) = client(&root, &api);
        assert_eq!(runs, 1);
        assert_eq!(fs::read(&path).unwrap(), good);
        fs::remove_dir_all(&root).unwrap();
    }

    /// A file names nothing: a record moved under another API's name is that API's no more.
    #[test]
    fn a_record_under_another_name_is_refused() {
        let root = scratch("renamed");
        let a = api("learned_renamed", BLINKY);
        let b = api("learned_renamed", BLINKY_ON_ONLY);
        client(&root, &a);
        let a_path = record(&root);
        let a_bytes = fs::read(&a_path).unwrap();
        fs::remove_file(&a_path).unwrap();
        client(&root, &b);
        let b_path = record(&root);
        fs::write(&b_path, &a_bytes).unwrap();
        let (bundle, runs) = client(&root, &b);
        assert_eq!(runs, 1);
        assert_eq!(bundle.api_hash.no_docs.hash, b.1.no_docs.hash);
        assert_ne!(fs::read(&b_path).unwrap(), a_bytes, "written again");
        fs::remove_dir_all(&root).unwrap();
    }

    /// A validated config loads the client's API on a thread of its own: waiting for it gives what loading it in
    /// place gives, to every clone of the config, and a reconnect finds it loaded.
    #[test]
    fn the_client_api_loads_while_the_connect_goes_on() {
        let root = scratch("background");
        let api = api("learned_background", BLINKY);
        let (in_place, _) = client(&root, &api);
        let resolver: &'static Resolver = Box::leak(Box::new(Resolver::new().with_cache(&root)));
        let config = crate::ClientConfig::new()
            .introspect_client(&api.0, api.1.clone())
            .resolver(resolver)
            .validate()
            .unwrap();
        let loading = config
            .introspect_client
            .clone()
            .expect("a generated client's API");
        assert_eq!(loading.api_hash.no_docs.hash, api.1.no_docs.hash);
        let loaded = loading.wait().unwrap();
        assert_eq!(encoded(&loaded), encoded(&in_place));
        let again = config.introspect_client.expect("a clone").wait().unwrap();
        assert_eq!(encoded(&again), encoded(&in_place));
        fs::remove_dir_all(&root).unwrap();
    }

    /// Introspection data that doesn't decode fails the connect, as it did the config when it loaded in place; every
    /// clone of the config fails the same.
    #[test]
    fn a_malformed_client_api_fails_at_the_wait() {
        let root = scratch("malformed");
        let resolver: &'static Resolver = Box::leak(Box::new(Resolver::new().with_cache(&root)));
        let (_, hash) = api("learned_malformed", BLINKY);
        let config = crate::ClientConfig::new()
            .introspect_client(&[0xff; 3], hash)
            .resolver(resolver)
            .validate()
            .unwrap();
        let loading = config.introspect_client.expect("a generated client's API");
        let first = loading.wait().expect_err("malformed").to_string();
        assert_eq!(
            loading.clone().wait().expect_err("still").to_string(),
            first
        );
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
    }

    /// A device's record holds the comparison with the client's API, and is used only for that client and that
    /// device API.
    #[test]
    fn a_device_record_is_of_one_client_and_device_api() {
        let root = scratch("device");
        let client_api = api("learned_device_client", BLINKY);
        let (client_bundle, _) = client(&root, &client_api);
        let (device_bytes, device_hash) = api("learned_device", BLINKY_ON_ONLY);
        let (_, other_hash) = api("learned_device_other", BLINKY_BLINK);
        for hash in [&client_api.1, &device_hash] {
            assert_ne!(other_hash.no_docs.hash, hash.no_docs.hash);
        }

        let resolver = Resolver::new().with_cache(&root);
        let mut device = IntrospectBundle::from_sent_to_keep(
            ApiBundleOwned::from_ww_bytes_owned(&device_bytes).unwrap(),
            device_hash.clone(),
            device_bytes.len(),
            &resolver,
            ApiOf::Device {
                client: Some(&client_bundle),
            },
        )
        .unwrap();
        let compat = ApiCompat::new(&client_bundle.api_bundle, &device.api_bundle, &resolver);
        assert!(!compat.mismatches().is_empty(), "led_off is missing");
        let mine = Whose::Device {
            client: Some(&client_bundle.api_hash),
        };
        store(&resolver, &mut device, mine, Some(&compat));

        let resolver = Resolver::new().with_cache(&root);
        let hit =
            load(&resolver, &device_hash, mine).expect("the record of this client and device");
        assert_eq!(resolver.inline_runs(), 0);
        assert_eq!(encoded(&hit.bundle), encoded(&device));
        let kept = hit.compat.expect("the comparison is kept");
        assert_eq!(kept.mismatches(), compat.mismatches());

        let dynamic = Whose::Device { client: None };
        let other_client = Whose::Device {
            client: Some(&other_hash),
        };
        assert!(
            load(&resolver, &device_hash, dynamic).is_none(),
            "a dynamic client"
        );
        assert!(
            load(&resolver, &device_hash, other_client).is_none(),
            "another client"
        );
        assert!(
            load(&resolver, &other_hash, mine).is_none(),
            "another device API"
        );
        assert!(
            load(&resolver, &device_hash, Whose::Client).is_none(),
            "a client's own"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// A list of verdicts [ApiCompat::to_flat] doesn't write is refused.
    #[test]
    fn verdicts_out_of_order_or_twice_are_refused() {
        let client = bundle("learned_flat_client", "0.1.0", BLINKY);
        let device = bundle("learned_flat_device", "0.1.0", BLINKY_ON_ONLY);
        let flat = ApiCompat::new(&client, &device, crate::test_resolver()).to_flat();
        assert_eq!(flat.len(), 2, "{flat:?}");
        assert!(ApiCompat::from_flat(flat.clone()).is_some());

        let mut own_parent = flat.clone();
        own_parent[1].parent = Some(1);
        assert!(ApiCompat::from_flat(own_parent).is_none());
        let mut twice = flat.clone();
        twice.push(flat[0].clone());
        assert!(ApiCompat::from_flat(twice).is_none());
        let mut later_parent = flat;
        later_parent[0].parent = Some(1);
        assert!(ApiCompat::from_flat(later_parent).is_none());
    }
}
