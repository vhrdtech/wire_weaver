//! The per-user cache, `~/.wire_weaver/`, as far as snapshots are concerned.
//!
//! ```text
//! ~/.wire_weaver/
//!   definitions/<...>.ww                     definition cache by signature (ww_self::definition_cache)
//!   snapshots/<crate>_<x>_<y>_<z>.sws        whole-crate snapshots in binary form ([file::render_binary]); a `.ron`
//!                                            an older build wrote is read and rewritten as one
//!   snapshots/superseded/<...>.ww            kept definitions, named as in a crate's api_snapshots/superseded/
//!   (both)/<...>.leftout                     beside a `.ww`: what its bytes leave out (ww_self::left_out, EVO-111)
//!   snapshots/bundles/<crate>_<x>_<y>_<z>.<hash>.swb   device bundles by API hash ([crate::bundles]): codegen,
//!                                            downloads from devices, and what a source after the cache had
//!   snapshots/missing/<crate>_<x>_<y>_<z>    a fetch found nothing; its time says when to try again
//!   snapshots/cargo_checkouts.txt            the packages of Cargo's finished git checkouts ([crate::cargo::Fetched])
//!   learned/<...>.swl                        checked results of learning an API (wire_weaver_client, CLT-99)
//!   sources.toml                             offline, and the git repository of a crate the fetch may use
//! ```
//!
//! `snapshots/` is filled by codegen (the snapshots it skipped against), `ww api save` (the crate's own), `ww api
//! cache` (every snapshot under a path) and a fetch that passed the checks. A lookup that finds a crate in a source
//! after the cache adds what the cache lacks and replaces no readable snapshot. Every write is a whole file renamed
//! into place, so a reader never sees a partial one; a file with the same bytes is left alone. What is read from here is
//! untrusted and goes through the same checks as any other file ([crate::file]).

use crate::dir::Dir;
use crate::file::{self, Snapshot};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use ww_self::definition_cache::{self, Kind, left_out_path};
use ww_self::left_out::LeftOutOwned;
use ww_version::FullVersionOwned;

/// `snapshots/` under the cache root.
pub const SNAPSHOTS_SUBDIR: &str = "snapshots";

/// `snapshots/missing/`.
pub const MISSING_SUBDIR: &str = "missing";

/// The index of Cargo's finished git checkouts under `snapshots/` ([crate::cargo::Fetched::scan_indexed]).
pub const CARGO_CHECKOUTS_FILE: &str = crate::checkout_index::FILE_NAME;

/// `sources.toml` under the cache root.
pub const SOURCES_FILE: &str = "sources.toml";

/// Environment variable that turns the fetch off when set to anything but empty or `0`.
pub const OFFLINE_ENV: &str = "WW_OFFLINE";

/// The host's root, `ww_self::host::root`: `WIRE_WEAVER_HOME` or `~/.wire_weaver`; `None` without either.
pub fn default_root() -> Option<PathBuf> {
    ww_self::host::root()
}

/// The snapshots directory of the cache rooted at `root`.
pub fn snapshots_dir(root: &Path) -> Dir {
    Dir::new(root.join(SNAPSHOTS_SUBDIR))
}

/// Writes `bytes` as `file_name` in `dir`, whole and renamed into place. `Ok(false)` when the file was already
/// there with the same bytes; a file of another length is not read.
pub fn store_file(dir: &Path, file_name: &str, bytes: &[u8]) -> Result<bool> {
    let path = dir.join(file_name);
    let same_len = fs::metadata(&path).is_ok_and(|m| m.len() == bytes.len() as u64);
    if same_len && fs::read(&path).is_ok_and(|have| have == bytes) {
        return Ok(false);
    }
    fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
    let tmp = dir.join(format!("{file_name}.tmp{}", std::process::id()));
    fs::write(&tmp, bytes).with_context(|| tmp.display().to_string())?;
    fs::rename(&tmp, &path).with_context(|| path.display().to_string())?;
    Ok(true)
}

