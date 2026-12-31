//! The chain that finds a snapshot by crate name and version, and a definition by signature when the snapshot found
//! has it under another one; see the [crate docs](crate) for the order and the trust model.

use crate::bundles;
use crate::cache;
use crate::cargo::{self, CargoSources};
use crate::dir::Dir;
use crate::file;
use crate::locked::{Locked, RwLocked};
use crate::set::Set;
use crate::superseded_names::SupersededNames;
use anyhow::Result;
use elsa::sync::FrozenMap;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use tracing::{debug, info, warn};
use ww_self::ApiBundleOwned;
use ww_self::definition_cache::{self, Kind};
use ww_self::inline::{self, Inlined};
use ww_self::signature;
use ww_version::FullVersionOwned;

/// Where a snapshot came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// An embedded set, by the position of its source in the resolver.
    Set(usize),
    /// A directory the caller named: a walked crate's `api_snapshots/`.
    Dir(PathBuf),
    /// The cache, `~/.wire_weaver/snapshots/`.
    Cache,
    /// The crate's directory in Cargo's sources (its `api_snapshots/` is copied into the cache).
    Cargo(PathBuf),
    /// Fetched from the network (and stored in the cache).
    Fetched,
}

/// A device bundle [Resolver::device_bundle] found: where, its file name, its bytes (checked against the name).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceBundle {
    pub origin: Origin,
    pub file_name: String,
    pub bytes: Vec<u8>,
}

/// Sets registered with [embed], read by [Resolver::global].
// spirit-level: allow(static-interior-mutability) the application registers its build's sets at start for the process-wide resolvers
static EMBEDDED: RwLock<Vec<&'static Set>> = RwLock::new(Vec::new());

static GLOBAL: OnceLock<Resolver> = OnceLock::new();
static LOCAL: OnceLock<Resolver> = OnceLock::new();

/// Registers a set for [Resolver::global] and every resolver built with [Resolver::with_embedded]: the application
/// calls it at start with the `static` its build script wrote ([crate::embed]).
pub fn embed(set: &'static Set) {
    EMBEDDED.write_locked().push(set);
    for resolver in [GLOBAL.get(), LOCAL.get()].into_iter().flatten() {
        resolver.forget_misses();
    }
}

fn embedded() -> Vec<&'static Set> {
    EMBEDDED.read_locked().clone()
}

