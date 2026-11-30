//! The current source compared with its saved snapshot: on w0 differences against an earlier version are information,
//! but the snapshot of the current version must match the source. `WW_API_SAVE=1 cargo test -p own_snapshot_api
//! --test evolution` saves it again.

#[test]
fn api_evolution() {
    wire_weaver_evolution::Check::new(env!("CARGO_MANIFEST_DIR"))
        .require_current(true)
        .strict(true)
        .assert();
}