/// Stores a checked snapshot in `dir` in binary form, under its file name.
pub fn store_snapshot(dir: &Dir, snapshot: &Snapshot) -> Result<bool> {
    store_file(
        dir.path(),
        &file::binary_file_name(snapshot.version()),
        &file::render_binary(snapshot),
    )
}

/// Rewrites the snapshot `cache` has as RON, read as `snapshot`, in binary form, and removes the RON file: the cache
/// an older build filled is turned over as it is read.
pub(crate) fn to_binary(cache: &Dir, snapshot: &Snapshot) -> Result<()> {
    let version = snapshot.version();
    store_snapshot(cache, snapshot)?;
    let ron = cache.file_path(version);
    match fs::remove_file(&ron) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| ron.display().to_string())
        }
        _ => Ok(()),
    }
}

/// Stores a checked snapshot a lookup found outside the cache, unless the cache has one of that crate version already.
/// An unpublished crate has many revisions under one version: which of them the cache holds is for the builds that
/// use it to say ([store_crate]), not for a lookup that passed another one. A file that can't be read (damaged, or of
/// an older model format) is replaced.
pub(crate) fn add_snapshot(cache: &Dir, snapshot: &Snapshot) -> Result<bool> {
    if matches!(cache.snapshot(snapshot.version()), Ok(Some(_))) {
        return Ok(false);
    }
    store_snapshot(cache, snapshot)
}

/// What [store_crate] did.
#[derive(Debug, Default)]
pub struct Stored {
    /// Snapshots written (not those already there).
    pub snapshots: Vec<FullVersionOwned>,
    /// Superseded definitions written, or whose record of what they leave out was.
    pub superseded: usize,
    /// Device bundles written.
    pub bundles: usize,
    /// Files refused, with why.
    pub refused: Vec<(PathBuf, String)>,
}

/// Copies every whole-crate snapshot of `from` (a crate's `api_snapshots/` or any directory in that layout) and the
/// definitions in its `superseded/` and the bundles in its `bundles/` into `into`, each read and checked first. A
/// snapshot replaces the one `into` has of that crate version: the last build decides.
pub fn store_crate(into: &Dir, from: &Dir) -> Result<Stored> {
    copy_crate(into, from, store_snapshot)
}

/// As [store_crate], for a crate a lookup found: a snapshot `cache` has already stays ([add_snapshot]).
pub(crate) fn add_crate(cache: &Dir, from: &Dir) -> Result<Stored> {
    copy_crate(cache, from, add_snapshot)
}

/// Copies the snapshots of `from` with `store`, and everything named by its content.
fn copy_crate(
    into: &Dir,
    from: &Dir,
    store: fn(&Dir, &Snapshot) -> Result<bool>,
) -> Result<Stored> {
    let mut stored = Stored::default();
    for (version, path) in from.files()? {
        let same_name = path.file_name().map(|name| into.path().join(name));
        if same_name.is_some_and(|there| same_bytes(&path, &there))
            || file::same_snapshot(&path, &into.binary_path(&version))
        {
            continue;
        }
        match file::read(&path) {
            Ok(snapshot) => {
                if store(into, &snapshot)? {
                    stored.snapshots.push(version);
                }
            }
            Err(e) => stored.refused.push((path, format!("{e:#}"))),
        }
    }
    let superseded_into = into.superseded_dir();
    for path in from.superseded_files()? {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let there = superseded_into.join(name);
        let (record, record_there) = (left_out_path(&path), left_out_path(&there));
        if same_bytes(&path, &there) && (!record.exists() || same_bytes(&record, &record_there)) {
            continue;
        }
        match SupersededFile::read(&path) {
            Ok(file) => stored.superseded += usize::from(file.store(&superseded_into)?),
            Err(e) => stored.refused.push((path, format!("{e:#}"))),
        }
    }
    let bundles_into = into.bundles_dir();
    for path in crate::bundles::files(&from.bundles_dir())? {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if same_bytes(&path, &bundles_into.join(name)) {
            continue;
        }
        match crate::bundles::read(&path) {
            Ok(Some(bytes)) => {
                if store_file(&bundles_into, name, &bytes)? {
                    stored.bundles += 1;
                }
            }
            Ok(None) => {}
            Err(e) => stored.refused.push((path, format!("{e:#}"))),
        }
    }
    Ok(stored)
}

