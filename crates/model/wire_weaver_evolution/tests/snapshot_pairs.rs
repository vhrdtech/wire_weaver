//! Every saved snapshot of `ww_tap`, `ww_client_server`, `ww_timebase` and the ww_base crates
//! (from the checkout `Cargo.lock` pins), checked against the snapshot of the version before it, as `ww api check <snapshot>` does: both the crate and
//! the wire version must be bumped enough (EVO-27). A wrong wire version on an older snapshot, or a released
//! snapshot that changed, shows here, not only when someone runs the check by hand.

use std::path::{Path, PathBuf};
use wire_weaver_evolution::snapshot_files::SNAPSHOTS_DIR;
use wire_weaver_evolution::{Check, Outcome};

/// The crate directories `just save-snapshots` saves snapshots of, then the ww_base crates with snapshots.
fn snapshot_crates(root: &Path) -> Vec<PathBuf> {
    let mut crates = vec![
        root.join("crates/protocol/ww_tap"),
        root.join("crates/protocol/ww_client_server"),
        root.join("crates/protocol/ww_timebase"),
    ];
    let mut sources = ww_snapshots::cargo::CargoSources::default();
    sources.entry_dir = Some(root.to_path_buf());
    for name in [
        "ww_date_time",
        "ww_error",
        "ww_global",
        "ww_keyed",
        "ww_numeric",
        "ww_si",
        "ww_version",
    ] {
        crates.push(sources.locked_package_dir(name).unwrap());
    }
    crates
}

#[test]
fn every_snapshot_is_bumped_enough_from_the_one_before() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut pairs = 0;
    let mut failures = vec![];
    for crate_dir in snapshot_crates(&root) {
        let mut files: Vec<PathBuf> = std::fs::read_dir(crate_dir.join(SNAPSHOTS_DIR))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "ron"))
            .collect();
        files.sort();
        for file in files {
            let outcome = Check::new(&file).run().unwrap_or_else(|e| panic!("{e}"));
            if matches!(outcome, Outcome::Compared(_)) {
                pairs += 1;
            }
            if let Err(e) = outcome.verdict() {
                failures.push(format!("{outcome}\n{e}"));
            }
        }
    }
    assert!(pairs >= 3, "only {pairs} snapshot pairs found");
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

/// Set to anything but empty or `0` to write the index of every `api_snapshots/` of the repository first.
const UPDATE_INDEXES_ENV: &str = "WW_UPDATE_INDEXES";

/// Every `api_snapshots/` directory of the repository, outside `target/` and hidden directories, sorted.
fn snapshot_dirs(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !path.is_dir() || name.starts_with('.') || ["target", "site"].contains(&name.as_str()) {
            continue;
        }
        if name == SNAPSHOTS_DIR {
            found.push(path);
        } else if depth < 4 {
            snapshot_dirs(&path, depth + 1, found);
        }
    }
    found.sort();
}

/// EVO-98: every `api_snapshots/` of this repository has an index that matches it, so codegen that reads one of them
/// sees a snapshot added there. `ww api save` keeps a crate's current; `WW_UPDATE_INDEXES=1` writes them all, for a
/// fixture changed by other means.
#[test]
fn every_snapshot_directory_has_a_current_index() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut dirs = vec![];
    snapshot_dirs(&root, 0, &mut dirs);
    assert!(dirs.len() >= 10, "only {} api_snapshots/ found", dirs.len());
    if std::env::var(UPDATE_INDEXES_ENV).is_ok_and(|v| !v.is_empty() && v != "0") {
        for dir in &dirs {
            ww_snapshots::index::write(dir).unwrap();
        }
    }
    let mut failures = vec![];
    for dir in &dirs {
        if !dir.join(ww_snapshots::index::INDEX_FILE).is_file() {
            failures.push(format!("{}: no index", dir.display()));
        } else if let Some(mismatch) = ww_snapshots::index::check(dir).unwrap() {
            failures.push(format!("{}: {mismatch}", dir.display()));
        }
    }
    assert!(
        failures.is_empty(),
        "run `ww api save` in the crate, or `{UPDATE_INDEXES_ENV}=1 cargo nextest run -p wire_weaver_evolution \
         every_snapshot_directory_has_a_current_index`:\n{}",
        failures.join("\n")
    );
}
