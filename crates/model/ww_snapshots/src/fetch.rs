//! The last source of the chain: a snapshot fetched from crates.io or the crate's git repository (feature `fetch`).
//!
//! `https://static.crates.io/crates/<name>/<name>-<version>.crate` first, the exact version as published; then, for a
//! crate `sources.toml` names a repository for ([Sources]), `https://github.com/<owner>/<repo>/archive/<ref>.tar.gz`
//! (only GitHub is fetched from): old versions' snapshots never leave a crate's `api_snapshots/`, so the default
//! branch has every version's. Both are tar.gz archives read the same way, in memory, within [crate::limits]: only
//! regular entries named `**/api_snapshots/<plain>.ron`, `**/api_snapshots/superseded/<plain>.ww` (or `.leftout`) and
//! `**/api_snapshots/bundles/<plain>.swb` under a directory whose `Cargo.toml` names the crate are kept, each checked
//! ([crate::file], the cache's superseded check, [crate::bundles::check]).
//! Nothing from the archive forms a path on disk: what is kept goes into the cache under file names computed from
//! the checked content. TLS is rustls through `ureq` with the `ring` provider, no system library. One `info` line
//! names each URL tried; a fetch that found nothing is remembered in the cache ([cache::mark_missing]) and not tried
//! again for [FETCH_RETRY_AFTER]. `WW_OFFLINE=1`, or `offline = true` in `sources.toml`, turns the fetch off.

use crate::cache::{self, Sources, SupersededFile};
use crate::dir::Dir;
use crate::file::{self, Snapshot};
use crate::limits::{
    ARCHIVE_BYTES_MAX, ARCHIVE_ENTRIES_MAX, ARCHIVE_FILES_KEPT_MAX, ARCHIVE_UNPACKED_BYTES_MAX,
    BUNDLE_FILE_BYTES_MAX, FETCH_CONNECT_TIMEOUT, FETCH_REDIRECTS_MAX, FETCH_RETRY_AFTER,
    FETCH_TIMEOUT, MANIFEST_BYTES_MAX, SNAPSHOT_FILE_BYTES_MAX, SUPERSEDED_FILE_BYTES_MAX,
};
use crate::locked::Locked;
use crate::set;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path};
use std::sync::{Arc, Mutex};
use tracing::{debug, info, warn};
use ww_self::ApiBundleOwned;
use ww_self::definition_cache::{self, Kind};
use ww_self::left_out;
use ww_self::signature::Match;
use ww_version::FullVersionOwned;

/// Fetches snapshots over the network, each crate version tried once per process.
pub struct Fetcher {
    sources: Sources,
    /// The cache's snapshots directory: what a fetch found goes there, a fetch that found nothing is marked there.
    /// `None` without a cache: found files live in this process only.
    cache: Option<Dir>,
    agent: ureq::Agent,
    /// Versions a fetch was tried for, with what the archive had of the crate when it found something.
    tried: Mutex<HashMap<FullVersionOwned, Option<Fetched>>>,
}

/// The files of one crate an archive had, checked.
#[derive(Debug, Default)]
pub(crate) struct Fetched {
    pub snapshots: Vec<Snapshot>,
    pub superseded: Vec<SupersededFile>,
    /// Device bundles, checked against their names.
    pub bundles: Vec<crate::bundles::Found>,
}

/// An entry of an archive worth keeping, before the manifests are known.
enum Kept {
    Snapshot(String),
    /// A superseded definition, or the record beside one (`.leftout`).
    Superseded {
        name: String,
        bytes: Vec<u8>,
    },
    Bundle {
        name: String,
        bytes: Vec<u8>,
    },
}

/// `ring`, named here so that ureq doesn't pick a provider by itself: its own choice is aws-lc, C built with cmake.
#[expect(
    deprecated,
    reason = "rustls deprecates ring for lacking post-quantum key exchange; a fetch of public files needs none"
)]
fn tls_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

