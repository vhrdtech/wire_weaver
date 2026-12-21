//! The roles and types compared with their snapshots in `api_snapshots/` (docs/evolution/checking_every_commit.md).
//! `WW_API_SAVE=1 cargo test -p ww_chorus_api --test evolution` saves the current version's snapshot.

#[test]
fn api_evolution() {
    wire_weaver_evolution::Check::new(env!("CARGO_MANIFEST_DIR"))
        .require_current(true)
        .assert();
}
