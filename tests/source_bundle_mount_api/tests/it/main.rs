//! `source_bundle!` on an API with a mount slot (EVO-93): the embedded bundle decodes with nothing else at hand.

use std::path::Path;
use ww_snapshots::ww_self::{TypeLocationOwned, TypeOwned, snapshot};

/// Every definition is in-line, `MountPresence` and the `FullVersion` it holds too, and the bytes are those a walk
/// of the same source makes outside a build.
#[test]
fn a_mount_slot_has_every_definition_in_line() {
    let bundle = snapshot::decode(source_bundle_mount_api::SOURCE_BUNDLE).unwrap();
    let in_line = |name: &str| {
        bundle.types.iter().any(|t| match t {
            TypeLocationOwned::InLine {
                ty: TypeOwned::Struct(s),
                ..
            } => s.ident == name,
            TypeLocationOwned::InLine {
                ty: TypeOwned::Enum(e),
                ..
            } => e.ident == name,
            _ => false,
        })
    };
    assert!(
        bundle
            .types
            .iter()
            .all(|t| matches!(t, TypeLocationOwned::InLine { .. })),
        "{:#?}",
        bundle.types
    );
    assert!(in_line("MountPresence"));
    assert!(in_line("FullVersion"));
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let walked = wire_weaver_core::load_crate_inlined(dir, None).unwrap();
    assert_eq!(
        source_bundle_mount_api::SOURCE_BUNDLE,
        snapshot::encode(&walked).unwrap().as_slice()
    );
}
