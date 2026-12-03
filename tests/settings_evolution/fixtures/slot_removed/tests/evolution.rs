//! This version against the released one's snapshot, as `tests/settings_evolution` checks it: it fails, as no version bump fixes a broken settings slot.

#[test]
fn api_evolution() {
    let snapshots = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../settings_evolution_api/api_snapshots");
    let outcome = wire_weaver_evolution::Check::new(env!("CARGO_MANIFEST_DIR"))
        .snapshots_dir(snapshots)
        .run()
        .expect("loads");
    assert!(outcome.verdict().is_err(), "{outcome}");
}
