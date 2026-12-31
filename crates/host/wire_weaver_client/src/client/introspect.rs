use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use crate::Promise;
use crate::Stream;
use crate::blocking::off_runtime;
use crate::config::IntrospectBundle;
use crate::event_loop::commander::TransportCommander;
use crate::learned;
use crate::local_registry::{self, Search};
use anyhow::{Context, Result, bail};
use im_promise::{Spec, Unit};
use tokio::sync::Semaphore;
use tracing::{debug, warn};
use wire_weaver::shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned};
use ww_client_server::{PathKindOwned, ResourceIndex};
use ww_self::ApiBundleOwned;
use ww_self::inline::{FromCache, Inlined, NotInlined};
use ww_self::signature::SIGNATURE_LEN;
use ww_snapshots::Resolver;
use ww_version::{ApiHashPairOwned, FullVersionOwned};

/// The name of an introspection download's promise.
const INTROSPECT: &str = "introspect";

/// The turns of a connection's introspection downloads, by the path of the API's root. A device sends the answer as
/// stream data at that path without the request's seq, so two downloads at once would each get both answers mixed.
#[derive(Clone, Default)]
pub(crate) struct Downloads(Arc<Mutex<HashMap<Vec<ResourceIndex>, Weak<Semaphore>>>>);

impl Downloads {
    /// One permit for the root at `path`, shared for as long as a download holds or awaits it.
    pub(crate) fn turn(&self, path: &[ResourceIndex]) -> Arc<Semaphore> {
        let mut turns = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(turn) = turns.get(path).and_then(Weak::upgrade) {
            return turn;
        }
        turns.retain(|_, turn| turn.strong_count() > 0);
        let turn = Arc::new(Semaphore::new(1));
        turns.insert(path.to_vec(), Arc::downgrade(&turn));
        turn
    }
}

#[derive(Clone)]
pub struct Introspect {
    transport_cmd_tx: TransportCommander,
    /// The device's API crate and version: with the hash, the name of its cache file
    version: FullVersionOwned,
    hash: ApiHashPairOwned,
    timeout: Duration,
    /// The connection's resolver: finds the device's bundle by hash, puts back what the device left out.
    resolver: &'static Resolver,
}

impl Introspect {
    pub(crate) fn new(
        transport_cmd_tx: TransportCommander,
        version: FullVersionOwned,
        hash: ApiHashPairOwned,
        resolver: &'static Resolver,
    ) -> Self {
        let timeout = transport_cmd_tx.default_timeout();
        Introspect {
            transport_cmd_tx,
            version,
            hash,
            timeout,
            resolver,
        }
    }

    /// Use a provided timeout instead of the default one propagated from Commander.
    /// Download fails if no data is received from a device during this time,
    /// it is restarted after each received chunk.
    pub fn with_timeout(self, timeout: Duration) -> Self {
        Self { timeout, ..self }
    }

    /// Load introspect data from the local cache (the root of the connection's resolver's cache, `~/.wire_weaver/`
    /// by default) or another source of the resolver if available, which may take tens of seconds
    /// ([Resolver::device_bundle]).
    /// Otherwise download it from a device and cache.
    ///
    /// Additionally, if introspect data with doc strings is available in the cache, it will be loaded instead.
    ///
    /// See also: [Introspect::download]
    pub async fn get(self) -> Result<Option<ApiBundleOwned>> {
        let resolver = self.resolver;
        let found = match self.load_off_runtime(Search::Everywhere).await {
            Some(sized) => Some(sized),
            None => {
                self.cache_miss_msg();
                self.download_as_sent().await?
            }
        };
        match found {
            Some((bundle, _)) => inlined_blocking(bundle, resolver).await.map(Some),
            None => Ok(None),
        }
    }

    /// Load introspect data from the local cache (the root of the connection's resolver's cache, `~/.wire_weaver/`
    /// by default) if available.
    /// Otherwise download it from a device and cache.
    ///
    /// Additionally, if introspect data with doc strings is available in the cache, it will be loaded instead.
    ///
    /// See also: [Introspect::download_blocking]
    pub fn get_blocking(self) -> Result<Option<ApiBundleOwned>> {
        let resolver = self.resolver;
        let found = match load_cached(self.resolver, &self.version, &self.hash, Search::Everywhere)
        {
            Some(sized) => Some(sized),
            None => {
                self.cache_miss_msg();
                self.download_as_sent_blocking()?
            }
        };
        found
            .map(|(bundle, _)| inlined(bundle, resolver))
            .transpose()
    }