/// Whether the file at `b` is there with the same bytes as `a`: already stored, nothing to check again. Sizes are
/// compared first, so a file past the limits is never read whole.
fn same_bytes(a: &Path, b: &Path) -> bool {
    let (Ok(size_a), Ok(size_b)) = (fs::metadata(a), fs::metadata(b)) else {
        return false;
    };
    size_a.len() == size_b.len()
        && size_a.len() <= crate::limits::SNAPSHOT_FILE_BYTES_MAX
        && fs::read(a).ok() == fs::read(b).ok()
}

/// A superseded definition (EVO-68), checked.
#[derive(Debug)]
pub(crate) struct SupersededFile {
    /// The file name computed from what was checked, so a name from outside never forms a path.
    pub name: String,
    /// The canonical bytes.
    pub bytes: Vec<u8>,
    /// The bytes of the record beside it and what they say (EVO-111), `None` when there is none.
    pub left_out: Option<(Vec<u8>, LeftOutOwned)>,
}

impl SupersededFile {
    /// The definition at `path` with the record beside it, checked ([Self::check]).
    pub(crate) fn read(path: &Path) -> Result<Self> {
        let record = left_out_path(path);
        let left_out = match record.exists() {
            true => Some(read_bounded(&record)?),
            false => None,
        };
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .context("file name")?;
        Self::check(name, read_bounded(path)?, left_out).with_context(|| path.display().to_string())
    }

    /// Checks a definition by its file name and bytes: the bytes decode to the kind, crate version and definition the
    /// name says, and the name carries one of the signatures computed from the bytes (shape, or with docs; never
    /// trusted from the name alone). `left_out`, the bytes of the record beside it, must be of this definition.
    pub(crate) fn check(name: &str, bytes: Vec<u8>, left_out: Option<Vec<u8>>) -> Result<Self> {
        if bytes.len() as u64 > crate::limits::SUPERSEDED_FILE_BYTES_MAX {
            bail!("{name}: {} bytes, refused", bytes.len());
        }
        let kind = if name.contains("-trait-") {
            Kind::Trait
        } else {
            Kind::Type
        };
        let stem = name.strip_suffix(".ww").context("not a .ww file")?;
        let (rest, signature) = stem.rsplit_once('-').context("no signature in the name")?;
        let (version, def_name) = rest
            .split_once(&format!("-{}-", kind.name()))
            .context("no kind in the name")?;
        let version = file::parse_file_name(&format!("{version}.ron"))
            .context("no crate and version in the name")?;
        let def_name = def_name.replace('.', "::");
        let (mut bundle, signatures) =
            definition_cache::decode_with_signatures(kind, &def_name, &bytes)?;
        let hex = |s: &[u8]| s.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let kept = [&signatures.shape, &signatures.with_docs]
            .into_iter()
            .find(|s| hex(s) == signature)
            .context("the bytes have neither signature the name says")?;
        let name = definition_cache::file_name(kind, &version, &def_name, kept);
        let left_out = match left_out {
            Some(bytes) => {
                let left_out = LeftOutOwned::from_bytes(&bytes)?;
                left_out.restore(&mut bundle, &signatures.shape)?;
                Some((bytes, left_out))
            }
            None => None,
        };
        Ok(SupersededFile {
            name,
            bytes,
            left_out,
        })
    }

    /// Stores it in `dir`, its record merged with the one there. `Ok(false)` when nothing was written.
    pub(crate) fn store(&self, dir: &Path) -> Result<bool> {
        let written = store_file(dir, &self.name, &self.bytes)?;
        let recorded = match &self.left_out {
            Some((_, left_out)) => {
                definition_cache::keep_left_out(&dir.join(&self.name), left_out)?
            }
            None => false,
        };
        Ok(written || recorded)
    }
}

