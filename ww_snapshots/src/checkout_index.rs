//! The packages of Cargo's git checkouts, kept in the cache (`snapshots/cargo_checkouts.txt`): Cargo writes
//! `.cargo-ok` into a checkout it finished and never changes the checkout after, so a host reads a checkout's
//! manifests once, not in every process that misses a crate: on a host with 400 checkouts a miss cost 0.6 s warm and
//! 4 s cold, with the index 13 ms.
//!
//! The file is untrusted like the rest of the cache: an entry counts only for a checkout the scan listed, a package
//! directory stays inside its checkout, and what is found there goes through the checks of [crate::file]. A file past
//! [CARGO_INDEX_BYTES_MAX] or of another format is ignored and written again.

use crate::limits::CARGO_INDEX_BYTES_MAX;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use tracing::debug;

/// The file under the cache's `snapshots/`.
pub(crate) const FILE_NAME: &str = "cargo_checkouts.txt";

const HEADER: &str = "ww-cargo-checkouts 1";

/// The marker Cargo writes into a checkout once it is complete.
const CARGO_OK: &str = ".cargo-ok";

/// A package of a checkout: its name, version and directory relative to the checkout.
pub(crate) type Entry = (String, semver::Version, PathBuf);

/// The index file's checkouts and their packages.
#[derive(Debug, Default)]
pub(crate) struct CheckoutIndex {
    checkouts: BTreeMap<PathBuf, Vec<Entry>>,
    changed: bool,
}

impl CheckoutIndex {
    /// Reads `path`; empty when it is missing, too large or not of this format.
    pub(crate) fn load(path: &Path) -> Self {
        let mut text = String::new();
        let read = fs::File::open(path)
            .and_then(|f| f.take(CARGO_INDEX_BYTES_MAX + 1).read_to_string(&mut text));
        if read.is_err() || text.len() as u64 > CARGO_INDEX_BYTES_MAX {
            return Self::default();
        }
        Self::parse(&text).unwrap_or_else(|| {
            debug!("{}: not a checkout index, written again", path.display());
            Self {
                changed: true,
                ..Self::default()
            }
        })
    }

    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()? != HEADER {
            return None;
        }
        let mut checkouts: BTreeMap<PathBuf, Vec<Entry>> = BTreeMap::new();
        let mut current: Option<&mut Vec<Entry>> = None;
        for line in lines {
            let mut fields = line.split('\t');
            match (fields.next()?, fields.next(), fields.next(), fields.next()) {
                ("checkout", Some(dir), None, None) => {
                    current = Some(checkouts.entry(PathBuf::from(dir)).or_default());
                }
                ("package", Some(name), Some(version), Some(dir)) => {
                    let version = semver::Version::parse(version).ok()?;
                    current
                        .as_mut()?
                        .push((name.to_owned(), version, PathBuf::from(dir)));
                }
                _ => return None,
            }
        }
        Some(Self {
            checkouts,
            changed: false,
        })
    }

    /// The packages of `checkout` when it is complete and indexed.
    pub(crate) fn get(&self, checkout: &Path) -> Option<&[Entry]> {
        if !checkout.join(CARGO_OK).is_file() {
            return None;
        }
        let entries = self.checkouts.get(checkout)?;
        entries
            .iter()
            .all(|(_, _, dir)| is_inside(dir))
            .then_some(entries.as_slice())
    }

    /// Keeps the packages of `checkout` when it is complete and its paths fit in the file's lines.
    pub(crate) fn insert(&mut self, checkout: &Path, entries: Vec<Entry>) {
        let plain = |s: &str| !s.contains(['\t', '\n', '\r']);
        let fits = checkout.to_str().is_some_and(plain)
            && entries.iter().all(|(name, _, dir)| {
                plain(name) && is_inside(dir) && dir.to_str().is_some_and(plain)
            });
        if fits && checkout.join(CARGO_OK).is_file() {
            self.checkouts.insert(checkout.to_path_buf(), entries);
            self.changed = true;
        }
    }

    /// Drops the checkouts under `root` that are not in `seen` (Cargo removed them).
    pub(crate) fn retain_seen(&mut self, root: &Path, seen: &[PathBuf]) {
        let before = self.checkouts.len();
        self.checkouts
            .retain(|dir, _| !dir.starts_with(root) || seen.contains(dir));
        self.changed |= self.checkouts.len() != before;
    }

    /// Writes the index to `path` when it changed; a failure is only logged, the next process scans again.
    pub(crate) fn save(&self, path: &Path) {
        if !self.changed {
            return;
        }
        let mut text = format!("{HEADER}\n");
        for (checkout, entries) in &self.checkouts {
            text.push_str(&format!("checkout\t{}\n", checkout.display()));
            for (name, version, dir) in entries {
                text.push_str(&format!("package\t{name}\t{version}\t{}\n", dir.display()));
            }
        }
        let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
        else {
            return;
        };
        if let Err(e) = crate::cache::store_file(dir, name, text.as_bytes()) {
            debug!("checkout index not written: {e:#}");
        }
    }
}

/// A relative path that stays below where it is joined: no root, no `..`.
fn is_inside(dir: &Path) -> bool {
    dir.components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}