    /// What a connect takes: the introspection data as sent by the device (without traits and types known from
    /// snapshots put back) and its size. Unlike [Introspect::get] it asks the device before the slow sources.
    pub(crate) async fn get_as_sent(self) -> Result<Option<(ApiBundleOwned, usize)>> {
        if let Some(sized) = self.load_off_runtime(Search::Nearby).await {
            return Ok(Some(sized));
        }
        self.cache_miss_msg();
        self.ask_then_search().await
    }

    async fn load_off_runtime(&self, search: Search) -> Option<(ApiBundleOwned, usize)> {
        let (resolver, version, hash) = (self.resolver, self.version.clone(), self.hash.clone());
        off_runtime(move || load_cached(resolver, &version, &hash, search)).await
    }

    /// The device's own data, else (introspection off, or the download failed) what every source of the resolver
    /// has: the slow ones are asked only when the device did not help.
    async fn ask_then_search(self) -> Result<Option<(ApiBundleOwned, usize)>> {
        let sent = self.clone().download_as_sent().await;
        if let Ok(Some(sized)) = sent {
            return Ok(Some(sized));
        }
        match self.load_off_runtime(Search::Everywhere).await {
            Some(sized) => Ok(Some(sized)),
            None => sent,
        }
    }

    /// [Introspect::get_as_sent], blocking.
    pub(crate) fn get_as_sent_blocking(self) -> Result<Option<(ApiBundleOwned, usize)>> {
        let load = |search| load_cached(self.resolver, &self.version, &self.hash, search);
        if let Some(sized) = load(Search::Nearby) {
            return Ok(Some(sized));
        }
        self.cache_miss_msg();
        let sent = self.clone().download_as_sent_blocking();
        if let Ok(Some(sized)) = sent {
            return Ok(Some(sized));
        }
        match load_cached(self.resolver, &self.version, &self.hash, Search::Everywhere) {
            Some(sized) => Ok(Some(sized)),
            None => sent,
        }
    }

    /// [Introspect::get] as a [Promise] for an immediate mode UI: done at once from the cache, else downloaded on the
    /// connection's promise runtime, with the bytes received as its progress. An error when the device has
    /// introspection disabled.
    #[must_use = "dropping a Promise cancels its download"]
    pub fn get_promise(self) -> Promise<ApiBundleOwned> {
        let found = load_cached(self.resolver, &self.version, &self.hash, Search::Everywhere);
        if let Some((bundle, _)) = found {
            return match inlined(bundle, self.resolver) {
                Ok(bundle) => Promise::done(bundle, INTROSPECT),
                Err(e) => Promise::error(crate::Error::Other(format!("{e:#}")), INTROSPECT),
            };
        }
        self.cache_miss_msg();
        self.download_promise()
    }

    /// [Introspect::download] as a [Promise]: skips the local cache lookup and caches what it got, with the bytes
    /// received as its progress. An error when the device has introspection disabled.
    #[must_use = "dropping a Promise cancels its download"]
    pub fn download_promise(self) -> Promise<ApiBundleOwned> {
        let runtime = match self.transport_cmd_tx.promises.get() {
            Ok(runtime) => runtime,
            Err(e) => return Promise::error(e, INTROSPECT),
        };
        Promise::call_with(&runtime, Spec::read(INTROSPECT), move |progress| {
            let this = self.clone();
            let progress = progress.clone();
            async move {
                let resolver = this.resolver;
                let received = |bytes: usize| progress.set(bytes as u64, None, Unit::Bytes);
                match this.download_counted(received).await {
                    Ok(Some((bundle, _))) => inlined_blocking(bundle, resolver).await,
                    Ok(None) => Err(anyhow::anyhow!("device did not provide introspection data")),
                    Err(e) => Err(e),
                }
                .map_err(client_error)
            }
        })
    }

    /// Download introspect data from a remote device, skipping the local cache lookup, and cache it.
    /// Returns None if a device has introspection disabled.
    ///
    /// See also [Introspect::get] that uses local cache.
    pub async fn download(self) -> Result<Option<ApiBundleOwned>> {
        let resolver = self.resolver;
        match self.download_as_sent().await? {
            Some((bundle, _)) => inlined_blocking(bundle, resolver).await.map(Some),
            None => Ok(None),
        }
    }