/// One source of the chain, in the order the resolver was built.
enum Source {
    Set(&'static Set),
    /// The sets registered with [embed], as they are at each lookup.
    Embedded,
    Dir(Dir),
    Cache(Dir),
    Cargo(CargoScan),
    #[cfg(feature = "fetch")]
    Fetch(crate::fetch::Fetcher),
    /// Another resolver asked after the sources before it, with what it remembers.
    Fallback(&'static Resolver),
}

/// A source expanded for one lookup.
enum Place<'s> {
    Set(&'static Set),
    /// A directory, and whether it is the cache.
    Dir(&'s Dir, bool),
    Cargo(&'s CargoScan),
    #[cfg(feature = "fetch")]
    Fetch(&'s crate::fetch::Fetcher),
    Fallback(&'static Resolver),
}

/// Where the resolver looks for crates in Cargo's sources on this machine.
#[derive(Clone, Debug, Default)]
pub struct CargoScan {
    /// A directory of the workspace whose `Cargo.lock` says which sources are in use (the current directory for a
    /// host tool); `None` to go by `cargo_home` alone.
    pub workspace: Option<PathBuf>,
    /// `CARGO_HOME`: where the lock's registry crates and git checkouts are.
    pub cargo_home: Option<PathBuf>,
    /// Whether a crate the lock doesn't list is looked for in every registry crate and git checkout under
    /// `cargo_home` (what this machine fetched for any project). Hosts do; a test leaves it off, so it reads only
    /// what its own build uses.
    pub unlocked: bool,
}

fn semver_of(version: &FullVersionOwned) -> semver::Version {
    let v = &version.version;
    semver::Version::new(v.major.0.into(), v.minor.0.into(), v.patch.0.into())
}

/// Where the workspace's `Cargo.lock` places `version`, else an earlier version of its crate.
fn locked_dirs(scan: &CargoScan, version: &FullVersionOwned) -> Vec<PathBuf> {
    let mut sources = scan.workspace.as_ref().map(|workspace| {
        let mut sources = CargoSources::default();
        sources.entry_dir = Some(workspace.clone());
        sources.cargo_home = scan.cargo_home.clone();
        sources
    });
    let mut dirs = vec![];
    if let Some(sources) = &mut sources {
        match sources.locate_version(&version.crate_id, &semver_of(version)) {
            Ok(found) => dirs.extend(found),
            Err(e) => debug!("no Cargo.lock to go by: {e:#}"),
        }
    }
    if dirs.is_empty() {
        // an earlier version: the crate's `api_snapshots/` at the version the lock pins keep it
        if let Some(Ok(found)) = sources.as_mut().map(|s| s.locate_crate(&version.crate_id)) {
            dirs.extend(found);
        }
    }
    dirs
}

/// The registry crates of `version` that the unlocked scan would list first, without the scan; none where the lock
/// places the crate or no scan is allowed.
fn registry_dirs(scan: &CargoScan, version: &FullVersionOwned, reach: Reach) -> Vec<PathBuf> {
    let Some(home) = &scan.cargo_home else {
        return vec![];
    };
    if !scan.unlocked || reach != Reach::Unlocked || !locked_dirs(scan, version).is_empty() {
        return vec![];
    }
    let mut dirs = cargo::in_registry(home, &version.crate_id, &semver_of(version));
    dirs.retain(|dir| Dir::of_crate(dir).exists());
    dirs
}

/// Lookup key of a definition by signature: kind, crate version, name, reference.
type DefinitionKey = (Kind, FullVersionOwned, String, Vec<u8>);

/// Definitions one run of lookups ([Resolver::inline_skipped]) looked for in vain: a type a device's API names in
/// several places is looked for once per run, and the next run finds a snapshot saved meanwhile.
type Misses = RefCell<HashSet<DefinitionKey>>;

/// The SHA-256 of every snapshot file one lookup read.
type Seen = HashSet<[u8; 32]>;

/// How far a lookup goes into Cargo's sources.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Reach {
    /// What the lock places, then the unlocked scan of `CARGO_HOME` where its [CargoScan] allows one.
    Unlocked,
    /// What the lock places only: the asking resolver has the crate from a path ([Resolver::with_path_crates]).
    Locked,
}

/// Finds snapshots by crate name and version through its sources, in the order they were added, each found once per
/// version. Shared between threads: a host keeps one for the process, [Resolver::global].
pub struct Resolver {
    sources: Vec<Source>,
    /// The root [Self::with_cache] was given.
    cache_root: Option<PathBuf>,
    definitions: Option<PathBuf>,
    memo: FrozenMap<FullVersionOwned, Box<ApiBundleOwned>>,
    /// Superseded definitions found by [Self::superseded]; a miss is looked for again.
    superseded: FrozenMap<DefinitionKey, Box<ApiBundleOwned>>,
    superseded_names: SupersededNames,
    /// Definitions found by [Self::by_signature], so a device that connects again reads no snapshot for them; a miss
    /// is looked for again in the next run ([Misses]).
    by_signature: Mutex<HashMap<DefinitionKey, ApiBundleOwned>>,
    /// Searches of [Self::find_by_signature], for tests.
    #[cfg(test)]
    searches: AtomicUsize,
    /// Hashes [Self::search_device_bundle_in_background] has looked for.
    searched: Mutex<HashSet<bundles::Hash>>,
    /// Device bundles found by [Self::device_bundle], by hash; a miss is looked for again.
    bundles: FrozenMap<bundles::Hash, Box<DeviceBundle>>,
    origins: Mutex<HashMap<FullVersionOwned, Origin>>,
    missing: Mutex<HashSet<FullVersionOwned>>,
    /// A version whose file some source had but could not read (an old or damaged model format, EVO-82), by the
    /// message to show: [Self::snapshot] answers `None` for it too, so a caller that would otherwise take that for
    /// "truly no snapshot" must check [Self::read_error] first.
    read_errors: Mutex<HashMap<FullVersionOwned, String>>,
    /// [Self::cargo_dirs] by source position and version: a scan of `CARGO_HOME` looks into thousands of
    /// directories, and every superseded definition of a version asks for the same ones.
    cargo_dirs: Mutex<HashMap<(usize, FullVersionOwned, Reach), Vec<PathBuf>>>,
    /// What each [Source::Cargo] scan found under its `CARGO_HOME`, by source position, scanned on first need.
    fetched: Mutex<HashMap<usize, Arc<cargo::Fetched>>>,
    /// The snapshot and bundle files read from directories, [Self::files_read].
    files_read: Mutex<BTreeSet<PathBuf>>,
    /// Calls of [Self::inline_skipped], [Self::inline_runs].
    inline_runs: AtomicUsize,
    /// [Self::with_path_crates].
    path_crates: HashSet<String>,
    /// What every lookup and inlining passes first, [Self::with_gate].
    #[cfg(feature = "test-support")]
    gate: Option<Arc<crate::gate::Gate>>,
}

impl Default for Resolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolver {
    /// A resolver with no source: codegen and the checker add the walked crates' directories with
    /// [Self::with_crate_dirs] and nothing else, so a build sees only its sources.
    pub fn new() -> Self {
        Resolver {
            sources: vec![],
            cache_root: None,
            definitions: None,
            memo: FrozenMap::new(),
            superseded: FrozenMap::new(),
            superseded_names: SupersededNames::default(),
            by_signature: Mutex::new(HashMap::new()),
            #[cfg(test)]
            searches: AtomicUsize::new(0),
            searched: Mutex::new(HashSet::new()),
            bundles: FrozenMap::new(),
            origins: Mutex::new(HashMap::new()),
            missing: Mutex::new(HashSet::new()),
            read_errors: Mutex::new(HashMap::new()),
            cargo_dirs: Mutex::new(HashMap::new()),
            fetched: Mutex::new(HashMap::new()),
            files_read: Mutex::new(BTreeSet::new()),
            inline_runs: AtomicUsize::new(0),
            path_crates: HashSet::new(),
            #[cfg(feature = "test-support")]
            gate: None,
        }
    }

    /// A host's resolver: [Self::with_host_sources], then the fetch (feature `fetch`) as `~/.wire_weaver/sources.toml`
    /// allows it ([cache::Sources]).
    pub fn host() -> Self {
        let resolver = Self::new().with_host_sources();
        #[cfg(feature = "fetch")]
        let resolver = {
            let sources = match cache::default_root().map(|root| cache::Sources::read(&root)) {
                Some(Ok(sources)) => sources,
                Some(Err(e)) => {
                    warn!("{e:#}: fetching as if sources.toml were absent");
                    cache::Sources::read_env(cache::Sources::default())
                }
                None => cache::Sources::read_env(cache::Sources::default()),
            };
            resolver.with_fetch(sources)
        };
        resolver
    }

    /// Adds what a host on this machine has, after the sources added before: the embedded sets, the cache and the
    /// definition cache under `~/.wire_weaver`, Cargo's sources through the current directory's workspace and
    /// `CARGO_HOME`. The checker adds them after the walked crates' directories, for a frozen snapshot that names a
    /// crate the walk didn't reach.
    pub fn with_host_sources(mut self) -> Self {
        self = self.with_embedded();
        if let Some(root) = cache::default_root() {
            self = self.with_cache(&root);
        }
        if let Some(dir) = definition_cache::default_dir() {
            self = self.with_definitions(dir);
        }
        self.with_cargo_scan(CargoScan {
            workspace: std::env::current_dir().ok(),
            cargo_home: cargo::default_cargo_home().ok(),
            unlocked: true,
        })
    }

    /// The embedded sets and the sources the `Cargo.lock` of the workspace at `workspace` pins: the snapshots a
    /// build there sees. No cache, no definition cache, no other crate under `CARGO_HOME`, no fetch: it reads only
    /// what that build uses, and never the network. Tests connect through one, so they find their fixtures'
    /// snapshots and keep nothing.
    pub fn offline(workspace: &Path) -> Self {
        Self::new().with_embedded().with_cargo_scan(CargoScan {
            workspace: Some(workspace.to_path_buf()),
            cargo_home: cargo::default_cargo_home().ok(),
            unlocked: false,
        })
    }

    /// The process's [Self::host] resolver: what hosts (clients, `ww`, Python) resolve through.
    pub fn global() -> &'static Resolver {
        GLOBAL.get_or_init(Self::host)
    }

    /// The process's resolver over what this machine has ([Self::with_host_sources]), never the network: the
    /// evolution checker's fallback after the walked crates' directories, so a check is the same offline.
    pub fn local() -> &'static Resolver {
        LOCAL.get_or_init(|| Self::new().with_host_sources())
    }

    /// Adds an embedded set.
    pub fn with_set(mut self, set: &'static Set) -> Self {
        self.sources.push(Source::Set(set));
        self
    }

    /// Adds the sets registered with [embed], as they are at each lookup.
    pub fn with_embedded(mut self) -> Self {
        self.sources.push(Source::Embedded);
        self
    }

    /// Adds a directory in the `api_snapshots/` layout.
    pub fn with_dir(mut self, dir: Dir) -> Self {
        self.sources.push(Source::Dir(dir));
        self
    }

    /// Adds the `api_snapshots/` of every crate directory that has one, in order, each once.
    pub fn with_crate_dirs<P: AsRef<Path>>(
        mut self,
        crate_dirs: impl IntoIterator<Item = P>,
    ) -> Self {
        for crate_dir in crate_dirs {
            let dir = Dir::of_crate(crate_dir.as_ref());
            let known = self
                .sources
                .iter()
                .any(|s| matches!(s, Source::Dir(d) if *d == dir));
            if dir.exists() && !known {
                self.sources.push(Source::Dir(dir));
            }
        }
        self
    }

    /// Adds the cache rooted at `root` (`~/.wire_weaver`), which a hit in a source after it is copied into.
    pub fn with_cache(mut self, root: &Path) -> Self {
        self.sources.push(Source::Cache(cache::snapshots_dir(root)));
        self.cache_root = Some(root.to_path_buf());
        self
    }

    /// The root of the cache on this machine this resolver reads and fills (`~/.wire_weaver` for [Self::host]),
    /// `None` without one: a host keeps nothing else there either, such as the introspection data of devices.
    pub fn cache_root(&self) -> Option<&Path> {
        self.cache_root.as_deref()
    }

    /// The definition cache, [ww_self::definition_cache], looked up by signature after every source's `superseded/`.
    pub fn with_definitions(mut self, dir: PathBuf) -> Self {
        self.definitions = Some(dir);
        self
    }

    /// Adds Cargo's sources on this machine.
    pub fn with_cargo_scan(mut self, scan: CargoScan) -> Self {
        self.sources.push(Source::Cargo(scan));
        self
    }

    /// Adds the network, after every source before it: crates.io, then the repository `sources` names for the crate
    /// ([crate::fetch]). Nothing is added when `sources` say offline. What a fetch finds goes into the cache added
    /// with [Self::with_cache], when there is one.
    #[cfg(feature = "fetch")]
    pub fn with_fetch(mut self, sources: cache::Sources) -> Self {
        if sources.offline {
            debug!("offline: no fetch");
            return self;
        }
        let cache = self.cache().cloned();
        self.sources
            .push(Source::Fetch(crate::fetch::Fetcher::new(sources, cache)));
        self
    }

    /// Adds another resolver, asked after the sources before it: the checker puts the walked crates' directories
    /// before [Self::local], so what the process already found or looked for in vain is not looked for again.
    pub fn with_fallback(mut self, resolver: &'static Resolver) -> Self {
        self.sources.push(Source::Fallback(resolver));
        self
    }

    /// Names crates the caller has from a path, outside `CARGO_HOME`: their snapshots are in their own
    /// `api_snapshots/`, which the caller adds ([Self::with_crate_dirs]). No lookup of them, also through a fallback,
    /// scans `CARGO_HOME` for crates of that name in other projects: a path crate's name says nothing about which
    /// crate of that name a checkout holds.
    pub fn with_path_crates<S: Into<String>>(mut self, names: impl IntoIterator<Item = S>) -> Self {
        self.path_crates.extend(names.into_iter().map(Into::into));
        self
    }

    /// How far a lookup of `version` goes, asked with `reach`: no further than [Reach::Locked] for a path crate.
    fn reach(&self, version: &FullVersionOwned, reach: Reach) -> Reach {
        if self.path_crates.contains(&version.crate_id) {
            Reach::Locked
        } else {
            reach
        }
    }

    /// Puts `gate` in front of every lookup and inlining: a test holds them there (feature `test-support`).
    #[cfg(feature = "test-support")]
    pub fn with_gate(mut self, gate: Arc<crate::gate::Gate>) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Waits at the gate of [Self::with_gate], if there is one.
    fn pass_gate(&self) {
        #[cfg(feature = "test-support")]
        if let Some(gate) = &self.gate {
            gate.pass();
        }
    }

    /// The sources with their position, the embedded sets expanded.
    fn places(&self) -> Vec<(usize, Place<'_>)> {
        self.pass_gate();
        let mut places = vec![];
        for (index, source) in self.sources.iter().enumerate() {
            match source {
                Source::Set(set) => places.push((index, Place::Set(set))),
                Source::Embedded => {
                    places.extend(embedded().into_iter().map(|s| (index, Place::Set(s))));
                }
                Source::Dir(dir) => places.push((index, Place::Dir(dir, false))),
                Source::Cache(dir) => places.push((index, Place::Dir(dir, true))),
                Source::Cargo(scan) => places.push((index, Place::Cargo(scan))),
                #[cfg(feature = "fetch")]
                Source::Fetch(fetcher) => places.push((index, Place::Fetch(fetcher))),
                Source::Fallback(resolver) => places.push((index, Place::Fallback(resolver))),
            }
        }
        places
    }

    /// The directories added with [Self::with_dir] and [Self::with_crate_dirs], in order.
    pub fn dirs(&self) -> impl Iterator<Item = &Dir> {
        self.sources.iter().filter_map(|s| match s {
            Source::Dir(dir) => Some(dir),
            _ => None,
        })
    }

    /// The cache, when there is one.
    fn cache(&self) -> Option<&Dir> {
        self.sources.iter().find_map(|s| match s {
            Source::Cache(dir) => Some(dir),
            _ => None,
        })
    }

    /// The snapshot of `version`, the first source that has one. Found once: later calls answer from memory.
    pub fn snapshot(&self, version: &FullVersionOwned) -> Option<&ApiBundleOwned> {
        self.snapshot_within(version, Reach::Unlocked)
    }

    /// [Self::snapshot] going no further than `reach`; a miss is remembered only when nothing narrowed the lookup
    /// but this resolver's own [Self::with_path_crates].
    fn snapshot_within(&self, version: &FullVersionOwned, asked: Reach) -> Option<&ApiBundleOwned> {
        if let Some(bundle) = self.memo.get(version) {
            return Some(bundle);
        }
        if !file::is_plain_crate_name(&version.crate_id) {
            warn!(
                "`{}` is not a crate name: no snapshot looked for",
                version.crate_id
            );
            return None;
        }
        if self.missing.locked().contains(version) {
            return None;
        }
        let reach = self.reach(version, asked);
        match self
            .every_snapshot(version, true, &mut Seen::new(), reach)
            .into_iter()
            .next()
        {
            Some((origin, bundle)) => {
                debug!(
                    "snapshot of {} {} from {origin:?}",
                    version.crate_id,
                    file::triplet(&version.version)
                );
                self.origins.locked().insert(version.clone(), origin);
                Some(self.memo.insert(version.clone(), Box::new(bundle)))
            }
            None => {
                if asked == Reach::Unlocked {
                    self.missing.locked().insert(version.clone());
                }
                None
            }
        }
    }

    /// The device bundle (introspection data, as the device's build encoded and hashed it) of API hash `hash`, from
    /// the first source whose `bundles/` has it (INT-22, [mod@crate::bundles]): embedded sets, the directories the
    /// caller named, the cache, then by `version` (what the device reports) the crate in Cargo's sources and a fetch
    /// of its archive. A hit after the cache is copied into it. The bytes always hash to `hash`; decoding them is the
    /// caller's. Found once per hash; a miss is looked for again.
    pub fn device_bundle(
        &self,
        version: Option<&FullVersionOwned>,
        hash: &bundles::Hash,
    ) -> Option<&DeviceBundle> {
        self.device_bundle_within(version, hash, false)
    }

    /// [Self::device_bundle] without the slow sources: neither the scan of the whole of `CARGO_HOME` for a crate the
    /// `Cargo.lock` doesn't place nor the fetch. For a host that can ask the device instead of waiting for them: the
    /// scan takes tens of seconds on a PC with many crates and a cold disk cache.
    pub fn device_bundle_nearby(
        &self,
        version: Option<&FullVersionOwned>,
        hash: &bundles::Hash,
    ) -> Option<&DeviceBundle> {
        self.device_bundle_within(version, hash, true)
    }

    /// [Self::device_bundle] on a thread of its own, once per hash: what it finds outside the cache is copied into
    /// it, for the next connection. Nothing waits for the thread, a program that exits ends it.
    pub fn search_device_bundle_in_background(
        &'static self,
        version: FullVersionOwned,
        hash: bundles::Hash,
    ) {
        if !self.searched.locked().insert(hash) {
            return;
        }
        let search = move || {
            self.device_bundle(Some(&version), &hash);
        };
        let thread = std::thread::Builder::new().name("ww-bundle-search".into());
        if let Err(e) = thread.spawn(search) {
            debug!("no thread to search for a device bundle: {e}");
        }
    }

    fn device_bundle_within(
        &self,
        version: Option<&FullVersionOwned>,
        hash: &bundles::Hash,
        nearby: bool,
    ) -> Option<&DeviceBundle> {
        if let Some(found) = self.bundles.get(hash) {
            return Some(found);
        }
        let found = self.find_device_bundle(version, hash, nearby)?;
        debug!("device bundle {} from {:?}", found.file_name, found.origin);
        Some(self.bundles.insert(*hash, Box::new(found)))
    }

    fn find_device_bundle(
        &self,
        version: Option<&FullVersionOwned>,
        hash: &bundles::Hash,
        nearby: bool,
    ) -> Option<DeviceBundle> {
        let asked = if nearby {
            Reach::Locked
        } else {
            Reach::Unlocked
        };
        let version = version.filter(|v| file::is_plain_crate_name(&v.crate_id));
        let found = |origin, (file_name, bytes)| DeviceBundle {
            origin,
            file_name,
            bytes,
        };
        let mut past_cache = false;
        for (index, place) in self.places() {
            let hit = match place {
                Place::Set(set) => set.bundle(hash).map(|(name, bytes)| {
                    found(Origin::Set(index), (name.to_owned(), bytes.to_vec()))
                }),
                Place::Dir(dir, is_cache) => {
                    past_cache |= is_cache;
                    let origin = if is_cache {
                        Origin::Cache
                    } else {
                        Origin::Dir(dir.path().to_path_buf())
                    };
                    self.read_bundle(dir, version, hash)
                        .map(|hit| found(origin, hit))
                }
                Place::Cargo(scan) => version.and_then(|version| {
                    let reach = self.reach(version, asked);
                    self.first_in_cargo(index, scan, version, reach, |crate_dir| {
                        self.read_bundle(&Dir::of_crate(crate_dir), Some(version), hash)
                    })
                    .map(|(crate_dir, hit)| found(Origin::Cargo(crate_dir), hit))
                }),
                #[cfg(feature = "fetch")]
                Place::Fetch(fetcher) => version
                    .filter(|_| !nearby)
                    .and_then(|version| fetcher.bundle(version, hash))
                    .map(|hit| found(Origin::Fetched, hit)),
                Place::Fallback(resolver) => resolver
                    .device_bundle_within(version, hash, nearby)
                    .cloned(),
            };
            if let Some(hit) = hit {
                if past_cache && !matches!(hit.origin, Origin::Cache | Origin::Fetched) {
                    self.store_bundle(&hit);
                }
                return Some(hit);
            }
        }
        None
    }

    /// A directory's bundle of `hash`; a damaged or mismatched file is named in the log and counts as none.
    fn read_bundle(
        &self,
        dir: &Dir,
        version: Option<&FullVersionOwned>,
        hash: &bundles::Hash,
    ) -> Option<bundles::Found> {
        match dir.bundle(version, hash) {
            Ok(found) => {
                if let Some((name, _)) = &found {
                    self.read_file(dir.bundles_dir().join(name));
                }
                found
            }
            Err(e) => {
                warn!("{e:#}");
                None
            }
        }
    }

    /// Copies a device bundle found outside the cache into it.
    fn store_bundle(&self, hit: &DeviceBundle) {
        let Some(cache) = self.cache() else { return };
        if let Err(e) = cache::store_file(&cache.bundles_dir(), &hit.file_name, &hit.bytes) {
            warn!("copying {} into the cache: {e:#}", hit.file_name);
        }
    }

    /// Stores a device bundle into the cache, as a download from the device or codegen does; `version` is the
    /// bundle's root crate, which names the file. `Ok(None)` without a cache.
    pub fn store_device_bundle(
        &self,
        version: &FullVersionOwned,
        bytes: &[u8],
    ) -> Result<Option<String>> {
        let Some(cache) = self.cache() else {
            return Ok(None);
        };
        let (name, _) = bundles::store(&cache.bundles_dir(), version, bytes)?;
        Ok(Some(name))
    }

    /// Where the snapshot of `version` came from, once [Self::snapshot] found it.
    pub fn origin(&self, version: &FullVersionOwned) -> Option<Origin> {
        self.origins.locked().get(version).cloned()
    }

    /// The message of `version`'s read error, when [Self::snapshot] answered `None` for it not because no source
    /// had a file, but because a source had one and it could not be read (an old or damaged model format, EVO-82):
    /// the checker and `ww_snapshots`' own readers already refuse such a file with the step that re-saves it (see
    /// [mod@crate::file]); a caller about to treat [Self::snapshot]'s `None` as "nothing known, safe to leave
    /// in-line" must check here first and refuse instead of silently inlining the dependency's whole API.
    pub fn read_error(&self, version: &FullVersionOwned) -> Option<String> {
        self.read_errors.locked().get(version).cloned()
    }

    /// Every snapshot and bundle file this resolver read from a directory (the walked crates' `api_snapshots/`, the
    /// cache, Cargo's sources), sorted: what codegen tracks with `include_bytes!`, so a build that read one compiles
    /// again when it changes or goes away (EVO-98).
    pub fn files_read(&self) -> Vec<PathBuf> {
        self.files_read.locked().iter().cloned().collect()
    }

    /// How many times [Self::inline_skipped] put definitions back: a host that keeps checked results can tell the
    /// work it skipped.
    pub fn inline_runs(&self) -> usize {
        self.inline_runs.load(Ordering::Relaxed)
    }

    fn read_file(&self, path: PathBuf) {
        self.files_read.locked().insert(path);
    }

    /// Forgets which versions had no snapshot, so the next lookup tries the sources again (a set was embedded, a file
    /// arrived). A definition looked up by signature is looked for again anyway.
    pub fn forget_misses(&self) {
        self.missing.locked().clear();
        self.cargo_dirs.locked().clear();
        self.fetched.locked().clear();
        self.read_errors.locked().clear();
    }

    /// The snapshot of `version` in every source that has one, in chain order; only the first with `first`, which is
    /// copied into the cache when its source is after it. A file whose bytes are in `seen` is skipped unread: Cargo's
    /// checkouts hold the same snapshot many times over.
    fn every_snapshot(
        &self,
        version: &FullVersionOwned,
        first: bool,
        seen: &mut Seen,
        reach: Reach,
    ) -> Vec<(Origin, ApiBundleOwned)> {
        let mut found = vec![];
        let mut past_cache = false;
        for (index, place) in self.places() {
            match place {
                Place::Set(set) => {
                    if let Some(bundle) = set.get(version) {
                        found.push((Origin::Set(index), bundle.clone()));
                    }
                }
                Place::Dir(dir, is_cache) => {
                    past_cache |= is_cache;
                    if let Some(snapshot) = self.read_snapshot(dir, version, seen) {
                        if is_cache
                            && !dir.binary_path(version).is_file()
                            && let Err(e) = cache::to_binary(dir, &snapshot)
                        {
                            debug!("{}: {e:#}", dir.path().display());
                        }
                        let origin = if is_cache {
                            Origin::Cache
                        } else {
                            Origin::Dir(dir.path().to_path_buf())
                        };
                        found.push((origin, snapshot.bundle));
                    }
                }
                Place::Cargo(scan) if first => {
                    let hit = self.first_in_cargo(index, scan, version, reach, |crate_dir| {
                        let dir = Dir::of_crate(crate_dir);
                        let snapshot = self.read_snapshot(&dir, version, seen)?;
                        if past_cache {
                            self.store(&dir);
                        }
                        Some(snapshot)
                    });
                    if let Some((crate_dir, snapshot)) = hit {
                        found.push((Origin::Cargo(crate_dir), snapshot.bundle));
                    }
                }
                Place::Cargo(scan) => {
                    for crate_dir in self.cargo_dirs(index, scan, version, reach) {
                        let dir = Dir::of_crate(&crate_dir);
                        if let Some(snapshot) = self.read_snapshot(&dir, version, seen) {
                            found.push((Origin::Cargo(crate_dir), snapshot.bundle));
                        }
                    }
                }
                #[cfg(feature = "fetch")]
                Place::Fetch(fetcher) => {
                    if let Some(snapshot) = fetcher.snapshot(version) {
                        found.push((Origin::Fetched, snapshot.bundle));
                    }
                }
                Place::Fallback(resolver) => {
                    if first {
                        if let Some(bundle) = resolver.snapshot_within(version, reach) {
                            let origin = resolver.origin(version).unwrap_or(Origin::Set(index));
                            found.push((origin, bundle.clone()));
                        }
                    } else {
                        let reach = resolver.reach(version, reach);
                        found.extend(resolver.every_snapshot(version, false, seen, reach));
                    }
                }
            }
            if first && !found.is_empty() {
                return found;
            }
        }
        found
    }

    /// A directory's snapshot of `version`, `None` for a directory that has none; a damaged or outdated file
    /// (EVO-82) is named in the log, remembered for [Self::read_error] and counts as none here too.
    fn read_snapshot(
        &self,
        dir: &Dir,
        version: &FullVersionOwned,
        seen: &mut Seen,
    ) -> Option<file::Snapshot> {
        // a file that exists counts also when it can't be read: replacing it must rebuild what refused it
        if file::is_plain_crate_name(&version.crate_id) {
            for path in [dir.binary_path(version), dir.file_path(version)] {
                if path.is_file() {
                    self.read_file(path);
                }
            }
        }
        let checked = dir.snapshot_file(version).and_then(|found| {
            let Some((path, bytes)) = found else {
                return Ok(None);
            };
            if !seen.insert(Sha256::digest(&bytes).into()) {
                return Ok(None);
            }
            file::from_bytes(&path, &bytes).map(Some)
        });
        match checked {
            Ok(found) => found,
            Err(e) => {
                warn!("{e:#}");
                self.read_errors
                    .locked()
                    .insert(version.clone(), format!("{e:#}"));
                None
            }
        }
    }

    /// Adds a crate's snapshots found outside the cache to it, so the next process finds them there.
    fn store(&self, from: &Dir) {
        let Some(cache) = self.cache() else { return };
        match cache::add_crate(cache, from) {
            Ok(stored) => {
                for (path, why) in &stored.refused {
                    warn!("{}: {why}", path.display());
                }
                debug!(
                    "{} copied into {}: {stored:?}",
                    from.path().display(),
                    cache.path().display()
                );
            }
            Err(e) => warn!("copying {} into the cache: {e:#}", from.path().display()),
        }
    }

    /// Directories of `version` in Cargo's sources (`scan`) that have an `api_snapshots/`: what the workspace's
    /// `Cargo.lock` places, else what a scan of `CARGO_HOME` finds. Looked for once per source `index` and version
    /// until [Self::forget_misses].
    fn cargo_dirs(
        &self,
        index: usize,
        scan: &CargoScan,
        version: &FullVersionOwned,
        reach: Reach,
    ) -> Vec<PathBuf> {
        let key = (index, version.clone(), reach);
        if let Some(dirs) = self.cargo_dirs.locked().get(&key) {
            return dirs.clone();
        }
        let dirs = self.find_cargo_dirs(index, scan, version, reach);
        self.cargo_dirs.locked().insert(key, dirs.clone());
        dirs
    }

    /// What source `index` finds under `home`, scanned once (outside the lock: two threads may both scan, one keeps
    /// its result).
    fn fetched(&self, index: usize, home: &Path) -> Arc<cargo::Fetched> {
        if let Some(fetched) = self.fetched.locked().get(&index) {
            return fetched.clone();
        }
        let index_file = self.cache_root.as_ref().map(|root| {
            cache::snapshots_dir(root)
                .path()
                .join(cache::CARGO_CHECKOUTS_FILE)
        });
        let fetched = Arc::new(cargo::Fetched::scan_indexed(home, index_file.as_deref()));
        self.fetched
            .locked()
            .entry(index)
            .or_insert(fetched)
            .clone()
    }

    /// The first directory of `version` in Cargo's sources that `read` finds something in. The registry crates of
    /// that name and version are tried before the git checkouts are read ([Self::cargo_dirs]).
    fn first_in_cargo<T>(
        &self,
        index: usize,
        scan: &CargoScan,
        version: &FullVersionOwned,
        reach: Reach,
        mut read: impl FnMut(&Path) -> Option<T>,
    ) -> Option<(PathBuf, T)> {
        let mut first = |dirs: Vec<PathBuf>| {
            dirs.into_iter()
                .find_map(|dir| read(&dir).map(|hit| (dir, hit)))
        };
        first(registry_dirs(scan, version, reach))
            .or_else(|| first(self.cargo_dirs(index, scan, version, reach)))
    }

    fn find_cargo_dirs(
        &self,
        index: usize,
        scan: &CargoScan,
        version: &FullVersionOwned,
        reach: Reach,
    ) -> Vec<PathBuf> {
        let mut dirs = locked_dirs(scan, version);
        // the unlocked scan of the whole of `cargo_home` is paid only when the lock found nothing at all: a crate
        // the lock does pin, just not at this version, already has its directory above (EVO's own scratch test
        // crates never appear in any lock, so this still scans for them, finding nothing, same as before)
        if dirs.is_empty()
            && scan.unlocked
            && reach == Reach::Unlocked
            && let Some(home) = &scan.cargo_home
        {
            let semver = semver_of(version);
            if !self.fetched.locked().contains_key(&index) {
                info!(
                    "looking for the API snapshot of {} {semver} in all of {}, which can take tens of seconds",
                    version.crate_id,
                    home.display()
                );
            }
            dirs.extend(self.fetched(index, home).find(&version.crate_id, &semver));
        }
        dirs.dedup();
        dirs.retain(|dir| Dir::of_crate(dir).exists());
        dirs
    }

    /// The canonical bundle of the `kind` named `name` of `version` that `reference` (a `Skipped*` location's
    /// signature bytes) names, when the snapshot found has the definition under another signature: each source's
    /// `superseded/` (EVO-68), the definition cache, then the same version's snapshot in the other sources. `Ok(None)`
    /// when no source has it; a damaged file is named in the log and skipped. A definition found is remembered for the
    /// process, a miss is looked for again.
    pub fn by_signature(
        &self,
        kind: Kind,
        version: &FullVersionOwned,
        name: &str,
        reference: &[u8],
    ) -> Result<Option<ApiBundleOwned>> {
        self.by_signature_in(&Misses::default(), kind, version, name, reference)
    }

    /// [Self::by_signature] in a run that remembers its misses in `misses`.
    fn by_signature_in(
        &self,
        misses: &Misses,
        kind: Kind,
        version: &FullVersionOwned,
        name: &str,
        reference: &[u8],
    ) -> Result<Option<ApiBundleOwned>> {
        if !file::is_plain_crate_name(&version.crate_id)
            || !definition_cache::is_plain_definition_name(name)
        {
            warn!(
                "`{}` `{name}` is not a crate and definition name: not looked up",
                version.crate_id
            );
            return Ok(None);
        }
        let key = (kind, version.clone(), name.to_owned(), reference.to_vec());
        if let Some(found) = self.by_signature.locked().get(&key) {
            return Ok(Some(found.clone()));
        }
        if misses.borrow().contains(&key) {
            return Ok(None);
        }
        let found = self.find_by_signature(kind, version, name, reference)?;
        match &found {
            Some(found) => {
                self.by_signature.locked().insert(key, found.clone());
            }
            None => {
                misses.borrow_mut().insert(key);
            }
        }
        Ok(found)
    }

    /// [Self::by_signature] without its memory. A definition found in a snapshot is stored in the definition cache,
    /// where the next process finds it without reading the snapshots again.
    fn find_by_signature(
        &self,
        kind: Kind,
        version: &FullVersionOwned,
        name: &str,
        reference: &[u8],
    ) -> Result<Option<ApiBundleOwned>> {
        #[cfg(test)]
        self.searches.fetch_add(1, Ordering::Relaxed);
        let reach = self.reach(version, Reach::Unlocked);
        if let Some(found) = self.superseded_within(kind, version, name, reference, reach) {
            return Ok(Some(found.clone()));
        }
        if let Some(definitions) = &self.definitions
            && let Some(found) =
                definition_cache::load(definitions, kind, version, name, reference)?
        {
            return Ok(Some(found));
        }
        let origin = self.origin(version);
        for (candidate, bundle) in self.every_snapshot(version, false, &mut Seen::new(), reach) {
            if origin.as_ref() == Some(&candidate) {
                continue;
            }
            if let Some((found, definition)) =
                self.definition_in(&bundle, kind, version, name, reference)
            {
                debug!(
                    "{} {name} found by signature in the snapshot from {candidate:?}",
                    kind.name()
                );
                if let Some(definitions) = &self.definitions
                    && let Err(e) =
                        definition_cache::store(definitions, kind, version, name, &definition)
                {
                    warn!("{}: {e:#}", definitions.display());
                }
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// A superseded definition (EVO-68) of `version` that `reference` names, from the first source that keeps one;
    /// remembered for the process once found, a miss is looked for again.
    pub fn superseded(
        &self,
        kind: Kind,
        version: &FullVersionOwned,
        name: &str,
        reference: &[u8],
    ) -> Option<&ApiBundleOwned> {
        self.superseded_within(kind, version, name, reference, Reach::Unlocked)
    }

    /// [Self::superseded] going no further than `asked`.
    fn superseded_within(
        &self,
        kind: Kind,
        version: &FullVersionOwned,
        name: &str,
        reference: &[u8],
        asked: Reach,
    ) -> Option<&ApiBundleOwned> {
        let key = (kind, version.clone(), name.to_owned(), reference.to_vec());
        if let Some(found) = self.superseded.get(&key) {
            return Some(found);
        }
        if !file::is_plain_crate_name(&version.crate_id)
            || !definition_cache::is_plain_definition_name(name)
        {
            return None;
        }
        let reach = self.reach(version, asked);
        let found = self.find_superseded(kind, version, name, reference, reach)?;
        Some(self.superseded.insert(key, Box::new(found)))
    }

    fn find_superseded(
        &self,
        kind: Kind,
        version: &FullVersionOwned,
        name: &str,
        reference: &[u8],
        reach: Reach,
    ) -> Option<ApiBundleOwned> {
        for (index, place) in self.places() {
            let dirs = match place {
                Place::Set(set) => {
                    if let Some(found) = set.superseded(kind, version, name, reference) {
                        return Some(found.clone());
                    }
                    continue;
                }
                Place::Dir(dir, _) => vec![dir.clone()],
                Place::Cargo(scan) => self
                    .cargo_dirs(index, scan, version, reach)
                    .iter()
                    .map(|d| Dir::of_crate(d))
                    .collect(),
                #[cfg(feature = "fetch")]
                Place::Fetch(fetcher) => {
                    if let Some(found) = fetcher.superseded(kind, version, name, reference) {
                        return Some(found);
                    }
                    continue;
                }
                Place::Fallback(resolver) => {
                    if let Some(found) =
                        resolver.superseded_within(kind, version, name, reference, reach)
                    {
                        return Some(found.clone());
                    }
                    continue;
                }
            };
            for dir in dirs {
                let kept_in = dir.superseded_dir();
                if !self
                    .superseded_names
                    .may_have(&kept_in, kind, version, name)
                {
                    continue;
                }
                match dir.superseded(kind, version, name, reference) {
                    Ok(Some(found)) => return Some(found),
                    Ok(None) => {}
                    Err(e) => warn!("{}: {e:#}", kept_in.display()),
                }
            }
        }
        None
    }

    /// The canonical bundle of the `kind` named `name` in `bundle` and the definition to keep, when its signature matches
    /// `reference`.
    fn definition_in(
        &self,
        bundle: &ApiBundleOwned,
        kind: Kind,
        version: &FullVersionOwned,
        name: &str,
        reference: &[u8],
    ) -> Option<(ApiBundleOwned, signature::Definition)> {
        let resolve = &|v: &FullVersionOwned| self.snapshot(v);
        let definition = match kind {
            Kind::Type => {
                let idx = inline::find_type(bundle, version, name)?;
                signature::canonical_type(bundle, idx, resolve)
            }
            Kind::Trait => {
                let idx = inline::find_trait(bundle, version, name)?;
                signature::canonical_trait(bundle, idx, resolve)
            }
        };
        match definition.and_then(|definition| {
            let mut found = definition_cache::decode(kind, name, reference, &definition.bytes)?;
            let left_out = &definition.left_out;
            left_out.restore(&mut found, &left_out.shape)?;
            Ok((found, definition))
        }) {
            Ok(found) => Some(found),
            Err(e) => {
                debug!("{} {name} of {}: {e:#}", kind.name(), version.crate_id);
                None
            }
        }
    }

    /// Puts the skipped definitions of `bundle` back from the snapshots this resolver finds, and by signature where a
    /// snapshot has a definition under another one ([ww_self::inline::inline_skipped_by_signature]). One run: a
    /// definition looked for in vain is not looked for again in it.
    pub fn inline_skipped(&self, bundle: &mut ApiBundleOwned) -> Inlined {
        self.pass_gate();
        self.inline_runs.fetch_add(1, Ordering::Relaxed);
        let misses = Misses::default();
        inline::inline_skipped_by_signature(
            bundle,
            &|v| self.snapshot(v),
            Some(&|kind, version, name, reference| {
                self.by_signature_in(&misses, kind, version, name, reference)
            }),
        )
    }
}

impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Source::Set(set) => write!(f, "Set({set:?})"),
            Source::Embedded => write!(f, "Embedded({})", embedded().len()),
            Source::Dir(dir) => write!(f, "Dir({})", dir.path().display()),
            Source::Cache(dir) => write!(f, "Cache({})", dir.path().display()),
            Source::Cargo(scan) => write!(f, "Cargo({scan:?})"),
            #[cfg(feature = "fetch")]
            Source::Fetch(_) => write!(f, "Fetch"),
            Source::Fallback(_) => write!(f, "Fallback"),
        }
    }
}

impl std::fmt::Debug for Resolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolver")
            .field("sources", &self.sources)
            .field("definitions", &self.definitions)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shrink_wrap::ElementSize;
    use std::fs;
    use ww_self::{FieldOwned, FieldsOwned, ItemStructOwned, TypeLocationOwned, TypeOwned};
    use ww_version::VersionOwned;

    fn bundle_of(crate_id: &str, trait_name: &str) -> ApiBundleOwned {
        ApiBundleOwned {
            magic: ww_self::MAGIC,
            ww_self_version: ww_self::VERSION,
            root: ww_self::ApiLevelOwned {
                docs: vec![],
                crate_idx: 0.into(),
                compact_id: None,
                meta: None,
                trait_name: trait_name.to_owned(),
                items: vec![],
            },
            types: vec![],
            traits: vec![],
            ext_crates: vec![FullVersionOwned::new(
                crate_id.to_owned(),
                VersionOwned::new(0, 1, 0),
            )],
            root_omitted: None,
            wire: None,
            ext_wire: None,
            settings: None,
            moved_types: None,
            detail: None,
            short_name: None,
            bus: None,
        }
    }

    fn write_snapshot(crate_dir: &Path, bundle: &ApiBundleOwned) {
        let dir = Dir::of_crate(crate_dir);
        fs::create_dir_all(dir.path()).unwrap();
        fs::write(
            dir.file_path(&bundle.ext_crates[0]),
            file::render_ron(bundle).unwrap(),
        )
        .unwrap();
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ww_resolver_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_first_source_wins_and_is_remembered() {
        let root = scratch("order");
        let first = bundle_of("dep", "First");
        let second = bundle_of("dep", "Second");
        write_snapshot(&root.join("a"), &first);
        write_snapshot(&root.join("b"), &second);
        let version = first.ext_crates[0].clone();
        let resolver = Resolver::new().with_crate_dirs([
            root.join("a"),
            root.join("b"),
            root.join("none"),
            root.join("a"),
        ]);
        assert_eq!(resolver.sources.len(), 2);
        let found = resolver.snapshot(&version).unwrap();
        assert_eq!(found.root.trait_name, "First");
        assert_eq!(
            resolver.origin(&version),
            Some(Origin::Dir(root.join("a").join("api_snapshots")))
        );
        assert_eq!(
            resolver
                .every_snapshot(&version, false, &mut Seen::new(), Reach::Unlocked)
                .len(),
            2
        );
        fs::remove_dir_all(&root).unwrap();
        // from memory now
        assert_eq!(
            resolver.snapshot(&version).unwrap().root.trait_name,
            "First"
        );
        let other = FullVersionOwned::new("other".into(), VersionOwned::new(1, 0, 0));
        assert!(resolver.snapshot(&other).is_none());
        let bad = FullVersionOwned::new("../dep".into(), VersionOwned::new(0, 1, 0));
        assert!(resolver.snapshot(&bad).is_none());
    }

    /// A file that exists but is in an old model format (EVO-82) is not a usable snapshot, but it is not "no
    /// snapshot" either: [Resolver::snapshot] still answers `None`, so a caller must check [Resolver::read_error]
    /// before treating that `None` as safe to inline.
    /// A device bundle is found by hash in a set, a named directory and the cache, in that order; a file whose bytes
    /// do not hash to its name is skipped for the next source; a hit outside the cache is copied into it (INT-22).
    #[test]
    fn a_device_bundle_is_found_by_hash_through_the_chain() {
        let root = scratch("bundles");
        let version = FullVersionOwned::new("dev_api".into(), VersionOwned::new(0, 2, 0));
        let bytes = b"the device bundle".to_vec();
        let hash = bundles::hash_of(&bytes);
        let name = bundles::file_name(&version, &hash);

        // only in a crate's archive: found there, copied into the cache
        let crate_dir = root.join("dev_api");
        bundles::store(&Dir::of_crate(&crate_dir).bundles_dir(), &version, &bytes).unwrap();
        let cache_root = root.join("home");
        let resolver = Resolver::new()
            .with_cache(&cache_root)
            .with_crate_dirs([&crate_dir]);
        let found = resolver.device_bundle(Some(&version), &hash).unwrap();
        assert_eq!(
            found.origin,
            Origin::Dir(Dir::of_crate(&crate_dir).path().to_path_buf())
        );
        assert_eq!(
            (found.file_name.as_str(), found.bytes.as_slice()),
            (name.as_str(), &bytes[..])
        );
        let cached = cache::snapshots_dir(&cache_root).bundles_dir().join(&name);
        assert_eq!(fs::read(&cached).unwrap(), bytes);

        // the cache alone, asked with a version of another crate: found by hash
        let other = FullVersionOwned::new("reported".into(), VersionOwned::new(1, 0, 0));
        let resolver = Resolver::new().with_cache(&cache_root);
        assert_eq!(
            resolver.device_bundle(Some(&other), &hash).unwrap().origin,
            Origin::Cache
        );
        assert!(resolver.device_bundle(None, &[0; 8]).is_none());

        // an embedded set first; a damaged cache file is skipped, the next source answers
        let set: &'static Set = Box::leak(Box::new(Set::new(
            &[],
            &[],
            Box::leak(Box::new([(
                Box::leak(name.clone().into_boxed_str()) as &str,
                Box::leak(bytes.clone().into_boxed_slice()) as &[u8],
            )])),
        )));
        let resolver = Resolver::new().with_set(set).with_cache(&cache_root);
        assert_eq!(
            resolver.device_bundle(None, &hash).unwrap().origin,
            Origin::Set(0)
        );
        fs::write(&cached, b"changed in place").unwrap();
        let resolver = Resolver::new()
            .with_cache(&cache_root)
            .with_crate_dirs([&crate_dir]);
        let found = resolver.device_bundle(Some(&version), &hash).unwrap();
        assert!(matches!(found.origin, Origin::Dir(_)), "{:?}", found.origin);
        fs::remove_dir_all(&root).unwrap();
    }

