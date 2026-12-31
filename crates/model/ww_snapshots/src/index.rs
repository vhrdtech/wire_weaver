//! The index of an `api_snapshots/` directory (EVO-98): every file in it with its SHA-256, in `index.toml`.
//!
//! `ww api save` writes it. Codegen includes it with `include_bytes!` for every directory it walked, so a snapshot
//! added through the saver changes the index and rebuilds the crates that read the directory, also when codegen
//! found no file there before. `ww api check` fails when the index doesn't match the directory: a file copied in by
//! hand. A directory without an index (another repository's checkout, saved before the index existed) is no error;
//! only the files codegen read from it are tracked.
//!
//! No reader of snapshots or bundles looks at the file: they take `*.ron`, `*.removed`, `superseded/*.ww`,
//! `superseded/*.leftout` and `bundles/*.swb` only.

use crate::limits::{
    INDEX_DEPTH_MAX, INDEX_FILE_BYTES_MAX, INDEX_FILES_MAX, SNAPSHOT_FILE_BYTES_MAX,
};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use ww_self::snapshot::sha256_hex;

/// The index's file name, at the top of an `api_snapshots/` directory.
pub const INDEX_FILE: &str = "index.toml";

/// The format of the index this crate reads and writes.
pub const INDEX_FORMAT: u32 = 1;

/// The comment at the top of the file.
const HEADER: &str = "\
# The files of this api_snapshots/ directory with their SHA-256, written by `ww api save`.
# Codegen includes this file, so a snapshot added here rebuilds the crates that read the directory.
# `ww api check` fails when it doesn't match the files: run `ww api save` again rather than editing it.
";

/// Files by their path in the directory (`/` between parts), with the lower case hex SHA-256 of their bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Index {
    files: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexFile {
    index_format: u32,
    #[serde(default)]
    files: BTreeMap<String, String>,
}

impl Index {
    /// The index of what `dir` holds now: every file in it and its subdirectories but the index itself and names
    /// starting with a dot. Empty when `dir` doesn't exist.
    pub fn of_dir(dir: &Path) -> Result<Index> {
        let mut index = Index::default();
        match fs::metadata(dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(index),
            Err(e) => return Err(e).with_context(|| dir.display().to_string()),
            Ok(_) => {}
        }
        index.add_dir(dir, "", 0)?;
        Ok(index)
    }

