//! Quantities in JSON (INT-14): the text form `5 ms`, exact conversion on input, the stored number, errors.

mod common;

use common::{method_args, property, quantities};
use serde_json::json;
use shrink_wrap::SerializeShrinkWrapOwned;
use ww_json::{Codec, ErrorKind, args_from_json, args_to_json, from_json, to_json};
use ww_self::ValueOwned;
use ww_si::prefix::{Deca, Deci, Kibi, Micro, Milli};
use ww_si::units::{Byte, Ratio, Second};
use ww_si::{Fixed, Volt};

fn read(property_name: &str, typed: impl SerializeShrinkWrapOwned) -> serde_json::Value {
    let bundle = quantities();
    let ty = property(bundle, property_name);
    let bytes = typed.to_ww_bytes_owned().unwrap();
    let value = ValueOwned::des_shrink_wrap_dyn(&bytes, ty, bundle).unwrap();
    let json = to_json(&value, ty, bundle).unwrap();
    // back: the same quantity. A `Quantity<U>` takes any number type (text is read as `i32` or `f32`), so the
    // bytes are the same only for what stores one (`Fixed`, counts)
    let again = from_json(&json, ty, bundle).unwrap();
    assert_eq!(
        to_json(&again, ty, bundle).unwrap(),
        json,
        "{property_name}"
    );
    if !property_name.starts_with("voltage") {
        assert_eq!(
            again.ser_shrink_wrap_dyn(ty, bundle).unwrap(),
            bytes,
            "{property_name}: {json}"
        );
    }
    json
}

fn write(property_name: &str, json: serde_json::Value) -> Result<Vec<u8>, ww_json::JsonError> {
    let bundle = quantities();
    let ty = property(bundle, property_name);
    from_json(&json, ty, bundle).map(|v| v.ser_shrink_wrap_dyn(ty, bundle).unwrap())
}

fn bytes(typed: impl SerializeShrinkWrapOwned) -> Vec<u8> {
    typed.to_ww_bytes_owned().unwrap()
}

#[test]
fn fixed_is_text_in_its_own_unit_and_scale() {
    assert_eq!(
        read("timeout", Fixed::<Second, Milli, u16>::new(5)),
        json!("5 ms")
    );
    assert_eq!(
        read("uptime", Fixed::<Second, Micro, u64>::new(1_500_000)),
        json!("1500000 µs")
    );
    assert_eq!(
        read("buffer", Fixed::<Byte, Kibi, u16>::new(4)),
        json!("4 KiB")
    );
    assert_eq!(read("voltage", Volt::milli(3300u16)), json!("3300 mV"));
}

#[test]
fn input_converts_exactly_through_the_units() {
    let five_ms = bytes(Fixed::<Second, Milli, u16>::new(5));
    assert_eq!(write("timeout", json!("5 ms")).unwrap(), five_ms);
    assert_eq!(write("timeout", json!("0.005 s")).unwrap(), five_ms);
    assert_eq!(write("timeout", json!("5000 µs")).unwrap(), five_ms);
    assert_eq!(write("timeout", json!("5000 us")).unwrap(), five_ms);
    // another unit of the quantity (INT-29)
    assert_eq!(
        write("timeout", json!("1 min")).unwrap(),
        bytes(Fixed::<Second, Milli, u16>::new(60_000))
    );
    // the plain stored number, as Python accepts it
    assert_eq!(write("timeout", json!(5)).unwrap(), five_ms);
    assert_eq!(write("timeout", json!("5")).unwrap(), five_ms);
}

#[test]
fn input_refuses_what_does_not_convert_exactly() {
    // a fraction of the stored step
    let e = write("timeout", json!("1.5 µs")).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
    assert_eq!(e.path.to_string(), "value");
    // wrong dimension
    let e = write("timeout", json!("5 V")).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
    // out of the storage
    let e = write("timeout", json!("70 s")).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
    // out of bounds, 1..=5000 ms
    let e = write("window", json!("6 s")).unwrap_err();
    assert!(e.to_string().contains("out of"), "{e}");
    // not a quantity at all
    let e = write("timeout", json!(true)).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::WrongType { .. }), "{e}");
}

