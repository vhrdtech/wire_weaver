//! Writing a [Set](crate::Set) at build time, for a binary or extension module that embeds the snapshots of the crates its
//! workspace uses (`ww`, the Python wheel): a device's skipped definitions then resolve with nothing on disk and no
//! network. A build script calls [workspace_set]; the crate includes the written file into a `static` and registers
//! it at start:
//!
//! ```text
//! // build.rs
//! ww_snapshots::build::workspace_set("stdlib_set.rs").unwrap_or_else(|e| panic!("{e:#}"));
//! // lib.rs
//! static STDLIB: ww_snapshots::Set = include!(concat!(env!("OUT_DIR"), "/stdlib_set.rs"));
//! ww_snapshots::embed(&STDLIB);
//! ```
//!
//! The RON of every snapshot is read and checked here ([crate::file]), the binary gets the shrink_wrap bytes only; a
//! superseded definition is checked ([crate::cache]) and embedded as it is. A file that fails its check fails the
//! build and is named. `cargo:rerun-if-changed` is printed for the lock and every `api_snapshots/` used.

use crate::cache;
use crate::cargo::CargoSources;
use crate::dir::Dir;
use crate::file;
use crate::limits::SIBLING_DIRS_MAX;
use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use ww_version::FullVersionOwned;

/// What [write_set] wrote.
#[derive(Debug, Default)]
pub struct Written {
    /// The crate versions embedded, in order.
    pub snapshots: Vec<FullVersionOwned>,
    /// Superseded definitions embedded.
    pub superseded: usize,
    /// The `.rs` file holding the `Set::new(..)` expression.
    pub path: PathBuf,
}

/// Every crate the `Cargo.lock` above `CARGO_MANIFEST_DIR` lists, that Cargo has on this machine and whose directory
/// has an `api_snapshots/`, written as a [Set](crate::Set) to `OUT_DIR/<file_name>`. Called from a build script.
pub fn workspace_set(file_name: &str) -> Result<Written> {
    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").context("CARGO_MANIFEST_DIR is not set")?,
    );
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").context("OUT_DIR is not set")?);
    let mut sources = CargoSources::default();
    sources.entry_dir = Some(manifest_dir);
    println!("cargo:rerun-if-changed={}", sources.lock_path()?.display());
    let mut packages = sources.locked_package_dirs()?;
    packages.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let mut crate_dirs: Vec<PathBuf> = packages
        .into_iter()
        .map(|(_, _, dir)| dir)
        .filter(|dir| Dir::of_crate(dir).exists())
        .collect();
    crate_dirs.dedup();
    write_set(&out_dir, file_name, &crate_dirs)
}

/// What a [Set](crate::Set) embeds from the `api_snapshots/` of some crates, read and checked: [set_files].
#[derive(Debug, Default)]
pub struct SetFiles {
    /// Every snapshot, in order.
    pub snapshots: Vec<SetFile>,
    /// Every superseded definition, in order; its name is the one computed from what was checked.
    pub superseded: Vec<SetFile>,
    /// The `api_snapshots/` and `superseded/` directories looked into.
    pub dirs: Vec<PathBuf>,
}

/// One file of a [SetFiles].
#[derive(Debug)]
pub struct SetFile {
    /// The name the [Set](crate::Set) knows it by.
    pub name: String,
    /// The bytes the set holds: a snapshot's shrink_wrap bytes, a superseded definition's file as it is.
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

/// The snapshots and superseded definitions in the `api_snapshots/` of every crate at `crate_dirs`, read and
/// checked. A version met twice is taken from the first directory, a superseded definition met twice once.
pub fn set_files(crate_dirs: &[PathBuf]) -> Result<SetFiles> {
    let mut files = SetFiles::default();
    let mut versions: Vec<FullVersionOwned> = vec![];
    let mut seen_superseded = HashSet::new();
    for crate_dir in crate_dirs {
        let dir = Dir::of_crate(crate_dir);
        files.dirs.push(dir.path().to_path_buf());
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
        let superseded_dir = dir.superseded_dir();
        if superseded_dir.is_dir() {
            files.dirs.push(superseded_dir);
        }
        for path in dir.superseded_files()? {
            let bytes = fs::read(&path).with_context(|| path.display().to_string())?;
            let given = path
                .file_name()
                .and_then(|n| n.to_str())
                .context("file name")?;
            let name = cache::check_superseded(given, &bytes)
                .with_context(|| path.display().to_string())?;
            if seen_superseded.insert(name.clone()) {
                files.superseded.push(SetFile { name, bytes, path });
            }
        }
    }
    Ok(files)
}

/// The snapshots and superseded definitions in the `api_snapshots/` of every crate at `crate_dirs` ([set_files]),
/// as a [Set](crate::Set) in `out_dir/file_name` with its `.bin` and `.ww` files next to it.
pub fn write_set(out_dir: &Path, file_name: &str, crate_dirs: &[PathBuf]) -> Result<Written> {
    fs::create_dir_all(out_dir).with_context(|| out_dir.display().to_string())?;
    let files = set_files(crate_dirs)?;
    for dir in &files.dirs {
        println!("cargo:rerun-if-changed={}", dir.display());
    }
    let mut written = Written {
        path: out_dir.join(file_name),
        superseded: files.superseded.len(),
        ..Written::default()
    };
    let mut snapshots = String::new();
    for snapshot in &files.snapshots {
        let bin = out_dir.join(format!("{}.bin", snapshot.name));
        fs::write(&bin, &snapshot.bytes).with_context(|| bin.display().to_string())?;
        writeln!(
            snapshots,
            "        ({:?}, include_bytes!({:?})),",
            snapshot.name,
            bin.display()
        )?;
        written
            .snapshots
            .extend(file::parse_file_name(&snapshot.name));
    }
    let mut superseded = String::new();
    for definition in &files.superseded {
        let copy = out_dir.join(&definition.name);
        fs::write(&copy, &definition.bytes).with_context(|| copy.display().to_string())?;
        writeln!(
            superseded,
            "        ({:?}, include_bytes!({:?})),",
            definition.name,
            copy.display()
        )?;
    }
    let text = format!(
        "ww_snapshots::Set::new(\n    &[\n{snapshots}    ],\n    &[\n{superseded}    ],\n)\n"
    );
    fs::write(&written.path, text).with_context(|| written.path.display().to_string())?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ww_global's own snapshots, as `ww` embeds them: every version, its superseded definitions, the files next to
    /// the written expression.
    #[test]
    fn a_crates_snapshots_become_a_set() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let out = std::env::temp_dir().join(format!("ww_snapshots_build_{}", std::process::id()));
        let _ = fs::remove_dir_all(&out);
        let written = write_set(
            &out,
            "set.rs",
            &[root.join("ww_global"), root.join("ww_global")],
        )
        .unwrap();
        let dir = Dir::of_crate(&root.join("ww_global"));
        assert_eq!(written.snapshots.len(), dir.versions().unwrap().len());
        assert_eq!(written.superseded, dir.superseded_files().unwrap().len());
        let text = fs::read_to_string(&written.path).unwrap();
        assert!(text.starts_with("ww_snapshots::Set::new(\n"), "{text}");
        for version in &written.snapshots {
            let name = file::file_name(version);
            assert!(
                text.contains(&format!("({name:?}, include_bytes!(")),
                "{text}"
            );
            assert!(out.join(format!("{name}.bin")).is_file());
        }
        fs::remove_dir_all(&out).unwrap();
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