    fn add_dir(&mut self, dir: &Path, prefix: &str, depth: usize) -> Result<()> {
        if depth > INDEX_DEPTH_MAX {
            bail!(
                "{}: deeper than {INDEX_DEPTH_MAX} directories, refused",
                dir.display()
            );
        }
        for entry in fs::read_dir(dir).with_context(|| dir.display().to_string())? {
            let entry = entry.with_context(|| dir.display().to_string())?;
            let path = entry.path();
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                bail!("{}: not a UTF-8 name, refused", path.display());
            };
            if name.starts_with('.') || (depth == 0 && name == INDEX_FILE) {
                continue;
            }
            if !is_plain_name(&name) {
                bail!("{}: a name an index can't hold, refused", path.display());
            }
            let meta = fs::metadata(&path).with_context(|| path.display().to_string())?;
            let relative = format!("{prefix}{name}");
            if meta.is_dir() {
                self.add_dir(&path, &format!("{relative}/"), depth + 1)?;
                continue;
            }
            if self.files.len() >= INDEX_FILES_MAX {
                bail!(
                    "{}: more than {INDEX_FILES_MAX} files, refused",
                    dir.display()
                );
            }
            if meta.len() > SNAPSHOT_FILE_BYTES_MAX {
                bail!(
                    "{}: {} bytes, more than a snapshot file can be ({SNAPSHOT_FILE_BYTES_MAX}), refused",
                    path.display(),
                    meta.len()
                );
            }
            let bytes = fs::read(&path).with_context(|| path.display().to_string())?;
            self.files.insert(relative, sha256_hex(&bytes));
        }
        Ok(())
    }

    /// The index file in `dir`, `Ok(None)` when there is none.
    pub fn read(dir: &Path) -> Result<Option<Index>> {
        let path = dir.join(INDEX_FILE);
        let meta = match fs::metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| path.display().to_string()),
        };
        if meta.len() > INDEX_FILE_BYTES_MAX {
            bail!(
                "{}: {} bytes, more than an index can be ({INDEX_FILE_BYTES_MAX}), refused",
                path.display(),
                meta.len()
            );
        }
        let text = fs::read_to_string(&path).with_context(|| path.display().to_string())?;
        let file: IndexFile = toml::from_str(&text).with_context(|| path.display().to_string())?;
        if file.index_format != INDEX_FORMAT {
            bail!(
                "{}: index format {}, this tool reads {INDEX_FORMAT}: run `ww api save` again",
                path.display(),
                file.index_format
            );
        }
        if file.files.len() > INDEX_FILES_MAX {
            bail!(
                "{}: more than {INDEX_FILES_MAX} files, refused",
                path.display()
            );
        }
        Ok(Some(Index { files: file.files }))
    }

    /// The text of the index file. File names are plain ([of_dir](Self::of_dir) refuses others), so they need no
    /// escaping.
    pub fn render(&self) -> String {
        let mut text = format!("{HEADER}index_format = {INDEX_FORMAT}\n\n[files]\n");
        for (name, hash) in &self.files {
            text.push_str(&format!("\"{name}\" = \"{hash}\"\n"));
        }
        text
    }

    /// The paths in the directory, sorted.
    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    /// How `self`, as recorded in the index file, differs from `actual`, the directory's [Index::of_dir]; `None`
    /// when they are the same.
    pub fn compare(&self, actual: &Index) -> Option<Mismatch> {
        let mut mismatch = Mismatch::default();
        for (name, hash) in &actual.files {
            match self.files.get(name) {
                None => mismatch.unlisted.push(name.clone()),
                Some(listed) if listed != hash => mismatch.changed.push(name.clone()),
                Some(_) => {}
            }
        }
        for name in self.files.keys() {
            if !actual.files.contains_key(name) {
                mismatch.missing.push(name.clone());
            }
        }
        (!mismatch.is_empty()).then_some(mismatch)
    }
}

/// A name an index holds as written: ASCII letters, digits and `_.-@+`, what snapshot, superseded and bundle file
/// names use.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-@+".contains(&b))
}

/// Where an index file and its directory differ.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mismatch {
    /// Files in the directory the index doesn't list.
    pub unlisted: Vec<String>,
    /// Files the index lists that the directory doesn't have.
    pub missing: Vec<String>,
    /// Files whose bytes differ from the hash the index lists.
    pub changed: Vec<String>,
}

impl Mismatch {
    fn is_empty(&self) -> bool {
        self.unlisted.is_empty() && self.missing.is_empty() && self.changed.is_empty()
    }
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = vec![];
        for (what, names) in [
            ("not listed", &self.unlisted),
            ("listed but missing", &self.missing),
            ("changed since listed", &self.changed),
        ] {
            if !names.is_empty() {
                parts.push(format!("{what}: {}", names.join(", ")));
            }
        }
        write!(f, "{}", parts.join("; "))
    }
}

/// Writes the index of `dir` when it differs from the file there; `Ok(true)` when it wrote one. Nothing is written
/// when `dir` doesn't exist.
pub fn write(dir: &Path) -> Result<bool> {
    if !dir.is_dir() {
        return Ok(false);
    }
    let index = Index::of_dir(dir)?;
    let path = dir.join(INDEX_FILE);
    let text = index.render();
    if fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    fs::write(&path, text).with_context(|| path.display().to_string())?;
    Ok(true)
}

