//! The API and its settings groups compared with the snapshots in `api_snapshots/`
//! (docs/evolution/rules_settings.md): fails when the snapshot of the current version is missing or differs from the
//! source, and when a group changed against an earlier one by a rule of stored settings. `WW_API_SAVE=1 cargo test -p
//! settings_api --test evolution` saves the current version's snapshot.

#[test]
fn api_evolution() {
    wire_weaver_evolution::Check::new(env!("CARGO_MANIFEST_DIR"))
        .require_current(true)
        .assert();
}
