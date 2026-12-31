use super::{NotKnown, SafeValue, work_out};
use crate::DynResource;
use std::path::Path;
use std::sync::Arc;
use wire_weaver::shrink_wrap::SerializeShrinkWrap;
use ww_si::origins::Angle;
use ww_si::prefix::{Centi, Milli};
use ww_si::units::{Degree, Frame, Item, Sample, Second, Volt};
use ww_si::{Fixed, Index, IndexFrom1, Point, Range, Seq};

/// The API of `tests/quantities_api`, as a device sends it.
fn quantities() -> DynResource {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/quantities_api");
    let bundle = wire_weaver_core::load(&path, Some("Quantities".into()), false);
    let mut bundle = bundle.expect("the API loads");
    ww_self::generics::prepare(&mut bundle).expect("its types are whole");
    DynResource::root(Arc::new(bundle))
}

fn read(api: &DynResource, property: &str, text: &str) -> Result<SafeValue, NotKnown> {
    work_out(&api.child(property).expect("the API has it"), text)
}

#[track_caller]
fn bytes(api: &DynResource, property: &str, text: &str) -> Vec<u8> {
    match read(api, property, text) {
        Ok(value) => value.bytes,
        Err(e) => panic!("{property}: `{text}` is {e}"),
    }
}

/// The bytes a device sends of `value`.
fn device(value: impl SerializeShrinkWrap) -> Vec<u8> {
    let mut buf = [0; 16];
    value.to_ww_bytes(&mut buf).expect("fits").to_vec()
}

/// Each constructor beside the text of it, so that Rust says the bytes.
#[test]
fn a_constructor_is_the_bytes_the_device_writes() {
    let api = quantities();
    let timeout = Fixed::<Second, Milli, u16>::of(1500);
    let timeout = device(timeout);
    for text in [
        "Fixed::of(1500)",
        "Millis::<u16>::of(1_500u16)",
        "ww_si::Fixed::new(0x5dc)",
        "(Timeout::bounded(1500))",
        "q!(1500 ms)",
        "q!(1.5 s)",
    ] {
        assert_eq!(bytes(&api, "timeout", text), timeout, "{text}");
    }
    let input = IndexFrom1::<Item, u8, Range<1, 4>>::bounded(3);
    assert_eq!(
        bytes(&api, "input", "IndexFrom1::bounded(3)"),
        device(input)
    );
    let sample = Index::<Sample, u32>::new(70_000);
    assert_eq!(bytes(&api, "sample", "Index::new(70_000)"), device(sample));
    let frame = Seq::<Frame, u16>::new(7);
    assert_eq!(bytes(&api, "frame", "Seq::new(7)"), device(frame));
    let heading = Point::<Angle<Degree>, Fixed<Degree, Centi, u16>>::from_raw(9000);
    let heading = device(heading);
    for text in ["Point::from_raw(9000)", "Point::new(Fixed::of(9000))"] {
        assert_eq!(bytes(&api, "heading", text), heading, "{text}");
    }
}

/// The digits lie just above the middle of two `f32`, and an `f64` rounds them onto it.
#[test]
fn a_float_is_rounded_once() {
    let api = quantities();
    let sense = Fixed::<Volt, Milli, f32>::bounded(f32::from_bits(0x3f80_0001));
    assert_eq!(
        bytes(&api, "sense", "Fixed::bounded(1.0000000596046447753906251)"),
        device(sense)
    );
    let below = Fixed::<Volt, Milli, f32>::bounded(-0.1);
    assert_eq!(bytes(&api, "sense", "Fixed::bounded(-0.1)"), device(below));
}

#[test]
fn what_is_no_value_is_not_known() {
    let api = quantities();
    let long = format!("Fixed::of({}1)", "0".repeat(2000));
    let deep = format!("{}1{}", "(".repeat(500), ")".repeat(500));
    for (property, text) in [
        // the firmware's code knows them
        ("timeout", "TIMEOUT"),
        ("timeout", "Fixed::of(TIMEOUT)"),
        ("timeout", "Fixed::of(1 + 1)"),
        ("timeout", "Default::default()"),
        ("timeout", "Fixed::of(1).max(Fixed::of(2))"),
        // a function of its own, whatever it is called
        ("timeout", "safe::new(1)"),
        ("timeout", "Fixed::from_seconds(1)"),
        // no such value
        ("window", "Fixed::bounded(5001)"),
        ("timeout", "Fixed::of(65_536)"),
        ("timeout", "Fixed::of(-1)"),
        ("input", "IndexFrom1::bounded(0)"),
        ("timeout", "false"),
        // a code is not the number it means
        ("voice", "Coded::from_raw(5)"),
        ("timeout", "not Rust"),
        ("timeout", ""),
        ("timeout", &long),
        ("timeout", &deep),
    ] {
        let read = read(&api, property, text);
        let e = read.expect_err(text);
        assert!(!e.why().is_empty(), "{text}");
        assert!(e.to_string().starts_with("not known: "), "{e}");
    }
}
