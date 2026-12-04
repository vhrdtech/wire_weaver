//! `source_bundle!` on this crate (EVO-89): the embedded bytes against a walk of the same source, every definition
//! in-line.

use std::path::Path;
use ww_snapshots::ww_self::hash::api_hash;
use ww_snapshots::ww_self::{TypeLocationOwned, snapshot};

fn dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The bytes rustc embedded are those a walk of the same source makes outside a build, and the hash is theirs.
#[test]
fn embedded_bytes_are_the_source_walked() {
    let walked = wire_weaver_core::load_crate_inlined(dir(), None).unwrap();
    let walked = snapshot::encode(&walked).unwrap();
    assert_eq!(source_bundle_api::SOURCE_BUNDLE, walked.as_slice());
    assert_eq!(
        source_bundle_api::SOURCE_API_HASH,
        api_hash(source_bundle_api::SOURCE_BUNDLE)
    );
}

/// The bundle names the crates the snapshot names, and has every definition in-line: exact_units' `Millis` too.
#[test]
fn every_definition_is_in_line() {
    let bundle = snapshot::decode(source_bundle_api::SOURCE_BUNDLE).unwrap();
    let own = wire_weaver_core::load_crate(dir()).unwrap();
    assert_eq!(bundle.ext_crates, own.ext_crates);
    assert!(
        own.ext_crates.iter().any(|v| v.crate_id == "exact_units"),
        "{:?}",
        own.ext_crates
    );
    let skipped = |types: &[TypeLocationOwned]| {
        types
            .iter()
            .filter(|t| !matches!(t, TypeLocationOwned::InLine { .. }))
            .count()
    };
    assert!(
        skipped(&own.types) > 0,
        "the snapshot leaves exact_units' definitions out"
    );
    assert_eq!(skipped(&bundle.types), 0);
}