/// The bytes of the file at `path`, refused past the limit of a superseded definition.
fn read_bounded(path: &Path) -> Result<Vec<u8>> {
    let len = fs::metadata(path)
        .with_context(|| path.display().to_string())?
        .len();
    if len > crate::limits::SUPERSEDED_FILE_BYTES_MAX {
        bail!("{}: {len} bytes, refused", path.display());
    }
    fs::read(path).with_context(|| path.display().to_string())
}

/// Remembers that a fetch of `version` found nothing, so it isn't tried again before [crate::limits::FETCH_RETRY_AFTER].
pub fn mark_missing(dir: &Dir, version: &FullVersionOwned) -> Result<()> {
    let missing = dir.path().join(MISSING_SUBDIR);
    fs::create_dir_all(&missing).with_context(|| missing.display().to_string())?;
    let path = missing.join(version.filename_friendly());
    fs::write(&path, b"").with_context(|| path.display().to_string())?;
    Ok(())
}

/// Whether a fetch of `version` found nothing less than `retry_after` ago.
pub fn missing_recently(dir: &Dir, version: &FullVersionOwned, retry_after: Duration) -> bool {
    let path = dir
        .path()
        .join(MISSING_SUBDIR)
        .join(version.filename_friendly());
    let Ok(modified) = fs::metadata(&path).and_then(|m| m.modified()) else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age < retry_after)
}

/// Forgets a miss (a snapshot of `version` arrived another way).
pub fn clear_missing(dir: &Dir, version: &FullVersionOwned) {
    let path = dir
        .path()
        .join(MISSING_SUBDIR)
        .join(version.filename_friendly());
    let _ = fs::remove_file(path);
}

/// `sources.toml`: what the fetch may do.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Sources {
    /// No fetch at all. [OFFLINE_ENV] set turns it on too.
    #[serde(default)]
    pub offline: bool,
    /// The git repository of a crate, by crate name, for crates not on crates.io.
    #[serde(default)]
    pub repositories: BTreeMap<String, Repository>,
}

/// Where a crate's source lives, for the fetch.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Repository {
    /// `https://github.com/owner/repo`: only GitHub is fetched from today.
    pub url: String,
    /// Branch, tag or commit whose archive is fetched; the default branch when absent. Old versions' snapshots never
    /// leave a crate's `api_snapshots/`, so the default branch has every version's.
    #[serde(rename = "ref", default)]
    pub git_ref: Option<String>,
}

