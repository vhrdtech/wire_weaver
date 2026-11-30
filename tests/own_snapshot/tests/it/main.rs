//! `own_snapshot!` on `own_snapshot_api` (EVO-86): the embedded bytes and hash against the saved file.

use std::path::Path;
use ww_snapshots::ww_self::hash::api_hash;
use ww_snapshots::ww_version::WireVersion;
use ww_snapshots::{SNAPSHOTS_DIR, file};

/// The saved snapshot of `own_snapshot_api`'s current version, as `ww_snapshots` reads and encodes it.
fn saved() -> file::Snapshot {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../own_snapshot_api");
    file::read(&dir.join(SNAPSHOTS_DIR).join("own_snapshot_api_0_1_0.ron")).unwrap()
}

#[test]
fn embedded_bytes_are_the_saved_snapshots() {
    let saved = saved();
    assert_eq!(own_snapshot_api::SNAPSHOT_BUNDLE, saved.bytes.as_slice());
    assert_eq!(own_snapshot_api::SNAPSHOT_API_HASH, api_hash(&saved.bytes));
}

#[test]
fn embedded_bundle_names_the_crate_on_the_design_line() {
    let bundle = saved().bundle;
    let own = bundle.crate_version(0).unwrap();
    assert_eq!(own.crate_id, "own_snapshot_api");
    assert_eq!(file::triplet(&own.version), "0.1.0");
    assert_eq!(bundle.wire, Some(WireVersion::new(0, 0)));
    // `Millis` (ww_si re-exports it) is exact_units': named by crate and version, its definitions not copied in
    assert!(
        bundle
            .ext_crates
            .iter()
            .skip(1)
            .any(|v| v.crate_id == "exact_units"),
        "{:?}",
        bundle.ext_crates
    );
}
