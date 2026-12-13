//! The API compared with its snapshots in `api_snapshots/`: fails when the snapshot of the current version is missing
//! or differs from the source. `WW_API_SAVE=1 cargo test -p array_vec_api --test evolution` saves it again.

#[test]
fn api_evolution() {
    wire_weaver_evolution::Check::new(env!("CARGO_MANIFEST_DIR"))
        .require_current(true)
        .assert();
}
