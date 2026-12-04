//! `snapshot_set!` (EVO-90): what rustc embedded against the files of the workspace's lock.

use std::path::PathBuf;
use ww_snapshots::Set;
use ww_snapshots::build::{locked_crate_dirs, set_files};
use ww_snapshots::cargo::CargoSources;

// --8<-- [start:embed]
static SNAPSHOTS: Set = ww_api::snapshot_set!();
// --8<-- [end:embed]

/// The set holds every snapshot and superseded definition of the crates in the lock, read outside a build from the
/// same lock: the workspace's own crates (ww_global) and git ones (exact_units).
#[test]
fn the_set_is_the_lock_s_snapshots() {
    let mut sources = CargoSources::default();
    sources.entry_dir = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    let (_, dirs) = locked_crate_dirs(&mut sources, None).unwrap();
    let files = set_files(&dirs).unwrap();
    let names = |files: &[ww_snapshots::build::SetFile]| -> Vec<String> {
        files.iter().map(|f| f.name.clone()).collect()
    };
    let embedded: Vec<String> = SNAPSHOTS.file_names().map(str::to_owned).collect();
    assert_eq!(embedded, names(&files.snapshots));
    let superseded: Vec<String> = SNAPSHOTS
        .superseded_file_names()
        .map(str::to_owned)
        .collect();
    assert_eq!(superseded, names(&files.superseded));
    for crate_id in ["ww_global", "exact_units"] {
        assert!(
            SNAPSHOTS.versions().any(|v| v.crate_id == crate_id),
            "{crate_id}: {embedded:?}"
        );
    }
}

/// Every embedded snapshot decodes, and is the crate version its name says.
#[test]
fn every_snapshot_decodes() {
    for version in SNAPSHOTS.versions() {
        let bundle = SNAPSHOTS.get(&version).unwrap();
        assert_eq!(bundle.ext_crates[0], version);
    }
}