    /// Download introspect data from a remote device, skipping the local cache lookup, and cache it.
    /// Returns None if a device has introspection disabled.
    ///
    /// See also [Introspect::get_blocking] that uses local cache.
    pub fn download_blocking(self) -> Result<Option<ApiBundleOwned>> {
        let resolver = self.resolver;
        self.download_as_sent_blocking()?
            .map(|(bundle, _)| inlined(bundle, resolver))
            .transpose()
    }

    async fn download_as_sent(self) -> Result<Option<(ApiBundleOwned, usize)>> {
        self.download_counted(|_| {}).await
    }

    /// [Self::download_as_sent] that tells `received` the byte count so far after each chunk.
    async fn download_counted(
        self,
        received: impl FnMut(usize),
    ) -> Result<Option<(ApiBundleOwned, usize)>> {
        let turns = self.transport_cmd_tx.download_turn();
        let turn = turns.acquire().await?;
        let rx = self.transport_cmd_tx.send_introspect(None).await?;
        let path = self.transport_cmd_tx.root.to_vec();
        let mut stream = Stream {
            transport_cmd_tx: self.transport_cmd_tx,
            path_kind: PathKindOwned::Absolute { path },
            rx,
            unpacker: crate::client::batch::Unpacker::new(None),
            pending: Default::default(),
            _phantom: Default::default(),
        };
        let ww_self_bytes = stream
            .recv_all_bytes_counted(self.timeout, received)
            .await?;
        drop(turn);
        let (hash, resolver) = (self.hash, self.resolver);
        off_runtime(move || decode_and_cache(&ww_self_bytes, &hash, resolver)).await
    }

    fn download_as_sent_blocking(self) -> Result<Option<(ApiBundleOwned, usize)>> {
        let turns = self.transport_cmd_tx.download_turn();
        let turn = futures_lite::future::block_on(turns.acquire())?;
        let rx = self.transport_cmd_tx.send_introspect_blocking(None)?;
        let path = self.transport_cmd_tx.root.to_vec();
        let mut stream = Stream {
            transport_cmd_tx: self.transport_cmd_tx,
            path_kind: PathKindOwned::Absolute { path },
            rx,
            unpacker: crate::client::batch::Unpacker::new(None),
            pending: Default::default(),
            _phantom: Default::default(),
        };
        let ww_self_bytes = stream.recv_all_bytes_timeout_blocking(self.timeout)?;
        drop(turn);
        decode_and_cache(&ww_self_bytes, &self.hash, self.resolver)
    }

    fn cache_miss_msg(&self) {
        debug!("not found in cache, downloading from device...");
    }
}

/// The client's error inside a failed download (a timeout, a lost link: what a promise may try again after), else
/// the whole chain as text.
fn client_error(e: anyhow::Error) -> crate::Error {
    let e = match e.downcast::<crate::Error>() {
        Ok(e) => return e,
        Err(e) => e,
    };
    match e.downcast::<crate::StreamError>() {
        Ok(crate::StreamError::Other(e)) => e,
        Ok(e) => crate::Error::Other(e.to_string()),
        Err(e) => crate::Error::Other(format!("{e:#}")),
    }
}

/// Introspection data as a device sends it (the bytes of its introspection stream, concatenated), decoded, with the
/// traits and types it left out put back (snapshots, definition cache) and generic types instantiated: the API of a
/// device whose traffic a program forwards rather than calls, as the ww hub does to find claimable resources (SRV-34).
/// `None` for an empty stream (a device with introspection disabled); an error for malformed data. Compressed data
/// (INT-16) is decompressed first. `resolver` finds what the device left out ([Resolver::global] for a host's).
pub fn decode_introspection(
    ww_self_bytes: &[u8],
    resolver: &Resolver,
) -> Result<Option<ApiBundleOwned>> {
    if ww_self_bytes.is_empty() {
        return Ok(None);
    }
    let ww_self_bytes = ww_self::compressed::bundle_bytes(ww_self_bytes)?;
    inlined(
        ApiBundleOwned::from_ww_bytes_owned(&ww_self_bytes)?,
        resolver,
    )
    .map(Some)
}