#[test]
fn quantity_of_a_unit_takes_its_unit_or_a_number_of_it() {
    // `Quantity<U>` stores any number: a whole number is read in the narrowest type that holds it, others as an `f32`
    assert_eq!(
        write("voltage", json!("3300 mV")).unwrap(),
        bytes(Volt::milli(3300u16))
    );
    assert_eq!(
        write("voltage", json!("3.3 V")).unwrap(),
        bytes(Volt::from_f32(3.3))
    );
    // a number alone is in the unit itself
    assert!(write("voltage", json!(5)).is_ok());
    let e = write("voltage", json!("5 s")).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
}

/// `Index`, `IndexFrom1` and `Seq` write with their `Of`'s symbol where it names one (P2401#14dec-2328); a marker
/// with no `unit!` of its own stays the plain number.
#[test]
fn counts_write_their_named_unit() {
    assert_eq!(
        read(
            "input",
            ww_si::IndexFrom1::<ww_si::units::Item, u8, ww_si::Range<1, 4>>::try_new(3).unwrap()
        ),
        json!("3 item")
    );
    assert_eq!(
        read(
            "sample",
            ww_si::Index::<ww_si::units::Sample, u32>::from(7u32)
        ),
        json!("7 sample")
    );
    assert_eq!(
        read("frame", ww_si::Seq::<ww_si::units::Frame, u16>::from(9u16)),
        json!("9 frame")
    );
    // `widgets`'s `Of` has no `unit!`: any zero-sized marker gives the same bytes, `()` included
    assert_eq!(
        read("widgets", ww_si::Index::<(), u16>::from(5u16)),
        json!(5)
    );
    // the non-strict reader still reads a plain number too, for a file written before this (old files)
    assert_eq!(
        write("input", json!(3)).unwrap(),
        bytes(ww_si::IndexFrom1::<ww_si::units::Item, u8, ww_si::Range<1, 4>>::try_new(3).unwrap())
    );
    let e = write("input", json!(0)).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
    let e = write("input", json!(5)).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
}

/// A round trip under strict units (INT-28) for every unit kind: a quantity, a count with a named unit, a plain
/// count and a ratio.
#[test]
fn strict_units_round_trip_every_unit_kind() {
    let b = quantities();
    let strict = Codec::new(b).strict_units();
    let round_trip = |name: &str, json: serde_json::Value| {
        let ty = property(b, name);
        let value = strict
            .from_json(&json, ty)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(strict.to_json(&value, ty).unwrap(), json, "{name}");
    };
    // a quantity, written with its unit
    round_trip("voltage", json!("3300 mV"));
    // a count with a named unit, written with its unit
    round_trip("sample", json!("7 sample"));
    // a plain count, no unit to require
    round_trip("widgets", json!(5));
    // a ratio: its number alone is the ratio itself, no symbol to require
    round_trip("duty", json!("0.5"));
    // strict refuses a count's named unit left out, same as a quantity's (INT-28)
    let e = strict
        .from_json(&json!(7), property(b, "sample"))
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "value: `7` is a number without its unit: write it with one, e.g. `7 sample`"
    );
}

#[test]
fn arguments_by_name() {
    let bundle = quantities();
    let args = method_args(bundle, "wait");
    let values = args_from_json(&json!({"delay": "2 s"}), args, bundle).unwrap();
    assert_eq!(values.len(), 1);
    assert_eq!(
        args_to_json(&values, args, bundle).unwrap(),
        json!({"delay": "2000000 µs"})
    );
    let e = args_from_json(&json!({"delay": "6 s"}), args, bundle).unwrap_err();
    assert_eq!(e.path.to_string(), "args.delay");
    let e = args_from_json(&json!({"delay": "1 s", "extra": 1}), args, bundle).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::UnknownField { .. }), "{e}");
    let e = args_from_json(&json!({}), args, bundle).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::MissingField { .. }), "{e}");
    let e = args_from_json(&json!([1]), args, bundle).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::WrongType { .. }), "{e}");
    let _ = Codec::new(bundle);
}

fn convert(
    property_name: &str,
    json: serde_json::Value,
) -> Result<serde_json::Value, ww_json::JsonError> {
    let bundle = quantities();
    let ty = property(bundle, property_name);
    from_json(&json, ty, bundle).and_then(|v| to_json(&v, ty, bundle))
}