    /// A registry crate of the name and version is opened directly: no git checkout is read for what it has.
    #[test]
    fn a_registry_crate_is_found_without_reading_the_checkouts() {
        let root = scratch("registry_first");
        let version = FullVersionOwned::new("dev_api".into(), VersionOwned::new(0, 1, 0));
        let crate_dir = root.join("registry/src/index-0/dev_api-0.1.0");
        let bytes = b"the device bundle".to_vec();
        let hash = bundles::hash_of(&bytes);
        bundles::store(&Dir::of_crate(&crate_dir).bundles_dir(), &version, &bytes).unwrap();
        write_snapshot(&crate_dir, &bundle_of("dev_api", "First"));
        fs::write(crate_dir.join("Cargo.toml"), "").unwrap();
        let scan = || CargoScan {
            workspace: None,
            cargo_home: Some(root.clone()),
            unlocked: true,
        };
        let resolver = Resolver::new().with_cargo_scan(scan());
        assert_eq!(
            resolver.snapshot(&version).unwrap().root.trait_name,
            "First"
        );
        assert!(resolver.fetched.locked().is_empty(), "scanned");
        let resolver = Resolver::new().with_cargo_scan(scan());
        assert!(resolver.device_bundle(Some(&version), &hash).is_some());
        assert!(resolver.fetched.locked().is_empty(), "scanned");
        fs::remove_dir_all(&root).unwrap();
    }

