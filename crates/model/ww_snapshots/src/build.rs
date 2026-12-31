//! The files of a [Set](crate::Set) a binary or extension module embeds when it compiles, with the snapshots of the
//! crates its build uses (`ww`, the Python wheel): a device's skipped definitions then resolve with nothing on disk
//! and no network. `ww_api::snapshot_set!()` reads them in rustc, which knows the `Cargo.lock` of the build; a build
//! script does not, and reading a lock there fails ([crate::rustc::LeavesBuildScript]).
//!
//! The RON of every snapshot is read and checked here ([crate::file]), the binary gets the shrink_wrap bytes only; a
//! superseded definition is checked ([crate::cache]) and a device bundle against its name ([crate::bundles]), each
//! embedded as it is. A file that fails its check fails the
//! compile and is named.

use crate::bundles;
use crate::cache::SupersededFile;
use crate::cargo::CargoSources;
use crate::dir::Dir;
use crate::file;
use crate::limits::SIBLING_DIRS_MAX;
use crate::set::left_out_name;
use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use ww_self::definition_cache;
use ww_version::FullVersionOwned;

/// What a [Set](crate::Set) embeds from the `api_snapshots/` of some crates, read and checked: [set_files].
#[derive(Debug, Default)]
pub struct SetFiles {
    /// Every snapshot, in order.
    pub snapshots: Vec<SetFile>,
    /// Every superseded definition, in order, and before it the record of what it leaves out (EVO-111) when it has
    /// one; names are computed from what was checked.
    pub superseded: Vec<SetFile>,
    /// Every device bundle (`bundles/*.swb`), checked against its name, each hash once.
    pub bundles: Vec<SetFile>,
}

/// One file of a [SetFiles].
#[derive(Debug)]
pub struct SetFile {
    /// The name the [Set](crate::Set) knows it by.
    pub name: String,
    /// The bytes the set holds: a snapshot's shrink_wrap bytes, a superseded definition's or a bundle's file as it is.
    pub bytes: Vec<u8>,
    /// The file read.
    pub path: PathBuf,
}

/// The directories of the crates the `Cargo.lock` of `sources` lists, that Cargo has on this machine and that have
/// an `api_snapshots/`, sorted by name and version, with the lock's path. With `siblings_of`, also every directory
/// next to that package's own (the other crates at the top of its repository) that has an `api_snapshots/`.
pub fn locked_crate_dirs(
    sources: &mut CargoSources,
    siblings_of: Option<&str>,
) -> Result<(PathBuf, Vec<PathBuf>)> {
    let lock = sources.lock_path()?;
    let mut packages = sources.locked_package_dirs()?;
    packages.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let mut crate_dirs: Vec<PathBuf> = packages
        .into_iter()
        .map(|(_, _, dir)| dir)
        .filter(|dir| Dir::of_crate(dir).exists())
        .collect();
    if let Some(anchor) = siblings_of {
        let anchor = sources.locked_package_dir(anchor)?;
        let top = anchor
            .parent()
            .with_context(|| format!("{}: no parent directory", anchor.display()))?;
        crate_dirs.extend(crates_with_snapshots(top)?);
    }
    crate_dirs.dedup();
    Ok((lock, crate_dirs))
}

/// The directories right below `top` that have an `api_snapshots/`, sorted by name.
fn crates_with_snapshots(top: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs = vec![];
    let entries = fs::read_dir(top).with_context(|| top.display().to_string())?;
    for entry in entries.take(SIBLING_DIRS_MAX) {
        let path = entry.with_context(|| top.display().to_string())?.path();
        if Dir::of_crate(&path).exists() {
            dirs.push(path);
        }
    }
    dirs.sort();
    Ok(dirs)
}

/// The snapshots, superseded definitions and device bundles in the `api_snapshots/` of every crate at `crate_dirs`,
/// read and checked. A version met twice is taken from the first directory, a superseded definition or a bundle met
/// twice once.
pub fn set_files(crate_dirs: &[PathBuf]) -> Result<SetFiles> {
    let mut files = SetFiles::default();
    let mut versions: Vec<FullVersionOwned> = vec![];
    let mut seen_superseded = HashSet::new();
    let mut seen_bundles = HashSet::new();
    for crate_dir in crate_dirs {
        let dir = Dir::of_crate(crate_dir);
        for (version, path) in dir.files()? {
            if versions.contains(&version) {
                continue;
            }
            let snapshot = file::read(&path)?;
            if snapshot.version() != &version {
                bail!(
                    "{}: a snapshot of {} {}",
                    path.display(),
                    snapshot.version().crate_id,
                    file::triplet(&snapshot.version().version)
                );
            }
            files.snapshots.push(SetFile {
                name: file::file_name(&version),
                bytes: snapshot.bytes,
                path,
            });
            versions.push(version);
        }
        for path in dir.superseded_files()? {
            let kept = SupersededFile::read(&path)?;
            if !seen_superseded.insert(kept.name.clone()) {
                continue;
            }
            if let Some((bytes, _)) = kept.left_out {
                files.superseded.push(SetFile {
                    name: left_out_name(&kept.name),
                    bytes,
                    path: definition_cache::left_out_path(&path),
                });
            }
            files.superseded.push(SetFile {
                name: kept.name,
                bytes: kept.bytes,
                path,
            });
        }
        for path in bundles::files(&dir.bundles_dir())? {
            let Some(bytes) = bundles::read(&path)? else {
                continue;
            };
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .context("file name")?
                .to_owned();
            if seen_bundles.insert(bundles::hash_of(&bytes)) {
                files.bundles.push(SetFile { name, bytes, path });
            }
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ww_global's own snapshots, as `ww` embeds them: every version once, its superseded definitions.
    #[test]
    fn a_crates_snapshots_become_set_files() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let files = set_files(&[root.join("ww_global"), root.join("ww_global")]).unwrap();
        let dir = Dir::of_crate(&root.join("ww_global"));
        assert_eq!(files.snapshots.len(), dir.versions().unwrap().len());
        let definitions = files.superseded.iter().filter(|f| f.name.ends_with(".ww"));
        assert_eq!(definitions.count(), dir.superseded_files().unwrap().len());
        for snapshot in &files.snapshots {
            let read = file::read(&snapshot.path).unwrap();
            assert_eq!(snapshot.name, file::file_name(read.version()));
            assert_eq!(snapshot.bytes, read.bytes);
        }
    }

    #[test]
    fn the_workspace_lock_places_its_crates() {
        let mut sources = CargoSources::default();
        sources.entry_dir = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        let dirs = sources.locked_package_dirs().unwrap();
        let of = |name: &str| {
            dirs.iter()
                .find(|(n, _, _)| n == name)
                .map(|(_, _, d)| d.clone())
        };
        assert!(of("ww_global").is_some_and(|d| Dir::of_crate(&d).exists()));
        assert!(of("exact_units").is_some_and(|d| Dir::of_crate(&d).exists()));
        assert!(of("semver").is_some_and(|d| d.join("Cargo.toml").is_file()));
    }
}
