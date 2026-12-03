//! The released settings group matches its snapshot in `api_snapshots/`. `WW_API_SAVE=1 cargo test -p
//! settings_evolution_api --test evolution` saves it again after a change.

#[test]
fn api_evolution() {
    wire_weaver_evolution::Check::new(env!("CARGO_MANIFEST_DIR"))
        .require_current(true)
        .assert();
}