/// Writes the index of `dir` again when it keeps one, after a tool changed a file there; `Ok(true)` when it wrote
/// one. A directory without an index stays without: [write](fn@write) makes one.
pub fn refresh(dir: &Path) -> Result<bool> {
    if !dir.join(INDEX_FILE).is_file() {
        return Ok(false);
    }
    write(dir)
}

/// How the index of `dir` differs from the directory, `Ok(None)` when it matches or there is no index.
pub fn check(dir: &Path) -> Result<Option<Mismatch>> {
    let Some(recorded) = Index::read(dir)? else {
        return Ok(None);
    };
    Ok(recorded.compare(&Index::of_dir(dir)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("ww_snapshots_index_tests")
            .join(format!("{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("superseded")).unwrap();
        fs::write(dir.join("a_0_1_0.ron"), "one").unwrap();
        fs::write(dir.join("superseded").join("type.a_0_1_0.X.00.ww"), "two").unwrap();
        dir
    }

    #[test]
    fn a_written_index_reads_back_and_matches() {
        let dir = scratch("round_trip");
        assert!(write(&dir).unwrap());
        assert!(
            !write(&dir).unwrap(),
            "an index that is current is not written again"
        );
        let read = Index::read(&dir).unwrap().unwrap();
        assert_eq!(read, Index::of_dir(&dir).unwrap());
        assert_eq!(
            read.files().collect::<Vec<_>>(),
            ["a_0_1_0.ron", "superseded/type.a_0_1_0.X.00.ww"]
        );
        assert_eq!(check(&dir).unwrap(), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_added_removed_or_changed_by_hand_is_a_mismatch() {
        let dir = scratch("mismatch");
        write(&dir).unwrap();
        fs::write(dir.join("a_0_2_0.ron"), "new").unwrap();
        fs::write(dir.join("a_0_1_0.ron"), "edited").unwrap();
        fs::remove_file(dir.join("superseded").join("type.a_0_1_0.X.00.ww")).unwrap();
        // hidden files are an editor's or a file manager's, never listed
        fs::write(dir.join(".a_0_1_0.ron.swp"), "x").unwrap();
        let mismatch = check(&dir).unwrap().expect("a mismatch");
        assert_eq!(mismatch.unlisted, ["a_0_2_0.ron"]);
        assert_eq!(mismatch.changed, ["a_0_1_0.ron"]);
        assert_eq!(mismatch.missing, ["superseded/type.a_0_1_0.X.00.ww"]);
        write(&dir).unwrap();
        assert_eq!(check(&dir).unwrap(), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_directory_without_an_index_is_no_error() {
        let dir = scratch("no_index");
        assert_eq!(Index::read(&dir).unwrap(), None);
        assert_eq!(check(&dir).unwrap(), None);
        assert!(!refresh(&dir).unwrap(), "a refresh makes no index");
        assert!(!dir.join(INDEX_FILE).exists());
        assert!(write(&dir).unwrap());
        fs::write(dir.join("a_0_2_0.ron"), "new").unwrap();
        assert!(refresh(&dir).unwrap(), "a refresh keeps an index current");
        assert_eq!(check(&dir).unwrap(), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_index_of_another_format_names_the_fix() {
        let dir = scratch("format");
        fs::write(dir.join(INDEX_FILE), "index_format = 99\n").unwrap();
        let e = format!("{:#}", Index::read(&dir).unwrap_err());
        assert!(e.contains("run `ww api save` again"), "{e}");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The index is no snapshot, superseded definition or bundle to any reader of the directory.
    #[test]
    fn readers_of_the_directory_skip_the_index() {
        let dir = scratch("readers");
        write(&dir).unwrap();
        let snapshots = crate::Dir::new(&dir);
        let files = snapshots.files().unwrap();
        assert_eq!(files.len(), 1, "{files:?}");
        assert!(files[0].1.ends_with("a_0_1_0.ron"));
        assert_eq!(snapshots.superseded_files().unwrap().len(), 1);
        assert_eq!(
            crate::bundles::files(&snapshots.bundles_dir()).unwrap(),
            Vec::<PathBuf>::new()
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