#[test]
fn points_are_shown_in_their_origin_and_accepted_in_it_or_in_the_unit() {
    // raw / 256 + 25 °C
    assert_eq!(
        convert("board_temp", json!("25 °C")).unwrap(),
        json!("25 °C")
    );
    assert_eq!(
        convert("board_temp", json!("298.15 K")).unwrap(),
        json!("25 °C")
    );
    assert_eq!(
        convert("board_temp", json!("26.00390625 °C")).unwrap(),
        json!("26.00390625 °C")
    );
    assert_eq!(
        convert("heading", json!("90.25 °")).unwrap(),
        json!("90.25 °")
    );
    assert_eq!(
        convert("shaft", json!("12.5 ° from index")).unwrap(),
        json!("12.5 ° from index")
    );
    // between two steps of 1/256 K
    let e = convert("board_temp", json!("25.001 °C")).unwrap_err();
    assert!(
        matches!(e.kind, ErrorKind::Quantity(ref m) if m.contains("not a whole number")),
        "{e}"
    );
    // a plain number is raw or shown: no guess
    let e = convert("board_temp", json!(5)).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
    let e = convert("heading", json!("1.5 rad")).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
}

#[test]
fn any_quantity_carries_its_unit() {
    assert_eq!(convert("sensor", json!("3.3 V")).unwrap(), json!("3.3 V"));
    assert_eq!(convert("sensor", json!("5 mA")).unwrap(), json!("5 mA"));
    // a number alone has no unit
    let e = convert("sensor", json!(5)).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
    let e = convert("sensor", json!("5 parsecs")).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
}

/// INT-21: the default of an `AnyQuantity` or a `Quantity<U>` is a value the codec writes and reads back, to the
/// same bytes: 0 as an `i32`, the unit of an `AnyQuantity` by reference to the bundle's `Ratio`, as the codec reads
/// text.
#[test]
fn default_any_quantity_writes() {
    let bundle = quantities();
    for (name, text) in [("sensor", "0"), ("voltage", "0 V"), ("speed", "0 rpm")] {
        let ty = property(bundle, name);
        let value = ValueOwned::default(ty, bundle).unwrap();
        let json = to_json(&value, ty, bundle).unwrap();
        assert_eq!(json, json!(text), "{name}");
        let back = from_json(&json, ty, bundle).unwrap();
        assert_eq!(
            back.ser_shrink_wrap_dyn(ty, bundle).unwrap(),
            value.ser_shrink_wrap_dyn(ty, bundle).unwrap(),
            "{name}: {json}"
        );
    }
}

#[test]
fn floats_and_non_finite() {
    assert_eq!(convert("sense", json!("3.3 V")).unwrap(), json!("3300 mV"));
    assert_eq!(convert("sense", json!(2.5)).unwrap(), json!("2.5 mV"));
    assert_eq!(convert("sense", json!("inf")).unwrap(), json!("inf"));
    // NaN only where the type is `MaybeNan`
    assert_eq!(convert("raw_sense", json!("NaN")).unwrap(), json!("NaN"));
    let e = convert("sense", json!("NaN")).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
}

#[test]
fn scales_without_a_symbol_and_codes() {
    // one ADC step is 33/40960 V
    assert_eq!(
        convert("adc", json!("1.65 V")).unwrap(),
        json!("2048·33/40960 V")
    );
    assert_eq!(
        convert("adc", json!("2048·33/40960 V")).unwrap(),
        json!("2048·33/40960 V")
    );
    assert_eq!(convert("adc", json!(100)).unwrap(), json!("100·33/40960 V"));
    // a G.711 code reads as the linear value it means
    assert!(convert("voice", json!(5)).is_ok());
}