impl Fetcher {
    /// A fetcher that stores into `cache` (the cache's snapshots directory) and goes where `sources` allows.
    pub fn new(sources: Sources, cache: Option<Dir>) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(FETCH_TIMEOUT))
            .timeout_connect(Some(FETCH_CONNECT_TIMEOUT))
            .max_redirects(FETCH_REDIRECTS_MAX)
            .http_status_as_error(true)
            .user_agent(concat!("ww_snapshots/", env!("CARGO_PKG_VERSION")))
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .unversioned_rustls_crypto_provider(Arc::new(tls_provider()))
                    .build(),
            )
            .build()
            .new_agent();
        Fetcher {
            sources,
            cache,
            agent,
            tried: Mutex::new(HashMap::new()),
        }
    }

    /// The snapshot of `version` from the network, `None` when no source has it, the fetch is off, or a fetch of it
    /// found nothing less than [FETCH_RETRY_AFTER] ago. Tried once per process; a hit is stored in the cache.
    pub fn snapshot(&self, version: &FullVersionOwned) -> Option<Snapshot> {
        if self.sources.offline || !file::is_plain_crate_name(&version.crate_id) {
            return None;
        }
        let mut tried = self.tried.locked();
        if let Some(fetched) = tried.get(version) {
            return fetched.as_ref().and_then(|f| f.snapshot_of(version));
        }
        if let Some(cache) = &self.cache
            && cache::missing_recently(cache, version, FETCH_RETRY_AFTER)
        {
            debug!(
                "{} {}: a fetch found nothing recently, not tried again",
                version.crate_id,
                file::triplet(&version.version)
            );
            tried.insert(version.clone(), None);
            return None;
        }
        let fetched = self.fetch_version(version);
        if let Some(cache) = &self.cache {
            match &fetched {
                Some(fetched) => {
                    fetched.store(cache);
                    cache::clear_missing(cache, version);
                }
                None => {
                    if let Err(e) = cache::mark_missing(cache, version) {
                        warn!("remembering a miss: {e:#}");
                    }
                }
            }
        }
        let snapshot = fetched.as_ref().and_then(|f| f.snapshot_of(version));
        tried.insert(version.clone(), fetched);
        snapshot
    }

    /// A superseded definition (EVO-68) of `version` that `reference` names, among the files a fetch of this process
    /// brought: what the cache answers from too, when there is one.
    pub(crate) fn superseded(
        &self,
        kind: Kind,
        version: &FullVersionOwned,
        name: &str,
        reference: &[u8],
    ) -> Option<ApiBundleOwned> {
        let tried = self.tried.locked();
        let fetched = tried.get(version)?.as_ref()?;
        superseded_among(&fetched.superseded, kind, version, name, reference)
    }

    /// The device bundle of `hash` the archive of crate version `version` has in its `api_snapshots/bundles/`,
    /// fetched as [Self::snapshot] fetches (once per process, stored in the cache, a miss remembered).
    pub(crate) fn bundle(
        &self,
        version: &FullVersionOwned,
        hash: &crate::bundles::Hash,
    ) -> Option<crate::bundles::Found> {
        self.snapshot(version)?;
        let suffix = crate::bundles::hash_suffix(hash);
        let tried = self.tried.locked();
        let fetched = tried.get(version)?.as_ref()?;
        fetched
            .bundles
            .iter()
            .find(|(name, _)| name.ends_with(&suffix))
            .cloned()
    }

    /// Every URL tried for `version`, then the first archive that has the crate's snapshot of it.
    fn fetch_version(&self, version: &FullVersionOwned) -> Option<Fetched> {
        for url in self.urls(version) {
            info!("fetching {url}");
            let archive = match self.download(&url) {
                Ok(Some(archive)) => archive,
                Ok(None) => {
                    debug!("{url}: not found");
                    continue;
                }
                Err(e) => {
                    warn!("{url}: {e:#}");
                    continue;
                }
            };
            match read_archive(&archive, &version.crate_id) {
                Ok(fetched) if fetched.snapshot_of(version).is_some() => return Some(fetched),
                Ok(fetched) => debug!(
                    "{url}: {} snapshots of {}, none of {}",
                    fetched.snapshots.len(),
                    version.crate_id,
                    file::triplet(&version.version)
                ),
                Err(e) => warn!("{url}: {e:#}"),
            }
        }
        None
    }

    /// crates.io, then the repository `sources.toml` names for the crate.
    fn urls(&self, version: &FullVersionOwned) -> Vec<String> {
        let name = &version.crate_id;
        let triplet = file::triplet(&version.version);
        let mut urls = vec![format!(
            "https://static.crates.io/crates/{name}/{name}-{triplet}.crate"
        )];
        if let Some(repository) = self.sources.repositories.get(name) {
            match github_archive_url(&repository.url, repository.git_ref.as_deref()) {
                Ok(url) => urls.push(url),
                Err(e) => warn!("sources.toml, repository of {name}: {e:#}"),
            }
        }
        urls
    }

    /// The body at `url`, at most [ARCHIVE_BYTES_MAX] bytes; `Ok(None)` for a 404.
    fn download(&self, url: &str) -> Result<Option<Vec<u8>>> {
        let mut response = match self.agent.get(url).call() {
            Ok(response) => response,
            Err(ureq::Error::StatusCode(404)) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let body = response
            .body_mut()
            .with_config()
            .limit(ARCHIVE_BYTES_MAX)
            .read_to_vec()
            .with_context(|| format!("reading the body (at most {ARCHIVE_BYTES_MAX} bytes)"))?;
        Ok(Some(body))
    }
}

