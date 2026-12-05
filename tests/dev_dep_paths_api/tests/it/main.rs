//! The library of `dev_dep_paths_api`, built as this test's dependency without its dev-dependencies, states the
//! declared wire line through `ww_api`'s `ww_version`.

use ww_version::WireVersion;

/// `SOURCE_WIRE` and `WIRE` are the line the crate's `Cargo.toml` declares.
#[test]
fn macros_name_ww_version_through_ww_api() {
    assert_eq!(dev_dep_paths_api::SOURCE_WIRE, Some(WireVersion::new(1, 0)));
    assert_eq!(dev_dep_paths_api::WIRE, WireVersion::new(1, 0));
}