/// A ratio in tenths or tens has no symbol, so its text has an exponent. That is the ratio; a number alone is what the
/// type stores.
#[test]
fn a_ratio_written_with_an_exponent_reads_back() {
    let zoom = |x| Fixed::<Ratio, Deci, u16>::new(x);
    let gain = |x| Fixed::<Ratio, Deca, f32>::bounded(x);
    assert_eq!(read("zoom", zoom(35)), json!("35e-1"));
    assert_eq!(read("gain", gain(3.5)), json!("3.5e1"));
    for stored in [10, 1000] {
        read("zoom", zoom(stored));
    }
    assert_eq!(write("zoom", json!("350e-2")).unwrap(), bytes(zoom(35)));
    for stored in [json!(35), json!("35")] {
        assert_eq!(write("zoom", stored).unwrap(), bytes(zoom(35)));
    }
    for stored in [json!(35.0), json!("35")] {
        assert_eq!(write("gain", stored).unwrap(), bytes(gain(35.0)));
    }
    let e = write("zoom", json!("352e-2")).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
}

#[test]
fn big_stored_numbers_stay_exact() {
    assert_eq!(
        convert("uptime", json!("18446744073709551615")).unwrap(),
        json!("18446744073709551615 µs")
    );
    assert_eq!(
        convert("uptime", json!("1 s")).unwrap(),
        json!("1000000 µs")
    );
    assert_eq!(
        convert("uptime", json!(9007199254740993u64)).unwrap(),
        json!("9007199254740993 µs")
    );
}

/// `value` as the scaled codec writes it (INT-19), read back into the same bytes, and the same through TOML.
fn scaled(property_name: &str, typed: impl SerializeShrinkWrapOwned) -> serde_json::Value {
    scaled_bytes(property_name, typed.to_ww_bytes_owned().unwrap())
}

/// [scaled] of the stored number `stored`.
fn scaled_stored(property_name: &str, stored: i64) -> serde_json::Value {
    scaled_bytes(property_name, write(property_name, json!(stored)).unwrap())
}

fn scaled_bytes(property_name: &str, bytes: Vec<u8>) -> serde_json::Value {
    let bundle = quantities();
    let ty = property(bundle, property_name);
    let codec = Codec::new(bundle).scaled();
    let value = ValueOwned::des_shrink_wrap_dyn(&bytes, ty, bundle).unwrap();
    let json = codec.to_json(&value, ty).unwrap();
    for back in [
        codec.from_json(&json, ty).unwrap(),
        Codec::new(bundle).from_json(&json, ty).unwrap(),
    ] {
        assert_eq!(
            back.ser_shrink_wrap_dyn(ty, bundle).unwrap(),
            bytes,
            "{property_name}: {json}"
        );
    }
    let toml = codec.to_toml(&value, ty).unwrap();
    assert_eq!(toml.as_str(), json.as_str(), "{property_name}: TOML");
    let back = codec.from_toml(&toml, ty).unwrap();
    assert_eq!(back.ser_shrink_wrap_dyn(ty, bundle).unwrap(), bytes);
    json
}

#[test]
fn scaled_output_takes_the_largest_exact_prefix() {
    let us = |x| Fixed::<Second, Micro, u64>::new(x);
    assert_eq!(scaled("uptime", us(12_345_000)), json!("12.345 s"));
    assert_eq!(scaled("uptime", us(12_000_000)), json!("12 s"));
    assert_eq!(scaled("uptime", us(1_500)), json!("1.5 ms"));
    assert_eq!(scaled("uptime", us(999)), json!("999 µs"));
    assert_eq!(scaled("uptime", us(0)), json!("0 µs"));
    // never above the unit itself
    assert_eq!(scaled("uptime", us(7_200_000_000)), json!("7200 s"));
    assert_eq!(
        scaled("timeout", Fixed::<Second, Milli, u16>::new(1_250)),
        json!("1.25 s")
    );
    assert_eq!(scaled_stored("power", -2_500), json!("-2.5 mW"));
    assert_eq!(scaled_stored("phase", 12_345), json!("123.45 °"));
}