    /// The near lookup leaves the scan of `CARGO_HOME` alone; the full one finds the bundle there.
    #[test]
    fn a_nearby_lookup_does_not_scan_cargo_home() {
        let root = scratch("nearby");
        let version = FullVersionOwned::new("dev_api".into(), VersionOwned::new(0, 2, 0));
        let bytes = b"the device bundle".to_vec();
        let hash = bundles::hash_of(&bytes);
        let crate_dir = root.join("registry/src/index-0/dev_api-0.2.0");
        bundles::store(&Dir::of_crate(&crate_dir).bundles_dir(), &version, &bytes).unwrap();
        fs::write(crate_dir.join("Cargo.toml"), "").unwrap();
        let resolver = Resolver::new().with_cargo_scan(CargoScan {
            workspace: None,
            cargo_home: Some(root.clone()),
            unlocked: true,
        });
        assert!(
            resolver
                .device_bundle_nearby(Some(&version), &hash)
                .is_none()
        );
        assert!(resolver.fetched.locked().is_empty(), "scanned");
        let found = resolver.device_bundle(Some(&version), &hash).unwrap();
        assert!(
            matches!(found.origin, Origin::Cargo(_)),
            "{:?}",
            found.origin
        );
        assert!(
            resolver
                .device_bundle_nearby(Some(&version), &hash)
                .is_some(),
            "found once, known from then on"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_unreadable_file_is_remembered_as_a_read_error_not_a_miss() {
        let root = scratch("unreadable");
        let version = FullVersionOwned::new("dep".into(), VersionOwned::new(0, 1, 0));
        let dir = Dir::of_crate(&root);
        fs::create_dir_all(dir.path()).unwrap();
        fs::write(
            dir.file_path(&version),
            "// old\n// shrink_wrap sha256: 0000000000000000000000000000000000000000000000000000000000000000\n\
             (ww_self_version: (major: 0, minor: 1, patch: 0))\n",
        )
        .unwrap();
        let resolver = Resolver::new().with_crate_dirs([root.clone()]);
        assert!(resolver.snapshot(&version).is_none());
        let error = resolver
            .read_error(&version)
            .expect("the resolver remembers why the file could not be read");
        assert!(error.contains("this tool reads"), "{error}");
        assert!(error.contains("ww api save"), "{error}");
        // a version with no file at all is a miss, not a read error
        let missing = FullVersionOwned::new("other".into(), VersionOwned::new(0, 1, 0));
        assert!(resolver.snapshot(&missing).is_none());
        assert!(resolver.read_error(&missing).is_none());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_set_comes_before_directories() {
        let root = scratch("set");
        let in_file = bundle_of("dep", "FromFile");
        write_snapshot(&root.join("a"), &in_file);
        let embedded = bundle_of("dep", "FromSet");
        let bytes: &'static [u8] = Box::leak(
            ww_self::snapshot::encode(&embedded)
                .unwrap()
                .into_boxed_slice(),
        );
        let name: &'static str =
            Box::leak(file::file_name(&embedded.ext_crates[0]).into_boxed_str());
        let snapshots: &'static [(&'static str, &'static [u8])] =
            Box::leak(vec![(name, bytes)].into_boxed_slice());
        let set: &'static Set = Box::leak(Box::new(Set::new(snapshots, &[], &[])));
        let resolver = Resolver::new()
            .with_set(set)
            .with_crate_dirs([root.join("a")]);
        let version = embedded.ext_crates[0].clone();
        assert_eq!(
            resolver.snapshot(&version).unwrap().root.trait_name,
            "FromSet"
        );
        assert_eq!(resolver.origin(&version), Some(Origin::Set(0)));
        assert_eq!(
            resolver
                .every_snapshot(&version, false, &mut Seen::new(), Reach::Unlocked)
                .len(),
            2
        );
        // added after the directory, the set comes second
        let resolver = Resolver::new()
            .with_crate_dirs([root.join("a")])
            .with_set(set);
        assert_eq!(
            resolver.snapshot(&version).unwrap().root.trait_name,
            "FromFile"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_crate_in_cargos_sources_is_copied_into_the_cache() {
        let root = scratch("cargo");
        let home = root.join("cargo_home");
        let bundle = bundle_of("dep", "Fetched");
        let crate_dir = home.join("registry/src/index-abc/dep-0.1.0");
        fs::create_dir_all(&crate_dir).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        write_snapshot(&crate_dir, &bundle);
        let cache_root = root.join("crates/protocol/wire_weaver");
        let version = bundle.ext_crates[0].clone();
        let resolver = Resolver::new()
            .with_cache(&cache_root)
            .with_cargo_scan(CargoScan {
                workspace: None,
                cargo_home: Some(home.clone()),
                unlocked: true,
            });
        assert_eq!(
            resolver.snapshot(&version).unwrap().root.trait_name,
            "Fetched"
        );
        assert_eq!(resolver.origin(&version), Some(Origin::Cargo(crate_dir)));
        let cached = cache::snapshots_dir(&cache_root);
        assert!(
            cached.binary_path(&version).is_file(),
            "copied into the cache in binary form"
        );
        // the next resolver finds it in the cache without Cargo's sources
        let next = Resolver::new().with_cache(&cache_root);
        assert_eq!(next.snapshot(&version).unwrap().root.trait_name, "Fetched");
        assert_eq!(next.origin(&version), Some(Origin::Cache));
        fs::remove_dir_all(&root).unwrap();
    }

    /// A cache an older build filled with RON is read and turned over to binary form.
    #[test]
    fn a_ron_snapshot_in_the_cache_is_rewritten_in_binary_form() {
        let root = scratch("ron_cache");
        let bundle = bundle_of("dep", "Cached");
        let version = bundle.ext_crates[0].clone();
        let cache = cache::snapshots_dir(&root);
        fs::create_dir_all(cache.path()).unwrap();
        fs::write(
            cache.file_path(&version),
            file::render_ron(&bundle).unwrap(),
        )
        .unwrap();

        let resolver = Resolver::new().with_cache(&root);
        assert_eq!(
            resolver.snapshot(&version).unwrap().root.trait_name,
            "Cached"
        );
        assert!(!cache.file_path(&version).exists(), "the RON file is gone");
        let binary = fs::read(cache.binary_path(&version)).unwrap();
        assert_eq!(binary, file::render_binary(&checked(&bundle)));
        let next = Resolver::new().with_cache(&root);
        assert_eq!(next.snapshot(&version).unwrap().root.trait_name, "Cached");
        assert_eq!(next.origin(&version), Some(Origin::Cache));
        fs::remove_dir_all(&root).unwrap();
    }

    /// A damaged binary snapshot in the cache counts as none, and the copy of a source after it replaces it.
    #[test]
    fn a_damaged_binary_snapshot_in_the_cache_is_replaced() {
        let root = scratch("damaged_cache");
        let home = root.join("cargo_home");
        let bundle = bundle_of("dep", "Fetched");
        let crate_dir = home.join("registry/src/index-abc/dep-0.1.0");
        fs::create_dir_all(&crate_dir).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        write_snapshot(&crate_dir, &bundle);
        let version = bundle.ext_crates[0].clone();
        let cache_root = root.join("crates/protocol/wire_weaver");
        let cache = cache::snapshots_dir(&cache_root);
        let good = file::render_binary(&checked(&bundle));
        fs::create_dir_all(cache.path()).unwrap();
        fs::write(cache.binary_path(&version), &good[..good.len() - 1]).unwrap();

        let resolver = Resolver::new()
            .with_cache(&cache_root)
            .with_cargo_scan(CargoScan {
                workspace: None,
                cargo_home: Some(home.clone()),
                unlocked: true,
            });
        assert_eq!(
            resolver.snapshot(&version).unwrap().root.trait_name,
            "Fetched"
        );
        assert_eq!(resolver.origin(&version), Some(Origin::Cargo(crate_dir)));
        assert_eq!(fs::read(cache.binary_path(&version)).unwrap(), good);
        fs::remove_dir_all(&root).unwrap();
    }

    /// `bundle` as a checked snapshot.
    fn checked(bundle: &ApiBundleOwned) -> file::Snapshot {
        file::parse(&file::render_ron(bundle).unwrap()).unwrap()
    }

    /// A crate in a git checkout of `home` with the snapshots of `bundles`, the first one's version its own.
    fn checkout(home: &Path, rev: &str, bundles: &[&ApiBundleOwned]) {
        let name = &bundles[0].ext_crates[0].crate_id;
        let crate_dir = home.join("git/checkouts/deps-1234").join(rev).join(name);
        fs::create_dir_all(&crate_dir).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"{name}\"\nversion = \"{}\"\n",
                file::triplet(&bundles[0].ext_crates[0].version)
            ),
        )
        .unwrap();
        for bundle in bundles {
            write_snapshot(&crate_dir, bundle);
        }
    }

    fn scan(home: &Path) -> CargoScan {
        CargoScan {
            workspace: None,
            cargo_home: Some(home.to_path_buf()),
            unlocked: true,
        }
    }

    /// `struct <name> { field: <ty> }` of the bundle's first crate.
    fn struct_of(name: &str, field: &str, ty: TypeOwned) -> TypeLocationOwned {
        TypeLocationOwned::InLine {
            ty: TypeOwned::Struct(ItemStructOwned {
                instance_of: None,
                size: ElementSize::Unsized,
                crate_idx: 0.into(),
                docs: vec![],
                ident: name.to_owned(),
                path: None,
                generics: vec![],
                fields: FieldsOwned::Named(vec![FieldOwned {
                    docs: vec![],
                    ident: Some(field.to_owned()),
                    default: None,
                    since: None,
                    ty,
                    slot: None,
                    series_opaque: false,
                }]),
                sparse: false,
                extra: None,
            }),
            crate_idx: 0.into(),
        }
    }

    /// The crate `dep` with `struct Dep { <field>: bool }`.
    fn dep_with(field: &str) -> ApiBundleOwned {
        let mut dep = bundle_of("dep", "Root");
        dep.types = vec![struct_of("Dep", field, TypeOwned::Bool)];
        dep
    }

    /// The crate `mid` with `struct Mid { dep: Dep }`, `Dep` left out as `dep` has it, and a device's bundle that
    /// leaves `Mid` out, both as a build against `dep` names them.
    fn mid_and_device(dep: &ApiBundleOwned) -> (ApiBundleOwned, ApiBundleOwned) {
        let mut mid = bundle_of("mid", "Root");
        mid.ext_crates.push(dep.ext_crates[0].clone());
        let dep_type = TypeOwned::OutOfLine { type_idx: 1.into() };
        mid.types = vec![
            struct_of("Mid", "dep", dep_type),
            TypeLocationOwned::SkippedFullVersion {
                crate_idx: 1.into(),
                type_name: "Dep".to_owned(),
                signature: signature::type_signatures(dep, 0, &signature::no_resolve)
                    .unwrap()
                    .reference(true),
            },
        ];
        let mut device = bundle_of("device", "Root");
        device.ext_crates.push(mid.ext_crates[0].clone());
        device.types = vec![TypeLocationOwned::SkippedFullVersion {
            crate_idx: 1.into(),
            type_name: "Mid".to_owned(),
            signature: signature::type_signatures(&mid, 0, &|_| Some(dep))
                .unwrap()
                .reference(true),
        }];
        (mid, device)
    }

    /// A lookup by signature reads every checkout of the crate, other revisions of the version included: none
    /// replaces the snapshot the cache has, or hosts would compute other signatures from then on.
    #[test]
    fn a_lookup_by_signature_leaves_the_cached_snapshot() {
        let root = scratch("by_signature_cache");
        let home = root.join("cargo_home");
        let (cached, other) = (dep_with("cached"), dep_with("other"));
        checkout(&home, "fffffff", &[&other]);
        let cache = cache::snapshots_dir(&root.join("crates/protocol/wire_weaver"));
        fs::create_dir_all(cache.path()).unwrap();
        let version = cached.ext_crates[0].clone();
        let file = cache.binary_path(&version);
        cache::store_snapshot(&cache, &checked(&cached)).unwrap();
        let before = fs::read(&file).unwrap();

        let resolver = Resolver::new()
            .with_cache(&root.join("crates/protocol/wire_weaver"))
            .with_cargo_scan(scan(&home));
        let unknown = resolver.by_signature(Kind::Type, &version, "Dep", &[7; 16]);
        assert!(unknown.unwrap().is_none());
        let reference = signature::type_signatures(&other, 0, &signature::no_resolve)
            .unwrap()
            .reference(true);
        let found = resolver.by_signature(Kind::Type, &version, "Dep", &reference);
        assert!(found.unwrap().is_some(), "found in the checkout");
        assert!(
            fs::read(&file).unwrap() == before,
            "the cached file changed"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// A crate copied into the cache for one of its versions leaves the other versions the cache has.
    #[test]
    fn a_crate_copied_into_the_cache_replaces_no_other_version() {
        let root = scratch("copy_cache");
        let home = root.join("cargo_home");
        let wanted = {
            let mut bundle = dep_with("wanted");
            bundle.ext_crates[0].version = VersionOwned::new(0, 2, 0);
            bundle
        };
        let (cached, other) = (dep_with("cached"), dep_with("other"));
        checkout(&home, "fffffff", &[&wanted, &other]);
        let cache = cache::snapshots_dir(&root.join("crates/protocol/wire_weaver"));
        fs::create_dir_all(cache.path()).unwrap();
        let file = cache.binary_path(&cached.ext_crates[0]);
        cache::store_snapshot(&cache, &checked(&cached)).unwrap();
        let before = fs::read(&file).unwrap();

        let resolver = Resolver::new()
            .with_cache(&root.join("crates/protocol/wire_weaver"))
            .with_cargo_scan(scan(&home));
        assert!(resolver.snapshot(&wanted.ext_crates[0]).is_some());
        assert!(cache.binary_path(&wanted.ext_crates[0]).is_file());
        assert!(
            fs::read(&file).unwrap() == before,
            "the cached file changed"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// The first snapshot of a dependency found by name is another revision than the one a definition was saved
    /// with, also one without the type: the definition is still put back, with the dependency its snapshot names by
    /// signature.
    #[test]
    fn a_definition_is_found_with_the_dependency_it_names() {
        let built_with = dep_with("built_with");
        let (mid, device) = mid_and_device(&built_with);
        let mut without = bundle_of("dep", "Root");
        without.types = vec![struct_of("Other", "other", TypeOwned::Bool)];
        for (case, first) in [("revision", dep_with("first")), ("without", without)] {
            let root = scratch(&format!("dependency_{case}"));
            write_snapshot(&root.join("mid"), &mid);
            write_snapshot(&root.join("first"), &first);
            write_snapshot(&root.join("second"), &built_with);
            let resolver = Resolver::new().with_crate_dirs([
                root.join("mid"),
                root.join("first"),
                root.join("second"),
            ]);
            let mut bundle = device.clone();
            let inlined = resolver.inline_skipped(&mut bundle);
            assert!(inlined.not_inlined.is_empty(), "{case}: {inlined:?}");
            assert!(inlined.from_cache.is_empty(), "{case}: {inlined:?}");
            let dep = &built_with.ext_crates[0];
            let idx = inline::find_type(&bundle, dep, "Dep").expect("Dep in-line");
            let TypeLocationOwned::InLine {
                ty: TypeOwned::Struct(found),
                ..
            } = &bundle.types[idx as usize]
            else {
                unreachable!()
            };
            let FieldsOwned::Named(fields) = &found.fields else {
                unreachable!()
            };
            assert_eq!(fields[0].ident.as_deref(), Some("built_with"), "{case}");
            fs::remove_dir_all(&root).unwrap();
        }
    }

    /// The reference a build against `dep` gives to its `Dep`.
    fn reference_to_dep(dep: &ApiBundleOwned) -> Vec<u8> {
        signature::type_signatures(dep, 0, &signature::no_resolve)
            .unwrap()
            .reference(true)
    }

    /// Checkouts of several revisions hold the same snapshot file of a version: a lookup through all of them parses
    /// each distinct file once.
    #[test]
    fn identical_snapshots_in_checkouts_are_parsed_once() {
        let root = scratch("same_bytes");
        let home = root.join("cargo_home");
        let (one, other) = (dep_with("one"), dep_with("other"));
        for rev in ["aaaaaaa", "bbbbbbb", "ccccccc"] {
            checkout(&home, rev, &[&one]);
        }
        checkout(&home, "ddddddd", &[&other]);
        let resolver = Resolver::new().with_cargo_scan(scan(&home));
        let found =
            resolver.every_snapshot(&one.ext_crates[0], false, &mut Seen::new(), Reach::Unlocked);
        let fields: Vec<String> = found
            .iter()
            .map(|(_, bundle)| format!("{:?}", bundle.types[0]))
            .collect();
        assert_eq!(found.len(), 2, "{fields:#?}");
        fs::remove_dir_all(&root).unwrap();
    }

    /// A definition found by signature in a snapshot is remembered in the process and kept in the definition cache:
    /// the next process finds it there without the snapshot.
    #[test]
    fn a_definition_found_by_signature_is_kept() {
        let root = scratch("by_signature_kept");
        let home = root.join("cargo_home");
        let definitions = root.join("definitions");
        let other = dep_with("other");
        checkout(&home, "fffffff", &[&other]);
        let (version, reference) = (other.ext_crates[0].clone(), reference_to_dep(&other));
        let resolver = Resolver::new()
            .with_definitions(definitions.clone())
            .with_cargo_scan(scan(&home));
        let found = resolver.by_signature(Kind::Type, &version, "Dep", &reference);
        assert!(found.unwrap().is_some(), "found in the checkout");
        fs::remove_dir_all(&home).unwrap();
        let again = resolver.by_signature(Kind::Type, &version, "Dep", &reference);
        assert!(again.unwrap().is_some(), "remembered in the process");
        let next = Resolver::new().with_definitions(definitions);
        let kept = next.by_signature(Kind::Type, &version, "Dep", &reference);
        assert!(kept.unwrap().is_some(), "kept in the definition cache");
        fs::remove_dir_all(&root).unwrap();
    }

    /// A definition looked for in vain is found by the same resolver once its snapshot or superseded definition is
    /// saved: a device that connects again to a long-running program finds it.
    #[test]
    fn a_missed_definition_is_found_once_saved() {
        let root = scratch("by_signature_miss");
        let definitions = root.join("definitions");
        let dir = Dir::of_crate(&root.join("dep"));
        fs::create_dir_all(dir.path()).unwrap();
        let other = dep_with("other");
        let (version, reference) = (other.ext_crates[0].clone(), reference_to_dep(&other));
        let resolver = Resolver::new()
            .with_definitions(definitions)
            .with_dir(dir.clone());
        let lookup = || {
            resolver
                .by_signature(Kind::Type, &version, "Dep", &reference)
                .unwrap()
                .is_some()
        };
        assert!(!lookup(), "nothing saved yet");
        write_snapshot(&root.join("dep"), &other);
        assert!(lookup(), "found once the snapshot is saved");

        let superseded = dep_with("superseded");
        let reference = reference_to_dep(&superseded);
        let found = || {
            resolver
                .superseded(Kind::Type, &version, "Dep", &reference)
                .is_some()
        };
        assert!(!found());
        let definition = signature::canonical_type(&superseded, 0, &signature::no_resolve).unwrap();
        definition_cache::store(
            &dir.superseded_dir(),
            Kind::Type,
            &version,
            "Dep",
            &definition,
        )
        .unwrap();
        assert!(found(), "found once the superseded definition is saved");
        fs::remove_dir_all(&root).unwrap();
    }

    /// One run of [Resolver::inline_skipped] looks for a missing definition its bundle names twice once; the next run
    /// looks again.
    #[test]
    fn a_missed_definition_is_looked_for_once_per_run() {
        let root = scratch("by_signature_run");
        let dir = Dir::of_crate(&root.join("dep"));
        fs::create_dir_all(dir.path()).unwrap();
        let (built_with, saved) = (dep_with("built_with"), dep_with("saved"));
        write_snapshot(&root.join("dep"), &saved);
        let (_, mut device) = mid_and_device(&built_with);
        let skipped = TypeLocationOwned::SkippedFullVersion {
            crate_idx: 1.into(),
            type_name: "Dep".to_owned(),
            signature: signature::type_signatures(&built_with, 0, &signature::no_resolve)
                .unwrap()
                .reference(true),
        };
        device.ext_crates[1] = built_with.ext_crates[0].clone();
        device.types = vec![
            struct_of("A", "dep", TypeOwned::OutOfLine { type_idx: 1.into() }),
            skipped.clone(),
            struct_of("B", "dep", TypeOwned::OutOfLine { type_idx: 3.into() }),
            skipped,
        ];
        let resolver = Resolver::new().with_dir(dir);
        resolver.inline_skipped(&mut device.clone());
        assert_eq!(resolver.searches.load(Ordering::Relaxed), 1);
        resolver.inline_skipped(&mut device);
        assert_eq!(resolver.searches.load(Ordering::Relaxed), 2);
        fs::remove_dir_all(&root).unwrap();
    }

    /// A crate the caller has from a path is not looked for in `CARGO_HOME`'s checkouts, also through a fallback that
    /// scans them; the fallback still finds the crate for a caller without the path crate, its miss not remembered.
    #[test]
    fn a_path_crate_is_not_looked_for_in_other_projects_checkouts() {
        let root = scratch("path_crate");
        let home = root.join("cargo_home");
        let other = dep_with("other");
        checkout(&home, "fffffff", &[&other]);
        let (version, reference) = (other.ext_crates[0].clone(), reference_to_dep(&other));
        let local: &'static Resolver =
            Box::leak(Box::new(Resolver::new().with_cargo_scan(scan(&home))));
        let checker = Resolver::new()
            .with_path_crates(["dep"])
            .with_fallback(local);
        assert!(checker.snapshot(&version).is_none());
        let by_signature = checker.by_signature(Kind::Type, &version, "Dep", &reference);
        assert!(by_signature.unwrap().is_none());
        assert!(
            local.fetched.locked().is_empty(),
            "CARGO_HOME was scanned for a path crate"
        );
        let by_signature = local.by_signature(Kind::Type, &version, "Dep", &reference);
        assert!(
            by_signature.unwrap().is_some(),
            "found without the path crate"
        );
        assert!(local.snapshot(&version).is_some());
        fs::remove_dir_all(&root).unwrap();
    }

    /// Two crates whose snapshots name each other's definitions, which no build makes: a lookup ends.
    #[test]
    fn snapshots_that_name_each_other_end_a_lookup() {
        let root = scratch("cycle");
        let half = |own: &str, other: &str| {
            let mut bundle = bundle_of(own, "Root");
            bundle.ext_crates.push(FullVersionOwned::new(
                other.to_owned(),
                VersionOwned::new(0, 1, 0),
            ));
            bundle.types = vec![
                struct_of("T", "other", TypeOwned::OutOfLine { type_idx: 1.into() }),
                TypeLocationOwned::SkippedFullVersion {
                    crate_idx: 1.into(),
                    type_name: "T".to_owned(),
                    signature: vec![9; 16],
                },
            ];
            bundle
        };
        let (a, b) = (half("a", "b"), half("b", "a"));
        write_snapshot(&root.join("a"), &a);
        write_snapshot(&root.join("b"), &b);
        let resolver = Resolver::new().with_crate_dirs([root.join("a"), root.join("b")]);
        let found = resolver.by_signature(Kind::Type, &a.ext_crates[0], "T", &[9; 16]);
        assert!(found.unwrap().is_none());
        fs::remove_dir_all(&root).unwrap();
    }

    /// Git checkouts under `CARGO_HOME` are read once per resolver, not once per lookup: a `CARGO_HOME` holds tens of
    /// thousands of manifests, and the checker looks up many versions and superseded definitions. A checkout that
    /// arrives later is seen after [Resolver::forget_misses].
    #[test]
    fn cargo_home_checkouts_are_scanned_once() {
        let root = scratch("scan_once");
        let home = root.join("cargo_home");
        let checkout = home.join("git/checkouts/deps-1234/abcdef0");
        let resolver = Resolver::new().with_cargo_scan(CargoScan {
            workspace: None,
            cargo_home: Some(home.clone()),
            unlocked: true,
        });
        let write = |name: &str, trait_name: &str| {
            let crate_dir = checkout.join(name);
            fs::create_dir_all(&crate_dir).unwrap();
            fs::write(
                crate_dir.join("Cargo.toml"),
                format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
            )
            .unwrap();
            let bundle = bundle_of(name, trait_name);
            write_snapshot(&crate_dir, &bundle);
            bundle.ext_crates[0].clone()
        };
        let first = write("first", "First");
        assert_eq!(resolver.snapshot(&first).unwrap().root.trait_name, "First");
        let second = write("second", "Second");
        assert!(
            resolver.snapshot(&second).is_none(),
            "the checkouts were read for the first lookup only"
        );
        resolver.forget_misses();
        assert_eq!(
            resolver.snapshot(&second).unwrap().root.trait_name,
            "Second"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// A crate the lock pins, just not at the version asked for, is found through [cargo::CargoSources::locate_crate]
    /// alone: the unlocked scan of the whole of `CARGO_HOME` is for a crate the lock does not know at all, and must
    /// not run when the cheaper lookup above it already answered.
    #[test]
    fn a_crate_pinned_at_another_version_skips_the_unlocked_scan() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let resolver = Resolver::new();
        let scan = CargoScan {
            workspace: Some(root.join("crates/protocol/ww_timebase")),
            cargo_home: cargo::default_cargo_home().ok(),
            unlocked: true,
        };
        let version = FullVersionOwned::new("ww_timebase".into(), VersionOwned::new(99, 0, 0));
        let dirs = resolver.find_cargo_dirs(0, &scan, &version, Reach::Unlocked);
        assert_eq!(dirs, vec![root.join("crates/protocol/ww_timebase")]);
        assert!(
            resolver.fetched.locked().is_empty(),
            "the lock already found ww_timebase: the unlocked CARGO_HOME scan must not have run"
        );
    }
}
