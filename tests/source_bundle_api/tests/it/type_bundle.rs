//! `type_bundle!` on this crate (EVO-114): the bytes of one type, which read and write its values alone.

use source_bundle_api::settings::TextOwned;
use source_bundle_api::{LEVEL_MODEL, Level, SOURCE_BUNDLE, TEXT_MODEL};
use ww_api::prelude::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned};
use ww_json::Codec;
use ww_snapshots::ww_self::{
    ApiBundleOwned, FieldsOwned, TypeLocationOwned, TypeOwned, ValueOwned, snapshot,
};

fn text_model() -> ApiBundleOwned {
    snapshot::decode(TEXT_MODEL).expect("a bundle")
}

/// The bytes rustc embedded are those a walk of the same source makes outside a build.
#[test]
fn embedded_bytes_are_the_type_walked() {
    let walked = wire_weaver_core::load_type_inlined(super::dir(), "settings::Text").unwrap();
    assert_eq!(TEXT_MODEL, snapshot::encode(&walked).unwrap().as_slice());
}

/// Only what the type reaches is in, all in-line: not `Sample`, and for `Level` no other crate either.
#[test]
fn only_what_the_type_reaches_is_in() {
    let text = text_model();
    let names: Vec<&str> = text
        .types
        .iter()
        .map(|location| match location {
            TypeLocationOwned::InLine {
                ty: TypeOwned::Struct(s),
                ..
            } => s.ident.as_str(),
            TypeLocationOwned::InLine {
                ty: TypeOwned::Enum(e),
                ..
            } => e.ident.as_str(),
            other => panic!("not in-line: {other:?}"),
        })
        .collect();
    assert!(
        names.contains(&"Text") && names.contains(&"Level"),
        "{names:?}"
    );
    assert!(!names.contains(&"Sample"), "{names:?}");
    assert!(text.ext_crates.iter().any(|c| c.crate_id == "exact_units"));
    assert_eq!((text.detail.is_none(), text.traits.len()), (true, 0));
    assert_eq!(Some(source_bundle_api::SOURCE_WIRE), Some(text.wire));

    let level = snapshot::decode(LEVEL_MODEL).unwrap();
    assert_eq!((level.types.len(), level.ext_crates.len()), (1, 1));
}

/// The type is found by its name, with its docs; a bundle of a whole crate describes none.
#[test]
fn the_described_type_is_found() {
    let text = text_model();
    assert_eq!(text.root.trait_name, "settings::Text");
    let Some((_, TypeOwned::Struct(def))) = text.described_type() else {
        panic!("{:?}", text.described_type());
    };
    assert_eq!(def.docs, ["How samples are written as text."]);
    let FieldsOwned::Named(fields) = &def.fields else {
        panic!("{:?}", def.fields);
    };
    assert_eq!(fields[0].docs, ["Between two values."]);

    let level = snapshot::decode(LEVEL_MODEL).unwrap();
    assert!(matches!(level.described_type(), Some((_, TypeOwned::Enum(e))) if e.ident == "Level"));
    assert_eq!(
        snapshot::decode(SOURCE_BUNDLE).unwrap().described_type(),
        None
    );
}

/// A value goes to JSON and back through the model alone, to the bytes the crate's own type reads and writes.
#[test]
fn values_go_through_json_with_the_model_alone() {
    let mut bundle = text_model();
    // as for any bundle from outside: `Millis<u32>` is an instance of exact_units' generic quantity
    ww_snapshots::ww_self::generics::prepare(&mut bundle).expect("a sound bundle");
    let (ty, _) = bundle.described_type().expect("the type");
    let value = TextOwned {
        separator: ";".into(),
        every: ww_si::Millis::new(250),
        without: vec![Level::High],
    };
    let bytes = value.to_ww_bytes_owned().expect("bytes");
    let read = ValueOwned::des_shrink_wrap_dyn(&bytes, &ty, &bundle).expect("a value");
    let codec = Codec::new(&bundle);
    let json = codec.to_json(&read, &ty).expect("JSON");
    assert_eq!(json["separator"], ";");
    let back = codec.from_json(&json, &ty).expect("a value of it");
    let bytes = back.ser_shrink_wrap_dyn(&ty, &bundle).expect("bytes");
    assert_eq!(
        TextOwned::from_ww_bytes_owned(&bytes).expect("the type"),
        value
    );
}