#[test]
fn scaled_output_leaves_what_does_not_scale() {
    assert_eq!(
        scaled("buffer", Fixed::<Byte, Kibi, u16>::new(4_096)),
        json!("4096 KiB")
    );
    assert_eq!(scaled("voltage", Volt::milli(3300u16)), json!("3300 mV"));
    assert_eq!(scaled_stored("survey", 1_500), json!("1500 γ"));
    let bundle = quantities();
    let codec = Codec::new(bundle).scaled();
    for (name, input) in [
        ("sense", json!("3300 mV")),
        ("adc", json!("100·33/40960 V")),
        ("board_temp", json!("25 °C")),
        ("voice", json!("-6751·2⁻¹³")),
        ("sensor", json!("3300 mV")),
    ] {
        let ty = property(bundle, name);
        let value = codec.from_json(&input, ty).unwrap();
        assert_eq!(codec.to_json(&value, ty).unwrap(), input, "{name}");
    }
}

#[test]
fn scaled_arguments() {
    let bundle = quantities();
    let args = method_args(bundle, "wait");
    let codec = Codec::new(bundle).scaled().root("args");
    let values = codec
        .args_from_json(&json!({"delay": "2000000 µs"}), args)
        .unwrap();
    let json = codec.args_to_json(&values, args).unwrap();
    assert_eq!(json, json!({"delay": "2 s"}));
    assert_eq!(codec.args_from_json(&json, args).unwrap(), values);
}

#[test]
fn integers_past_i64_read_back() {
    assert_eq!(
        read("uptime", Fixed::<Second, Micro, u64>::new(u64::MAX)),
        json!("18446744073709551615 µs")
    );
}

#[test]
fn clock_text_is_read_exactly_into_the_scale() {
    let micros = |us: u64| bytes(Fixed::<Second, Micro, u64>::new(us));
    assert_eq!(
        write("uptime", json!("3:31:15")).unwrap(),
        micros(12_675_000_000)
    );
    assert_eq!(
        write("uptime", json!("3:31:15.250")).unwrap(),
        micros(12_675_250_000)
    );
    assert_eq!(
        write("uptime", json!("3:31:15.000001")).unwrap(),
        micros(12_675_000_001)
    );
    assert_eq!(
        write("uptime", json!("31:15")).unwrap(),
        micros(1_875_000_000)
    );
    assert_eq!(write("uptime", json!("0:00:00")).unwrap(), micros(0));
    assert_eq!(
        write("timeout", json!("1:05")).unwrap(),
        write("timeout", json!("65 s")).unwrap()
    );
    // whole hours past a day
    assert_eq!(
        write("uptime", json!("100:00:00")).unwrap(),
        micros(360_000_000_000)
    );
}

#[test]
fn clock_text_refuses_what_the_scale_cannot_hold() {
    // a fraction of the stored microsecond is never rounded
    let e = write("uptime", json!("3:31:15.0000005")).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
    let e = write("timeout", json!("0:00:01.0005")).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
    // past the storage (u16 ms)
    let e = write("timeout", json!("0:02:00")).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
    // out of the type's bounds, 1..=5000 ms
    assert!(write("window", json!("0:00:06")).is_err());
}

#[test]
fn clock_text_refuses_malformed_forms() {
    for text in [
        "3:61:00",
        "3:31:60",
        "3:5:15",
        "3:1",
        "3:31:15.",
        "3:31:15.x",
        "a:bc",
        "1:2:3:4",
        ":15",
        "3:31:15 s",
    ] {
        let e = write("uptime", json!(text));
        if let Err(e) = &e {
            assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{text}: {e}");
        } else {
            panic!("{text} was accepted");
        }
    }
    // other units don't read clock text
    let e = write("voltage", json!("3:31:15")).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
}

fn clock(property_name: &str, typed: impl SerializeShrinkWrapOwned) -> Option<String> {
    let bundle = quantities();
    let ty = property(bundle, property_name);
    let bytes = typed.to_ww_bytes_owned().unwrap();
    let value = ValueOwned::des_shrink_wrap_dyn(&bytes, ty, bundle).unwrap();
    ww_json::clock_text(&value, ty, bundle)
}

