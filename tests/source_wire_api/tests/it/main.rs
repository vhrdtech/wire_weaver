//! `SOURCE_WIRE` of `source_bundle!` on a crate on `w1.2` (EVO-91): the line its `Cargo.toml` declares.

use std::path::Path;
use ww_api::ww_version::WireVersion;

/// The constant is the declared line, the one the evolution check reads from the same `Cargo.toml`.
#[test]
fn source_wire_is_the_declared_line() {
    assert_eq!(source_wire_api::SOURCE_WIRE, Some(WireVersion::new(1, 2)));
    let walked = wire_weaver_core::load_crate(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    assert_eq!(walked.wire, source_wire_api::SOURCE_WIRE);
}