impl Sources {
    /// Reads `root/sources.toml`; a missing file is the default. [OFFLINE_ENV] overrides `offline`.
    pub fn read(root: &Path) -> Result<Sources> {
        let path = root.join(SOURCES_FILE);
        let sources = match fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str::<Sources>(&text).with_context(|| path.display().to_string())?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Sources::default(),
            Err(e) => bail!("{}: {e}", path.display()),
        };
        Ok(Self::read_env(sources))
    }

    /// `sources` with [OFFLINE_ENV] applied: set to anything but empty or `0`, it means offline.
    pub fn read_env(mut sources: Sources) -> Sources {
        if std::env::var(OFFLINE_ENV).is_ok_and(|v| !v.is_empty() && v != "0") {
            sources.offline = true;
        }
        sources
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file is written again when it differs, and left when it has the same bytes.
    #[test]
    fn store_file_writes_only_a_change() {
        let dir = std::env::temp_dir().join(format!("ww_cache_store_file_{}", std::process::id()));
        if dir.exists() {
            fs::remove_dir_all(&dir).unwrap();
        }
        assert!(store_file(&dir, "f", b"abc").unwrap());
        assert!(!store_file(&dir, "f", b"abc").unwrap());
        assert!(store_file(&dir, "f", b"xyz").unwrap());
        assert!(store_file(&dir, "f", b"ab").unwrap());
        assert_eq!(fs::read(dir.join("f")).unwrap(), b"ab");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A committed snapshot is copied into the cache in binary form once; the next copy reads its header, not the
    /// RON, and stores nothing.
    #[test]
    fn a_crate_is_copied_in_binary_form_once() {
        let into = std::env::temp_dir().join(format!("ww_cache_copy_once_{}", std::process::id()));
        if into.exists() {
            fs::remove_dir_all(&into).unwrap();
        }
        let into = Dir::new(into);
        let from = Dir::new(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../protocol/ww_tap/api_snapshots"),
        );
        let (version, ron) = from.files().unwrap().remove(0);
        let first = store_crate(&into, &from).unwrap();
        assert_eq!(
            first.snapshots,
            std::slice::from_ref(&version),
            "{:?}",
            first.refused
        );
        assert!(into.binary_path(&version).is_file());
        assert!(!into.file_path(&version).exists(), "no RON in the cache");
        assert!(file::same_snapshot(&ron, &into.binary_path(&version)));
        let again = store_crate(&into, &from).unwrap();
        assert!(again.snapshots.is_empty(), "{again:?}");
        fs::remove_dir_all(into.path()).unwrap();
    }

    /// A definition `ww_timebase` keeps, with the record of what its bytes leave out (EVO-111).
    fn kept_definition() -> PathBuf {
        Dir::new(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../protocol/ww_timebase/api_snapshots"),
        )
        .superseded_files()
        .unwrap()
        .into_iter()
        .find(|path| left_out_path(path).exists())
        .expect("a definition with a record")
    }

    /// The record beside a superseded definition is copied with it, also to a cache that has the definition from
    /// before records (EVO-111). A record of another definition is refused with the definition.
    #[test]
    fn a_superseded_definition_is_copied_with_its_record() {
        let root = std::env::temp_dir().join(format!("ww_cache_left_out_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (from, into) = (Dir::new(root.join("from")), Dir::new(root.join("into")));
        let kept = kept_definition();
        let name = kept.file_name().unwrap();
        let source = from.superseded_dir().join(name);
        let copied = into.superseded_dir().join(name);
        fs::create_dir_all(from.superseded_dir()).unwrap();
        fs::copy(&kept, &source).unwrap();
        assert_eq!(store_crate(&into, &from).unwrap().superseded, 1);
        assert!(copied.exists() && !left_out_path(&copied).exists());

        fs::copy(left_out_path(&kept), left_out_path(&source)).unwrap();
        assert_eq!(store_crate(&into, &from).unwrap().superseded, 1);
        assert!(same_bytes(&left_out_path(&kept), &left_out_path(&copied)));
        assert_eq!(store_crate(&into, &from).unwrap().superseded, 0);

        let mut foreign =
            LeftOutOwned::from_bytes(&fs::read(left_out_path(&kept)).unwrap()).unwrap();
        foreign.shape = vec![0; 8];
        fs::write(left_out_path(&source), foreign.to_bytes().unwrap()).unwrap();
        let stored = store_crate(&into, &from).unwrap();
        assert_eq!((stored.superseded, stored.refused.len()), (0, 1));
        assert!(same_bytes(&left_out_path(&kept), &left_out_path(&copied)));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn sources_file_reads_and_refuses_unknown_keys() {
        let text = "offline = true\n[repositories]\nmy_api = { url = \"https://github.com/o/r\", ref = \"main\" }\n";
        let sources: Sources = toml::from_str(text).unwrap();
        assert!(sources.offline);
        assert_eq!(
            sources.repositories["my_api"],
            Repository {
                url: "https://github.com/o/r".into(),
                git_ref: Some("main".into()),
            }
        );
        assert!(toml::from_str::<Sources>("online = true\n").is_err());
    }

    #[test]
    fn missing_markers_age() {
        let dir =
            std::env::temp_dir().join(format!("ww_snapshots_cache_test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let snapshots = snapshots_dir(&dir);
        let version = FullVersionOwned::new("x".into(), ww_version::VersionOwned::new(0, 1, 0));
        assert!(!missing_recently(
            &snapshots,
            &version,
            Duration::from_secs(60)
        ));
        mark_missing(&snapshots, &version).unwrap();
        assert!(missing_recently(
            &snapshots,
            &version,
            Duration::from_secs(60)
        ));
        assert!(!missing_recently(&snapshots, &version, Duration::ZERO));
        clear_missing(&snapshots, &version);
        assert!(!missing_recently(
            &snapshots,
            &version,
            Duration::from_secs(60)
        ));
        fs::remove_dir_all(&dir).unwrap();
    }
}
