//! The sizes of values that `ww_self::value_size` computes from the model of a type.

use std::path::Path;

use wire_weaver::prelude::UNib32;
use ww_numeric::{NumericAnyTypeOwned, NumericBaseType};
use ww_self::value_size::{each, is_fixed, max};
use ww_self::{ApiBundleOwned, ApiItemKindOwned, Length, TypeOwned};

fn number(base: NumericBaseType) -> TypeOwned {
    TypeOwned::NumericAny(NumericAnyTypeOwned::Base(base))
}

fn bundle() -> ApiBundleOwned {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/chorus_bus_api");
    wire_weaver_core::load(&path, None, false).unwrap()
}

#[test]
fn a_value_is_as_long_as_its_type_can_make_it() {
    let array = |len, ty| TypeOwned::Array {
        len: Length::Fixed(UNib32(len)),
        ty: Box::new(ty),
    };
    let limited = |max_len, ty| TypeOwned::MaxLen {
        max_len: Length::Fixed(UNib32(max_len)),
        ty: Box::new(ty),
    };
    let option = |ty| TypeOwned::Option {
        some_ty: Box::new(ty),
    };
    let cases = [
        (number(NumericBaseType::I16), Some(2)),
        // the bit, then the number at the next byte
        (option(number(NumericBaseType::U32)), Some(5)),
        (array(3, number(NumericBaseType::U16)), Some(6)),
        // 9 bits
        (array(9, TypeOwned::Bool), Some(2)),
        // 20 characters and their number in two nibbles
        (limited(20, TypeOwned::String), Some(21)),
        (
            TypeOwned::Tuple(vec![TypeOwned::Bool, number(NumericBaseType::U8)]),
            Some(2),
        ),
        (TypeOwned::String, None),
        (option(TypeOwned::String), None),
        (array(0, TypeOwned::String), Some(0)),
    ];
    let bundle = bundle();
    for (ty, expected) in cases {
        assert_eq!(max(&bundle, &ty).unwrap(), expected, "{ty:?}");
    }
    let huge = array(u32::MAX, array(u32::MAX, number(NumericBaseType::U8)));
    assert!(max(&bundle, &huge).is_err());
}

#[test]
fn values_of_one_size_fit_a_write_each() {
    let bundle = bundle();
    let each = |ty: &TypeOwned| each(&bundle, ty).unwrap();
    assert_eq!(each(&TypeOwned::Bool), Some(1));
    assert_eq!(each(&number(NumericBaseType::I16)), Some(2));
    assert_eq!(each(&number(NumericBaseType::UNib32)), None);
    assert_eq!(each(&TypeOwned::String), None);
}

#[test]
fn sized_structs_and_enums_fit_a_write_each() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/conformance_api");
    let mut bundle = wire_weaver_core::load(&path, Some("Conformance".into()), false).unwrap();
    ww_self::generics::prepare(&mut bundle).unwrap();
    let size = |name: &str| {
        let item = bundle.root.items.iter().find(|item| item.ident == name);
        let ApiItemKindOwned::Property { ty, .. } = &item.unwrap().kind else {
            panic!("{name} is not a property");
        };
        each(&bundle, ty).unwrap()
    };
    // two i16 and a bool
    assert_eq!(size("sized"), Some(5));
    // a u8 discriminant, and a u16 in every variant
    assert_eq!(size("command"), Some(3));
    // a bool and a nibble in the first byte, then a u64 and an f32
    assert_eq!(size("plain_sized"), Some(13));
    assert_eq!(size("wrapped_sized"), Some(13));
    // arrays inside: a u8, a u32, [u8; 4], [i16; 2]
    assert_eq!(size("fixed_nested"), Some(13));
    assert_eq!(size("range"), Some(4));
    // no value of these is longer than another, though the arrays have a length of their own in a `WriteEach`
    let array = |ty| TypeOwned::Array {
        len: Length::Fixed(UNib32(3)),
        ty: Box::new(ty),
    };
    for (ty, fixed) in [
        (array(number(NumericBaseType::U16)), true),
        (array(TypeOwned::String), false),
        (number(NumericBaseType::UNib32), false),
    ] {
        assert_eq!(is_fixed(&bundle, &ty).unwrap(), fixed, "{ty:?}");
    }
    // these can grow, or have no fixed size by themselves
    for name in ["rgb", "address", "fixed_maybe", "array_u16", "tuple"] {
        assert_eq!(size(name), None, "{name}");
    }
}