/// Put a device's introspection data into `resolver`'s cache (`snapshots/bundles/` under [Resolver::cache_root]), as
/// a download from the device would: the bytes of its `api_impl::WW_SELF_BYTES` (compressed or not) and the hashes of
/// its `api_impl::api_hash()`. For a host that knows the device's build, also when the device doesn't send them
/// (introspection off); a connection through `resolver` then finds the API without asking the device. An error when
/// the bytes are malformed, match neither hash, or the resolver has no cache.
pub fn cache_introspection(
    resolver: &Resolver,
    ww_self_bytes: &[u8],
    hash: &ApiHashPairOwned,
) -> Result<()> {
    let ww_self_bytes = &*ww_self::compressed::bundle_bytes(ww_self_bytes)?;
    let api_bundle = ApiBundleOwned::from_ww_bytes_owned(ww_self_bytes)?;
    if !local_registry::store_checked(resolver, &api_bundle, ww_self_bytes, hash)? {
        bail!("the resolver has no cache to keep introspection data in");
    }
    Ok(())
}

/// The bundle a device sent and its size, uncompressed (INT-16): the API hashes and the cache are over these bytes.
fn decode_and_cache(
    ww_self_bytes: &[u8],
    hash: &ApiHashPairOwned,
    resolver: &Resolver,
) -> Result<Option<(ApiBundleOwned, usize)>> {
    if ww_self_bytes.is_empty() {
        return Ok(None);
    }
    let ww_self_bytes = &*ww_self::compressed::bundle_bytes(ww_self_bytes)?;
    let api_bundle = ApiBundleOwned::from_ww_bytes_owned(ww_self_bytes)?;
    // cached as received, so that it matches the device reported hash
    local_registry::store(resolver, &api_bundle, ww_self_bytes, hash);
    Ok(Some((api_bundle, ww_self_bytes.len())))
}

/// After a connect took the device's data without the docs: looks for the documented bundle in the slow sources,
/// off the connect's path, for the next connect.
pub(crate) fn seek_docs(
    resolver: &'static Resolver,
    version: &FullVersionOwned,
    hash: &ApiHashPairOwned,
) {
    let Some(with_docs) = local_registry::as_hash(&hash.with_docs) else {
        return;
    };
    if hash.with_docs == hash.no_docs
        || resolver
            .device_bundle_nearby(Some(version), &with_docs)
            .is_some()
    {
        return;
    }
    resolver.search_device_bundle_in_background(version.clone(), with_docs);
}

/// The device's bundle (as the device would send it, uncompressed) and its size, found by its hash in the sources
/// `search` names.
fn load_cached(
    resolver: &Resolver,
    version: &FullVersionOwned,
    hash: &ApiHashPairOwned,
    search: Search,
) -> Option<(ApiBundleOwned, usize)> {
    local_registry::load(resolver, Some(version), hash, search)
}

fn inlined(mut bundle: ApiBundleOwned, resolver: &Resolver) -> Result<ApiBundleOwned> {
    inline_known(&mut bundle, resolver)?;
    Ok(bundle)
}

/// [inlined] off the runtime's workers: the resolver reads files, and may fetch a snapshot, on the way.
async fn inlined_blocking(
    bundle: ApiBundleOwned,
    resolver: &'static Resolver,
) -> Result<ApiBundleOwned> {
    off_runtime(move || inlined(bundle, resolver)).await
}

/// Put back traits and types that a device left out of its introspection data, because they are known from
/// snapshots `resolver` finds (a connection's, [Resolver::global] by default, see [crate::snapshots]), or by
/// signature from its definition cache ([ww_self::definition_cache]). The ones that are not found are logged and left
/// skipped. Then checks the bundle and instantiates its generic types ([ww_self::generics::prepare]): introspection
/// data comes from a device and is not trusted, a malformed one is an error.
pub fn inline_known(bundle: &mut ApiBundleOwned, resolver: &Resolver) -> Result<()> {
    inline_known_of(bundle, resolver, ApiOf::Device { client: None }, false).map(drop)
}

/// What [inline_known_of] put back.
pub(crate) struct PutBack {
    /// The definitions another revision of a crate than the host's snapshot had
    pub(crate) from_cache: Vec<FromCache>,
    /// What [crate::learned] keeps: asked for, and every skipped definition was put back
    pub(crate) fresh: Option<learned::Fresh>,
}