#[test]
fn clock_text_is_written_on_request() {
    let micros = |us: u64| Fixed::<Second, Micro, u64>::new(us);
    assert_eq!(
        clock("uptime", micros(12_675_000_000)).as_deref(),
        Some("3:31:15")
    );
    assert_eq!(
        clock("uptime", micros(12_675_250_000)).as_deref(),
        Some("3:31:15.25")
    );
    assert_eq!(
        clock("uptime", micros(1)).as_deref(),
        Some("0:00:00.000001")
    );
    assert_eq!(
        clock("timeout", Fixed::<Second, Milli, u16>::new(65_001)).as_deref(),
        Some("0:01:05.001")
    );
    // not a quantity of time
    assert_eq!(clock("voltage", Volt::milli(3300i32)), None);
    assert_eq!(clock("buffer", Fixed::<Byte, Kibi, u16>::new(4)), None);
    // and back: what is written reads into the same bytes
    let text = clock("uptime", micros(12_675_250_000)).unwrap();
    assert_eq!(
        write("uptime", json!(text)).unwrap(),
        bytes(micros(12_675_250_000))
    );
}

#[test]
fn the_clock_codec_writes_times_as_clock_text() {
    let bundle = quantities();
    let codec = Codec::new(bundle).clock();
    let micros = |us: u64| Fixed::<Second, Micro, u64>::new(us);
    let written = |name: &str, bytes: Vec<u8>| {
        let ty = property(bundle, name);
        let value = ValueOwned::des_shrink_wrap_dyn(&bytes, ty, bundle).unwrap();
        let json = codec.to_json(&value, ty).unwrap();
        // what it writes reads back into the same bytes, with the clock codec and without
        for back in [
            codec.from_json(&json, ty).unwrap(),
            Codec::new(bundle).from_json(&json, ty).unwrap(),
        ] {
            assert_eq!(
                back.ser_shrink_wrap_dyn(ty, bundle).unwrap(),
                bytes,
                "{name}: {json}"
            );
        }
        json
    };
    assert_eq!(
        written("uptime", bytes(micros(12_675_250_000))),
        json!("3:31:15.25")
    );
    assert_eq!(written("uptime", bytes(micros(0))), json!("0:00:00"));
    assert_eq!(
        written("timeout", bytes(Fixed::<Second, Milli, u16>::new(65_001))),
        json!("0:01:05.001")
    );
    // other quantities as before, scaled where that is set too
    assert_eq!(
        written("voltage", bytes(Volt::milli(3300u16))),
        json!("3300 mV")
    );
    let both = Codec::new(bundle).clock().scaled();
    let ty = property(bundle, "power");
    let value = Codec::new(bundle).from_json(&json!("-2.5 mW"), ty).unwrap();
    assert_eq!(both.to_json(&value, ty).unwrap(), json!("-2.5 mW"));
    let ty = property(bundle, "uptime");
    let value = ValueOwned::des_shrink_wrap_dyn(&bytes(micros(1_500)), ty, bundle).unwrap();
    assert_eq!(both.to_json(&value, ty).unwrap(), json!("0:00:00.0015"));
    // the default codec is unchanged
    assert_eq!(to_json(&value, ty, bundle).unwrap(), json!("1500 µs"));
}

/// A codec with strict units refuses a number without its unit for every quantity with a symbol (INT-28).
#[test]
fn strict_units_refuse_a_number_without_its_unit() {
    let b = quantities();
    let strict = Codec::new(b).strict_units();
    let refused = |name: &str, json: serde_json::Value| {
        let e = strict.from_json(&json, property(b, name)).unwrap_err();
        assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{name}: {e}");
        e.to_string()
    };
    assert_eq!(
        refused("voltage", json!(5)),
        "value: `5` is a number without its unit: write it with one, e.g. `5 V`"
    );
    assert_eq!(
        refused("uptime", json!("15")),
        "value: `15` is a number without its unit: write it with one, e.g. `15 µs`"
    );
    assert!(refused("board_temp", json!("25")).ends_with("e.g. `25 °C`"));
    assert!(refused("buffer", json!(4)).ends_with("e.g. `4 KiB`"));
    // with the unit, as before; a ratio's number alone is the ratio itself
    let ty = property(b, "voltage");
    assert_eq!(
        strict
            .to_json(&strict.from_json(&json!("3.3 V"), ty).unwrap(), ty)
            .unwrap(),
        json!("3.3 V")
    );
    let ty = property(b, "duty");
    assert_eq!(
        strict
            .to_json(&strict.from_json(&json!(0.5), ty).unwrap(), ty)
            .unwrap(),
        json!("0.5")
    );
}
