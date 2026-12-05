//! `SOURCE_WIRE` of `source_bundle!` and `wire_version!()` on a crate on `w1.2` (EVO-91): the line its `Cargo.toml`
//! declares.

use std::path::Path;
use ww_api::ww_version::WireVersion;

/// The constant is the declared line, the one the evolution check reads from the same `Cargo.toml`.
#[test]
fn source_wire_is_the_declared_line() {
    assert_eq!(source_wire_api::SOURCE_WIRE, Some(WireVersion::new(1, 2)));
    let walked = wire_weaver_core::load_crate(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    assert_eq!(walked.wire, source_wire_api::SOURCE_WIRE);
}

/// `wire_version!()` reads the same line from the package's `Cargo.toml`, for a crate without `source_bundle!()`.
#[test]
fn wire_version_is_the_declared_line() {
    // --8<-- [start:wire_version]
    // the line `[package.metadata.wire_weaver] wire` in this package's Cargo.toml declares
    const WIRE: WireVersion = ww_api::wire_version!();
    // --8<-- [end:wire_version]
    assert_eq!(WIRE, WireVersion::new(1, 2));
    assert_eq!(Some(WIRE), source_wire_api::SOURCE_WIRE);
}