/// [inline_known] of the API of `whose` side. `keep`: the put-back is kept as a learned record when complete.
pub(crate) fn inline_known_of(
    bundle: &mut ApiBundleOwned,
    resolver: &Resolver,
    whose: ApiOf<'_>,
    keep: bool,
) -> Result<PutBack> {
    let inlined = resolver.inline_skipped(bundle);
    let warnings = whose.warnings(&inlined);
    for warning in &warnings {
        warn!("{warning}");
    }
    // a build with other doc comments of a dependency: the same definition (EVO-69)
    let infos: Vec<String> = inlined
        .docs_differ
        .iter()
        .map(|docs_differ| format!("{whose} has {docs_differ}"))
        .collect();
    for info in &infos {
        tracing::info!("{info}");
    }
    let put_back = (keep && inlined.not_inlined.is_empty())
        .then(|| bundle.to_ww_bytes_owned())
        .and_then(|bytes| {
            bytes
                .inspect_err(|e| debug!("not keeping the learned API: {e:?}"))
                .ok()
        });
    ww_self::generics::prepare(bundle).context("malformed introspection data")?;
    Ok(PutBack {
        from_cache: inlined.from_cache,
        fresh: put_back.map(|put_back| learned::Fresh {
            put_back,
            warnings,
            infos,
        }),
    })
}

/// Whose introspection data definitions are put back into.
#[derive(Copy, Clone)]
pub(crate) enum ApiOf<'a> {
    /// The one a generated client was built with
    Client,
    /// The device's, and the API of the generated client it is compared with; a dynamic client has none, its API is
    /// the host's snapshots
    Device {
        client: Option<&'a IntrospectBundle>,
    },
}

impl ApiOf<'_> {
    /// What the user should know of `inlined`. A definition the host's snapshot has otherwise is worth a warning only
    /// when the client was built with another one than the device: the snapshots on this machine can be of a third
    /// build (EVO-9).
    pub(crate) fn warnings(&self, inlined: &Inlined) -> Vec<String> {
        let other_revisions = inlined.from_cache.iter().filter(|found| match self {
            ApiOf::Client => false,
            ApiOf::Device { client: None } => true,
            ApiOf::Device {
                client: Some(client),
            } => !client.from_cache.iter().any(|c| same_definition(c, found)),
        });
        let other_revisions = other_revisions.map(|found| {
            format!(
                "{self} has {found}: likely a build from another revision of an unpublished crate, its definition \
                 is from the definition cache and is compared by the evolution rules"
            )
        });
        other_revisions
            .chain(self.not_found(&inlined.not_inlined))
            .collect()
    }

    /// One warning for all the definitions left out that this host doesn't have, by crate (CLT-116); `None` without
    /// any. A newer device names dozens.
    fn not_found(&self, not_inlined: &[NotInlined]) -> Option<String> {
        if not_inlined.is_empty() {
            return None;
        }
        let mut crates: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for missing in not_inlined {
            debug!("{self} refers to {missing}");
            let from = match &missing.crate_version {
                Some(v) => {
                    let (major, minor, patch) =
                        (v.version.major.0, v.version.minor.0, v.version.patch.0);
                    format!("{} {major}.{minor}.{patch}", v.crate_id)
                }
                None => "an unnamed crate".into(),
            };
            let definition = format!("{} {}", missing.kind, missing.name);
            crates.entry(from).or_default().push(definition);
        }
        let crates: Vec<String> = crates
            .into_iter()
            .map(|(from, definitions)| format!("{from} ({})", definitions.join(", ")))
            .collect();
        let count = not_inlined.len();
        let s = if count == 1 { "" } else { "s" };
        Some(format!(
            "{self} refers to {count} definition{s} not found on this host, compared by signature and wire line \
             only: {}",
            crates.join("; ")
        ))
    }
}

impl std::fmt::Display for ApiOf<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ApiOf::Client => "This client's API",
            ApiOf::Device { .. } => "Device API",
        })
    }
}

/// By shape: a device built without docs names a definition by its shape signature alone (EVO-69).
fn same_definition(a: &FromCache, b: &FromCache) -> bool {
    let shape = |found: &FromCache| found.signature.get(..SIGNATURE_LEN).map(<[u8]>::to_vec);
    a.kind == b.kind
        && a.name == b.name
        && a.crate_version == b.crate_version
        && shape(a).is_some()
        && shape(a) == shape(b)
}