impl Fetched {
    fn snapshot_of(&self, version: &FullVersionOwned) -> Option<Snapshot> {
        self.snapshots
            .iter()
            .find(|s| s.version() == version)
            .cloned()
    }

    /// Adds every file the cache lacks to it; a failure is named in the log, the files stay usable in this process.
    fn store(&self, cache: &Dir) {
        for snapshot in &self.snapshots {
            if let Err(e) = cache::add_snapshot(cache, snapshot) {
                warn!("storing a fetched snapshot: {e:#}");
            }
        }
        let superseded_dir = cache.superseded_dir();
        for kept in &self.superseded {
            if let Err(e) = kept.store(&superseded_dir) {
                warn!("storing a fetched superseded definition: {e:#}");
            }
        }
        let bundles_dir = cache.bundles_dir();
        for (name, bytes) in &self.bundles {
            if let Err(e) = cache::store_file(&bundles_dir, name, bytes) {
                warn!("storing a fetched bundle: {e:#}");
            }
        }
    }
}

/// `https://github.com/<owner>/<repo>/archive/<ref>.tar.gz` for a repository URL `sources.toml` gives; `HEAD`
/// without a ref. Owner, repository and ref are checked to be plain names before they go into a URL.
fn github_archive_url(url: &str, git_ref: Option<&str>) -> Result<String> {
    let path = url
        .strip_prefix("https://github.com/")
        .context("only https://github.com/<owner>/<repo> is fetched from")?;
    let path = path.strip_suffix('/').unwrap_or(path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    let plain = |s: &str| {
        !s.is_empty()
            && s.len() <= 256
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
            && s != "."
            && s != ".."
    };
    let Some((owner, repo)) = path.split_once('/') else {
        bail!("`{url}`: not https://github.com/<owner>/<repo>");
    };
    if !plain(owner) || !plain(repo) {
        bail!("`{url}`: owner and repository must be plain names");
    }
    let git_ref = git_ref.unwrap_or("HEAD");
    if !git_ref.split('/').all(plain) {
        bail!("ref `{git_ref}`: not a plain branch, tag or commit name");
    }
    Ok(format!(
        "https://github.com/{owner}/{repo}/archive/{git_ref}.tar.gz"
    ))
}

/// Everything of the crate `crate_name` in a tar.gz archive: its whole-crate snapshots, superseded definitions and
/// device bundles,
/// each checked, from the `api_snapshots/` of every directory whose `Cargo.toml` names the crate. Read in memory,
/// within [crate::limits]; an archive past them is an error, an entry past its file's limit is skipped and logged.
pub(crate) fn read_archive(gz: &[u8], crate_name: &str) -> Result<Fetched> {
    let decoder = flate2::read::GzDecoder::new(gz).take(ARCHIVE_UNPACKED_BYTES_MAX);
    let mut archive = tar::Archive::new(decoder);
    let mut manifests: HashMap<String, String> = HashMap::new();
    let mut kept: Vec<(String, Kept)> = vec![];
    for (n, entry) in archive.entries()?.enumerate() {
        if n >= ARCHIVE_ENTRIES_MAX {
            bail!("more than {ARCHIVE_ENTRIES_MAX} entries, refused");
        }
        let mut entry = entry.context("reading an entry")?;
        if entry.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let path = entry.path().context("an entry's path")?.into_owned();
        let mut parts = vec![];
        for component in path.components() {
            if let Component::Normal(s) = component
                && let Some(s) = s.to_str()
                && !s.contains('\\')
            {
                parts.push(s.to_owned());
            } else {
                debug!("{}: not a plain relative path, skipped", path.display());
                parts.clear();
                break;
            }
        }
        let [dir @ .., last] = parts.as_slice() else {
            continue;
        };
        let (dir, limit) = match dir {
            _ if last == "Cargo.toml" => (dir, MANIFEST_BYTES_MAX),
            [dir @ .., snapshots]
                if snapshots == crate::dir::SNAPSHOTS_DIR
                    && file::parse_file_name(last).is_some_and(|v| v.crate_id == crate_name) =>
            {
                (dir, SNAPSHOT_FILE_BYTES_MAX)
            }
            [dir @ .., snapshots, superseded]
                if snapshots == crate::dir::SNAPSHOTS_DIR
                    && superseded == crate::dir::SUPERSEDED_DIR
                    && is_superseded_file(last) =>
            {
                (dir, SUPERSEDED_FILE_BYTES_MAX)
            }
            [dir @ .., snapshots, bundles]
                if snapshots == crate::dir::SNAPSHOTS_DIR
                    && bundles == crate::bundles::BUNDLES_DIR
                    && crate::bundles::parse_file_name(last).is_some() =>
            {
                (dir, BUNDLE_FILE_BYTES_MAX)
            }
            _ => continue,
        };
        if entry.size() > limit {
            warn!(
                "{}: {} bytes, more than {limit}, skipped",
                path.display(),
                entry.size()
            );
            continue;
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry
            .by_ref()
            .take(limit)
            .read_to_end(&mut bytes)
            .with_context(|| path.display().to_string())?;
        let dir = dir.join("/");
        if last == "Cargo.toml" {
            if let Some(name) = package_name(&bytes) {
                manifests.insert(dir, name);
            }
            continue;
        }
        if kept.len() >= ARCHIVE_FILES_KEPT_MAX {
            bail!("more than {ARCHIVE_FILES_KEPT_MAX} snapshot files, refused");
        }
        let item = if is_superseded_file(last) {
            Kept::Superseded {
                name: last.clone(),
                bytes,
            }
        } else if crate::bundles::parse_file_name(last).is_some() {
            Kept::Bundle {
                name: last.clone(),
                bytes,
            }
        } else {
            Kept::Snapshot(String::from_utf8(bytes).with_context(|| path.display().to_string())?)
        };
        kept.push((dir, item));
    }
    // the records of what superseded definitions leave out (EVO-111), by directory and name
    let mut left_out: HashMap<(String, String), Vec<u8>> = HashMap::new();
    for (dir, item) in &mut kept {
        if let Kept::Superseded { name, bytes } = item
            && !name.ends_with(".ww")
        {
            left_out.insert((dir.clone(), name.clone()), std::mem::take(bytes));
        }
    }
    let mut fetched = Fetched::default();
    for (dir, item) in kept {
        if manifests.get(&dir).map(String::as_str) != Some(crate_name) {
            debug!("{dir}/api_snapshots: not the crate {crate_name}, skipped");
            continue;
        }
        match item {
            Kept::Snapshot(text) => match file::parse(&text) {
                Ok(snapshot) if snapshot.version().crate_id == crate_name => {
                    fetched.snapshots.push(snapshot);
                }
                Ok(snapshot) => warn!(
                    "{dir}: a snapshot of {} where {crate_name}'s were expected, skipped",
                    snapshot.version().crate_id
                ),
                Err(e) => warn!("{dir}: a snapshot file refused: {e:#}"),
            },
            Kept::Superseded { name, .. } if !name.ends_with(".ww") => {}
            Kept::Superseded { name, bytes } => {
                let record = left_out.remove(&(dir.clone(), set::left_out_name(&name)));
                match SupersededFile::check(&name, bytes, record) {
                    Ok(kept) => fetched.superseded.push(kept),
                    Err(e) => warn!("{dir}: a superseded definition refused: {e:#}"),
                }
            }
            Kept::Bundle { name, bytes } => match crate::bundles::check(&name, &bytes) {
                Ok(_) => fetched.bundles.push((name, bytes)),
                Err(e) => warn!("{dir}: a bundle refused: {e:#}"),
            },
        }
    }
    Ok(fetched)
}

/// Whether `name` is a superseded definition's file or the record beside one.
fn is_superseded_file(name: &str) -> bool {
    let extension = Path::new(name).extension().and_then(|e| e.to_str());
    matches!(extension, Some("ww" | left_out::EXTENSION))
}

/// `[package] name` of a manifest, `None` for anything else (a workspace root, a damaged file).
fn package_name(manifest: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(manifest).ok()?;
    let table: toml::Table = toml::from_str(text).ok()?;
    let name = table.get("package")?.get("name")?.as_str()?;
    file::is_plain_crate_name(name).then(|| name.to_owned())
}

/// The superseded definition (EVO-68) of `version` that `reference` names among `entries`, the way an embedded set and a directory answer: one with the same docs is preferred to one with the same shape only.
fn superseded_among(
    entries: &[SupersededFile],
    kind: Kind,
    version: &FullVersionOwned,
    name: &str,
    reference: &[u8],
) -> Option<ApiBundleOwned> {
    let prefix = definition_cache::file_name(kind, version, name, &[]);
    let prefix = prefix.strip_suffix(".ww").unwrap_or(&prefix);
    let mut same_shape = None;
    for entry in entries {
        let file_name = &entry.name;
        if !set::is_definition_file(file_name, prefix) {
            continue;
        }
        let record = entry.left_out.as_ref().map(|(bytes, _)| bytes.as_slice());
        let (bundle, signatures) = match set::decode_kept(kind, name, &entry.bytes, record) {
            Ok(decoded) => decoded,
            Err(e) => {
                warn!("superseded definition {file_name}: {e:#}");
                continue;
            }
        };
        match signatures.matches(reference) {
            Match::Exact => return Some(bundle),
            Match::No => {}
            Match::DocsDiffer | Match::Shape => same_shape = same_shape.or(Some(bundle)),
        }
    }
    same_shape
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use ww_version::VersionOwned;

    fn bundle_of(crate_id: &str, version: VersionOwned) -> ApiBundleOwned {
        ApiBundleOwned {
            magic: ww_self::MAGIC,
            ww_self_version: ww_self::VERSION,
            root: ww_self::ApiLevelOwned {
                docs: vec![],
                crate_idx: 0.into(),
                compact_id: None,
                meta: None,
                trait_name: "Api".to_owned(),
                items: vec![],
            },
            types: vec![],
            traits: vec![],
            ext_crates: vec![FullVersionOwned::new(crate_id.to_owned(), version)],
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

    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        for (path, bytes) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, path, *bytes).unwrap();
        }
        let tar = tar.into_inner().unwrap();
        let mut gz = GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar).unwrap();
        gz.finish().unwrap()
    }

    /// A fetched archive has every version of its crate: the snapshots the cache has already stay.
    #[test]
    fn a_fetch_replaces_no_cached_snapshot() {
        let root =
            std::env::temp_dir().join(format!("ww_snapshots_fetch_test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cache = cache::snapshots_dir(&root);
        let snapshot = |docs: &str, version| {
            let mut bundle = bundle_of("dep", version);
            bundle.root.docs = vec![docs.to_owned()];
            file::parse(&file::render_ron(&bundle).unwrap()).unwrap()
        };
        let cached = snapshot("cached", VersionOwned::new(0, 1, 0));
        cache::store_snapshot(&cache, &cached).unwrap();
        let wanted = snapshot("fetched", VersionOwned::new(0, 2, 0));
        Fetched {
            snapshots: vec![
                snapshot("fetched", VersionOwned::new(0, 1, 0)),
                wanted.clone(),
            ],
            superseded: vec![],
            bundles: vec![],
        }
        .store(&cache);
        for expected in [&cached, &wanted] {
            let stored = cache.snapshot(expected.version()).unwrap().unwrap();
            assert_eq!(stored.bytes, expected.bytes);
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_the_crates_checked_snapshots_are_kept() {
        let v1 = bundle_of("dep", VersionOwned::new(0, 1, 0));
        let v2 = bundle_of("dep", VersionOwned::new(0, 2, 0));
        let other = bundle_of("other", VersionOwned::new(0, 1, 0));
        let ron = |b| file::render_ron(b).unwrap();
        let (r1, r2, r_other) = (ron(&v1), ron(&v2), ron(&other));
        let damaged = r1.replace("trait_name: \"Api\"", "trait_name: \"Nope\"");
        let gz = archive(&[
            (
                "dep-0.2.0/Cargo.toml",
                b"[package]\nname = \"dep\"\nversion = \"0.2.0\"\n",
            ),
            ("dep-0.2.0/api_snapshots/dep_0_1_0.ron", r1.as_bytes()),
            ("dep-0.2.0/api_snapshots/dep_0_2_0.ron", r2.as_bytes()),
            // a snapshot of another crate under this crate's directory
            (
                "dep-0.2.0/api_snapshots/other_0_1_0.ron",
                r_other.as_bytes(),
            ),
            // the right name, bytes that don't hash
            ("dep-0.2.0/api_snapshots/dep_0_3_0.ron", damaged.as_bytes()),
            // the same crate name, another package: not kept
            ("fork/Cargo.toml", b"[package]\nname = \"fork\"\n"),
            ("fork/api_snapshots/dep_0_4_0.ron", r1.as_bytes()),
            // no manifest above it
            ("loose/api_snapshots/dep_0_5_0.ron", r1.as_bytes()),
            ("dep-0.2.0/src/lib.rs", b"// not a snapshot"),
        ]);
        let fetched = read_archive(&gz, "dep").unwrap();
        let versions: Vec<_> = fetched
            .snapshots
            .iter()
            .map(|s| file::triplet(&s.version().version))
            .collect();
        assert_eq!(versions, ["0.1.0", "0.2.0"]);
        assert!(fetched.superseded.is_empty());
        assert!(fetched.snapshot_of(&v2.ext_crates[0]).is_some());
        assert!(fetched.snapshot_of(&other.ext_crates[0]).is_none());
    }

    #[test]
    fn paths_out_of_the_tree_and_huge_entries_are_skipped() {
        let v1 = bundle_of("dep", VersionOwned::new(0, 1, 0));
        let r1 = file::render_ron(&v1).unwrap();
        let mut tar = tar::Builder::new(Vec::new());
        // a manifest, then an entry whose path climbs out
        let manifest = b"[package]\nname = \"dep\"\n";
        let mut header = tar::Header::new_gnu();
        header.set_size(manifest.len() as u64);
        header.set_cksum();
        tar.append_data(&mut header, "dep/Cargo.toml", &manifest[..])
            .unwrap();
        // `set_path` refuses `..`, as the builder should: the bytes go in directly, as an attacker writes them
        let mut header = tar::Header::new_gnu();
        header.set_size(r1.len() as u64);
        let name = b"dep/api_snapshots/../../dep_0_1_0.ron";
        header.as_old_mut().name[..name.len()].copy_from_slice(name);
        header.set_cksum();
        tar.append(&header, r1.as_bytes()).unwrap();
        let mut gz = GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar.into_inner().unwrap()).unwrap();
        let fetched = read_archive(&gz.finish().unwrap(), "dep").unwrap();
        assert!(fetched.snapshots.is_empty());
    }

    /// Device bundles in the crate's `api_snapshots/bundles/` are kept when their bytes hash to their name (INT-22).
    #[test]
    fn the_crates_checked_bundles_are_kept() {
        let v1 = bundle_of("dep", VersionOwned::new(0, 1, 0));
        let ron = file::render_ron(&v1).unwrap();
        let bytes = b"a device's introspection data".as_slice();
        let name = crate::bundles::file_name(&v1.ext_crates[0], &crate::bundles::hash_of(bytes));
        let wrong = crate::bundles::file_name(&v1.ext_crates[0], &[0; 8]);
        let gz = archive(&[
            (
                "dep-0.1.0/Cargo.toml",
                b"[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
            ),
            ("dep-0.1.0/api_snapshots/dep_0_1_0.ron", ron.as_bytes()),
            (&format!("dep-0.1.0/api_snapshots/bundles/{name}"), bytes),
            (&format!("dep-0.1.0/api_snapshots/bundles/{wrong}"), bytes),
            (&format!("loose/api_snapshots/bundles/{name}"), bytes),
        ]);
        let fetched = read_archive(&gz, "dep").unwrap();
        assert_eq!(fetched.bundles, vec![(name, bytes.to_vec())]);
    }

    /// A superseded definition of a fetched crate comes with the record beside it, wherever the archive has it
    /// (EVO-111), and is found by its signature with the catch-all put back.
    #[test]
    fn a_fetched_definition_has_its_record() {
        let dir = Dir::new(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../protocol/ww_timebase/api_snapshots"),
        );
        let path = dir
            .superseded_files()
            .unwrap()
            .into_iter()
            .find(|path| path.to_string_lossy().contains("-type-SyncStatus-"))
            .unwrap();
        let record_path = definition_cache::left_out_path(&path);
        let (bytes, record) = (
            std::fs::read(&path).unwrap(),
            std::fs::read(&record_path).unwrap(),
        );
        let at = |path: &Path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            format!("dep/api_snapshots/superseded/{name}")
        };
        let (at_bytes, at_record) = (at(&path), at(&record_path));
        let manifest = b"[package]\nname = \"ww_timebase\"\n".as_slice();
        let recorded = |entries: &[(&str, &[u8])]| {
            let fetched = read_archive(&archive(entries), "ww_timebase").unwrap();
            assert_eq!(fetched.superseded.len(), 1);
            let signatures = ww_self::signature::signatures_of(&bytes).unwrap();
            let version = FullVersionOwned::new("ww_timebase".into(), VersionOwned::new(0, 1, 0));
            let found = superseded_among(
                &fetched.superseded,
                Kind::Type,
                &version,
                "SyncStatus",
                &signatures.shape,
            )
            .unwrap();
            found.types.iter().any(|location| {
                matches!(location, ww_self::TypeLocationOwned::InLine {
                    ty: ww_self::TypeOwned::Enum(e), ..
                } if e.ident == "SyncSource" && e.future_version.is_some())
            })
        };
        let manifest = ("dep/Cargo.toml", manifest);
        assert!(recorded(&[
            manifest,
            (&at_record, &record),
            (&at_bytes, &bytes)
        ]));
        assert!(recorded(&[
            manifest,
            (&at_bytes, &bytes),
            (&at_record, &record)
        ]));
        assert!(!recorded(&[manifest, (&at_bytes, &bytes)]));
    }

    #[test]
    fn github_urls_are_plain() {
        assert_eq!(
            github_archive_url("https://github.com/o/r", None).unwrap(),
            "https://github.com/o/r/archive/HEAD.tar.gz"
        );
        assert_eq!(
            github_archive_url("https://github.com/o/r.git/", Some("v0.1.0")).unwrap(),
            "https://github.com/o/r/archive/v0.1.0.tar.gz"
        );
        assert!(github_archive_url("https://gitlab.com/o/r", None).is_err());
        assert!(github_archive_url("https://github.com/o/r/../x", None).is_err());
        assert!(github_archive_url("https://github.com/o/r", Some("a?b")).is_err());
        assert!(github_archive_url("https://github.com/o", None).is_err());
    }

    #[test]
    fn an_offline_fetcher_never_goes_out() {
        let fetcher = Fetcher::new(
            Sources {
                offline: true,
                ..Default::default()
            },
            None,
        );
        let version = FullVersionOwned::new("dep".into(), VersionOwned::new(0, 1, 0));
        assert!(fetcher.snapshot(&version).is_none());
        assert!(fetcher.tried.locked().is_empty());
    }
}
