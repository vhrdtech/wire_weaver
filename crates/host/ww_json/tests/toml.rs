//! The TOML form of every kind of type (INT-18), decode onto a base value, write-back into a parsed document, and
//! the errors with their paths.

mod common;

use common::{load, property};
use toml_edit::{DocumentMut, Item};
use ww_json::toml::{decode_onto, from_toml, to_toml, write_onto};
use ww_json::{Codec, ErrorKind, JsonError};
use ww_self::{ApiBundleOwned, TypeOwned, ValueOwned};

fn conformance() -> &'static ApiBundleOwned {
    static B: std::sync::OnceLock<ApiBundleOwned> = std::sync::OnceLock::new();
    B.get_or_init(|| load("conformance_api", "Conformance"))
}

fn settings_bundle() -> &'static ApiBundleOwned {
    static B: std::sync::OnceLock<ApiBundleOwned> = std::sync::OnceLock::new();
    B.get_or_init(|| load("toml_settings_api", "SettingsTest"))
}

fn settings_ty() -> &'static TypeOwned {
    property(settings_bundle(), "settings")
}

/// The item of `v` in the document `v = <text>`.
fn item(text: &str) -> Item {
    let doc: DocumentMut = format!("v = {text}").parse().expect("TOML");
    doc["v"].clone()
}

/// `item` printed as the value of `v` in a document.
fn text(item: Item) -> String {
    let mut doc = DocumentMut::new();
    doc["v"] = item;
    doc.to_string()
}

/// The TOML written for `input` read as property `name` of the conformance API, after reading it back to the same
/// value.
fn round_trip(name: &str, input: &str) -> String {
    let b = conformance();
    let ty = property(b, name);
    let value = from_toml(&item(input), ty, b).unwrap_or_else(|e| panic!("{name}: {e}"));
    let out = to_toml(&value, ty, b).unwrap_or_else(|e| panic!("{name}: {e}"));
    let back = from_toml(&out, ty, b).unwrap_or_else(|e| panic!("{name}: {e}"));
    // NaN equals nothing, also itself: compared by its Debug text
    assert_eq!(format!("{back:?}"), format!("{value:?}"), "{name}");
    text(out)
}

fn error(name: &str, input: &str) -> JsonError {
    let b = conformance();
    from_toml(&item(input), property(b, name), b).unwrap_err()
}

#[test]
fn scalars() {
    assert_eq!(round_trip("u8", "255"), "v = 255\n");
    assert_eq!(round_trip("bool", "true"), "v = true\n");
    assert_eq!(round_trip("string", "\"héllo\""), "v = \"héllo\"\n");
    assert_eq!(round_trip("f32", "0.1"), "v = 0.1\n");
    assert_eq!(round_trip("f64", "-2.5e3"), "v = -2500.0\n");
    assert!(round_trip("f64", "-2.5e300").starts_with("v = -25000"));
    assert_eq!(round_trip("f64", "nan"), "v = nan\n");
    assert_eq!(round_trip("f32", "-inf"), "v = -inf\n");
    // TOML holds i64: integers stay integers up to it, beyond it they are strings
    assert_eq!(
        round_trip("i64", &i64::MIN.to_string()),
        format!("v = {}\n", i64::MIN)
    );
    assert_eq!(
        round_trip("u64", "9007199254740993"),
        "v = 9007199254740993\n"
    );
    assert_eq!(
        round_trip("u64", "\"18446744073709551615\""),
        "v = \"18446744073709551615\"\n"
    );
    assert_eq!(round_trip("u8", "7.0"), "v = 7\n");
    assert_eq!(round_trip("i5", "-16"), "v = -16\n");
}

#[test]
fn lists_tuples_options_results() {
    assert_eq!(round_trip("bytes", "\"00ff10\""), "v = \"00ff10\"\n");
    assert_eq!(round_trip("bytes", "[0, 255, 16]"), "v = \"00ff10\"\n");
    assert_eq!(
        round_trip("vec_string", "[\"a\", \"b\"]"),
        "v = [\"a\", \"b\"]\n"
    );
    assert_eq!(round_trip("array_u16", "[1, 2, 3]"), "v = [1, 2, 3]\n");
    assert_eq!(round_trip("tuple", "[1, 2, true]"), "v = [1, 2, true]\n");
    assert_eq!(round_trip("range", "[1, 9]"), "v = [1, 9]\n");
    assert_eq!(round_trip("option_u8", "5"), "v = 5\n");
    assert_eq!(round_trip("result", "{ Ok = 5 }"), "[v]\nOk = 5\n");
    assert_eq!(
        round_trip("result", "{ Err = \"missing\" }"),
        "[v]\nErr = \"missing\"\n"
    );
    // a `None` inside a list has no TOML form
    let b = conformance();
    let ty = property(b, "pair");
    let value = ww_json::from_json(&serde_json::json!([1, null]), ty, b).unwrap();
    let e = to_toml(&value, ty, b).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Unsupported(_)), "{e}");
    assert_eq!(e.path.to_string(), "value[1]");
}

#[test]
fn enums_are_snake_case() {
    assert_eq!(round_trip("shape", "\"empty\""), "v = \"empty\"\n");
    // the name as defined is read too
    assert_eq!(round_trip("shape", "\"Empty\""), "v = \"empty\"\n");
    assert_eq!(round_trip("shape", "{ circle = 5 }"), "[v]\ncircle = 5\n");
    assert_eq!(
        round_trip("shape", "{ rect = { w = 1, h = 2, label = \"x\" } }"),
        "[v.rect]\nw = 1\nh = 2\nlabel = \"x\"\n"
    );
    let e = error("shape", "\"square\"");
    let ErrorKind::UnknownVariant { expected, .. } = e.kind else {
        panic!("{e}");
    };
    assert!(expected.contains(&"rect".to_owned()), "{expected:?}");
    assert_eq!(round_trip("marker", "{}"), "[v]\n");
}

#[test]
fn errors_name_their_path() {
    let e = error("u8", "\"x\"");
    assert_eq!(
        e.to_string(),
        "value: expected an integer of u8 (a string beyond i64), found a string"
    );
    let e = error("shape", "{ rect = { w = 1, h = 2, label = \"x\", d = 4 } }");
    assert_eq!(e.path.to_string(), "value.rect");
    assert!(matches!(e.kind, ErrorKind::UnknownField { ref name, .. } if name == "d"));
    let e = error("u8", "1979-05-27");
    assert!(matches!(e.kind, ErrorKind::Unsupported(_)), "{e}");
}

// ------------------------------------------------------------------------------------------------ settings levels

const BUILT_IN: &str = r#"
seed = 7

[audio]
window = "300 ms"
rate = "16 kHz"
duty = "50 %"
gain = 1.5
mode = "fast_start"

[audio.limits]
items = "10 item"
strict = false

[swear]
tokens = ["ha", "he"]
enabled = true

[session]
handshake = "5 s"
idle = "30 min"
invite_lifetime = "24 h"
retention = "90 d"
"#;

fn built_in() -> ValueOwned {
    let doc: DocumentMut = BUILT_IN.parse().unwrap();
    from_toml(doc.as_item(), settings_ty(), settings_bundle()).unwrap()
}

/// `value` as a TOML document.
fn document(value: &ValueOwned) -> String {
    let item = to_toml(value, settings_ty(), settings_bundle()).unwrap();
    let Item::Table(table) = item else {
        panic!("a struct is a table");
    };
    DocumentMut::from(table).to_string()
}

#[test]
fn settings_round_trip() {
    let value = built_in();
    let out = document(&value);
    assert_eq!(out.trim(), BUILT_IN.trim());
    let doc: DocumentMut = out.parse().unwrap();
    let back = from_toml(doc.as_item(), settings_ty(), settings_bundle()).unwrap();
    assert_eq!(back, value);
}

#[test]
fn quantities_read_in_any_exact_unit() {
    let base = built_in();
    let level: DocumentMut = "[audio]\nwindow = \"0.25 s\"\nrate = \"16000 Hz\""
        .parse()
        .unwrap();
    let value = decode_onto(&base, &level, settings_ty(), settings_bundle()).unwrap();
    let out = document(&value);
    assert!(out.contains("window = \"250 ms\""), "{out}");
    assert!(out.contains("rate = \"16 kHz\""), "{out}");
}

/// A time reads in any of s, min, h and d where it converts exactly, and is written in the field's own unit
/// (INT-29).
#[test]
fn times_read_across_seconds_minutes_hours_and_days() {
    let base = built_in();
    let level: DocumentMut = r#"
[session]
handshake = "2 min"
idle = "2 h"
invite_lifetime = "1 d"
retention = "4320 h"
"#
    .parse()
    .unwrap();
    let value = decode_onto(&base, &level, settings_ty(), settings_bundle()).unwrap();
    let out = document(&value);
    for line in [
        "handshake = \"120 s\"",
        "idle = \"120 min\"",
        "invite_lifetime = \"24 h\"",
        "retention = \"180 d\"",
    ] {
        assert!(out.contains(line), "{line} in {out}");
    }
}

/// A `Quantity<U>` takes another unit of its quantity, converted into `U` (INT-29).
#[test]
fn quantity_takes_another_unit_of_its_quantity() {
    assert_eq!(
        round_trip("quantity_angle", "\"90.0 °\""),
        "v = \"1.5707963267948966 rad\"\n"
    );
    assert!(
        error("quantity_angle", "\"90 °\"")
            .to_string()
            .contains("the factor has a power of π"),
    );
}

/// A time that is no whole number of the field's unit is refused, saying why.
#[test]
fn a_time_between_two_steps_is_refused() {
    let base = built_in();
    let codec = Codec::new(settings_bundle()).root("settings");
    let fail = |text: &str| {
        let level: DocumentMut = text.parse().unwrap();
        codec
            .decode_onto(&base, &level, settings_ty())
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        fail("[session]\nidle = \"90 s\""),
        "settings.session.idle: 90 s can't be written into Fixed<Minute, One, u16, Unbounded>: not a whole number of min"
    );
    assert_eq!(
        fail("[session]\ninvite_lifetime = \"36 h\"\nretention = \"36 h\""),
        "settings.session.retention: 36 h can't be written into Fixed<Day, One, u16, Unbounded>: not a whole number of d"
    );
    assert!(fail("[session]\nhandshake = \"5 Hz\"").contains("expected a quantity in Second"));
}

/// A settings reader with strict units refuses a number without its unit, naming the unit (INT-28); the default
/// codec reads it as the stored number.
#[test]
fn strict_units_refuse_a_number_without_its_unit() {
    let base = built_in();
    let strict = Codec::new(settings_bundle())
        .strict_units()
        .root("settings");
    let decode = |codec: &Codec, text: &str| {
        let level: DocumentMut = text.parse().unwrap();
        codec.decode_onto(&base, &level, settings_ty())
    };
    for (level, message) in [
        (
            "[session]\nhandshake = 5",
            "settings.session.handshake: `5` is a number without its unit: write it with one, e.g. `5 s`",
        ),
        (
            "[session]\nhandshake = \"5\"",
            "settings.session.handshake: `5` is a number without its unit: write it with one, e.g. `5 s`",
        ),
        (
            "[audio]\nwindow = 250",
            "settings.audio.window: `250` is a number without its unit: write it with one, e.g. `250 ms`",
        ),
        (
            "[audio.limits]\nitems = 3",
            "settings.audio.limits.items: `3` is a number without its unit: write it with one, e.g. `3 item`",
        ),
    ] {
        let e = decode(&strict, level).unwrap_err();
        assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
        assert_eq!(e.to_string(), message);
    }
    // text with a unit and clock text read as before; a ratio has no symbol, its number alone is the ratio itself
    let value = decode(
        &strict,
        "[session]\nhandshake = \"0:07\"\nidle = \"1 h\"\n[audio]\nduty = 0.25",
    )
    .unwrap();
    let out = document(&value);
    for line in [
        "handshake = \"7 s\"",
        "idle = \"60 min\"",
        "duty = \"25 %\"",
    ] {
        assert!(out.contains(line), "{line} in {out}");
    }
    // the default codec reads a number alone as the stored number
    let lax = Codec::new(settings_bundle());
    let value = decode(&lax, "[session]\nhandshake = 5\n[audio]\nwindow = 250").unwrap();
    let out = document(&value);
    assert!(out.contains("handshake = \"5 s\""), "{out}");
    assert!(out.contains("window = \"250 ms\""), "{out}");
}

#[test]
fn decode_onto_keeps_untouched_keys() {
    let base = built_in();
    let level: DocumentMut = r#"
seed = "18446744073709551615"
[audio]
mode = { custom = { level = 3 } }
[audio.limits]
strict = true
[swear]
action = "mute"
"#
    .parse()
    .unwrap();
    let value = decode_onto(&base, &level, settings_ty(), settings_bundle()).unwrap();
    let out = document(&value);
    let expected = BUILT_IN
        .replace("seed = 7", "seed = \"18446744073709551615\"")
        .replace(
            "mode = \"fast_start\"\n",
            "\n[audio.mode.custom]\nlevel = 3\n",
        )
        .replace("strict = false", "strict = true")
        .replace("enabled = true\n", "enabled = true\naction = \"mute\"\n");
    let reparsed: DocumentMut = expected.parse().unwrap();
    let want = from_toml(reparsed.as_item(), settings_ty(), settings_bundle()).unwrap();
    assert_eq!(value, want, "{out}");
    // an empty level is the base itself
    let empty = DocumentMut::new();
    assert_eq!(
        decode_onto(&base, &empty, settings_ty(), settings_bundle()).unwrap(),
        base
    );
}

#[test]
fn decode_onto_errors_name_the_key() {
    let base = built_in();
    let codec = Codec::new(settings_bundle()).root("streamer");
    let fail = |text: &str| {
        let level: DocumentMut = text.parse().unwrap();
        codec.decode_onto(&base, &level, settings_ty()).unwrap_err()
    };
    let e = fail("[audio]\nspan = \"1 s\"");
    assert_eq!(e.path.to_string(), "streamer.audio");
    let ErrorKind::UnknownField { name, expected } = &e.kind else {
        panic!("{e}");
    };
    assert_eq!(name, "span");
    assert!(expected.contains(&"window".to_owned()), "{expected:?}");
    let e = fail("[swear]\nenabled = 1");
    assert_eq!(e.path.to_string(), "streamer.swear.enabled");
    assert!(matches!(e.kind, ErrorKind::WrongType { .. }), "{e}");
    let e = fail("[audio]\nwindow = \"3 V\"");
    assert_eq!(e.path.to_string(), "streamer.audio.window");
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
    let e = fail("[audio]\nduty = \"120 %\"");
    assert_eq!(e.path.to_string(), "streamer.audio.duty");
    assert!(matches!(e.kind, ErrorKind::Quantity(_)), "{e}");
    let e = fail("[audio.limits]\nitems = 1.5");
    assert_eq!(e.path.to_string(), "streamer.audio.limits.items");
}

#[test]
fn write_onto_edits_only_what_changed() {
    let base = built_in();
    let level_text = r#"# the streamer's level
[audio]
gain = 2.0 # louder
window = "0.4 s"   # as typed

[swear]
tokens = ["ha"]
"#;
    let mut level: DocumentMut = level_text.parse().unwrap();
    let current = decode_onto(&base, &level, settings_ty(), settings_bundle()).unwrap();

    // nothing changed: nothing is rewritten, also a value in another unit than the encoder writes
    write_onto(
        &mut level,
        &base,
        &current,
        settings_ty(),
        settings_bundle(),
    )
    .unwrap();
    assert_eq!(level.to_string(), level_text);

    // gain changes, the strictness of the limits and the action are new, the rest stays as typed
    let mut changed = from_toml(
        &to_toml(&current, settings_ty(), settings_bundle()).unwrap(),
        settings_ty(),
        settings_bundle(),
    )
    .unwrap();
    let edit: DocumentMut =
        "[audio]\ngain = 3.0\n[audio.limits]\nstrict = true\n[swear]\naction = \"beep\""
            .parse()
            .unwrap();
    changed = decode_onto(&changed, &edit, settings_ty(), settings_bundle()).unwrap();
    write_onto(
        &mut level,
        &base,
        &changed,
        settings_ty(),
        settings_bundle(),
    )
    .unwrap();
    assert_eq!(
        level.to_string(),
        r#"# the streamer's level
[audio]
gain = 3.0 # louder
window = "0.4 s"   # as typed

[audio.limits]
strict = true

[swear]
tokens = ["ha"]
action = "beep"
"#
    );
    let again = decode_onto(&base, &level, settings_ty(), settings_bundle()).unwrap();
    assert_eq!(again, changed);

    // `None` over a base that has a value is written as the `unset_to_none` marker (Q22), which decodes back to it
    let mut no_limits = changed.clone();
    let ValueOwned::Struct { fields } = &mut no_limits else {
        panic!("a struct");
    };
    let ww_self::FieldsValueOwned::Named(fields) = fields else {
        panic!("named fields");
    };
    let audio = &mut fields.iter_mut().find(|(n, _)| n == "audio").unwrap().1;
    let ValueOwned::Struct {
        fields: ww_self::FieldsValueOwned::Named(audio),
    } = audio
    else {
        panic!("a struct");
    };
    audio.iter_mut().find(|(n, _)| n == "limits").unwrap().1 = ValueOwned::Option(None);
    write_onto(
        &mut level,
        &base,
        &no_limits,
        settings_ty(),
        settings_bundle(),
    )
    .unwrap();
    assert!(
        level
            .to_string()
            .contains("limits = { unset_to_none = true }"),
        "{level}"
    );
    assert_eq!(
        decode_onto(&base, &level, settings_ty(), settings_bundle()).unwrap(),
        no_limits
    );
    // nothing changed: the marker line stays as it is
    let before = level.to_string();
    write_onto(
        &mut level,
        &base,
        &no_limits,
        settings_ty(),
        settings_bundle(),
    )
    .unwrap();
    assert_eq!(level.to_string(), before);
}

#[test]
fn unset_to_none_marker_sets_an_option_field_to_none() {
    let base = built_in();
    let level: DocumentMut = "[audio]\nlimits = { unset_to_none = true }"
        .parse()
        .unwrap();
    let value = decode_onto(&base, &level, settings_ty(), settings_bundle()).unwrap();
    let out = document(&value);
    assert!(!out.contains("limits"), "{out}");
    // the marker decodes to none over any base value, including one already at none
    let again = decode_onto(&value, &level, settings_ty(), settings_bundle()).unwrap();
    assert_eq!(again, value);
}

#[test]
fn unset_to_none_marker_refused_on_a_field_that_is_no_option() {
    let base = built_in();
    let level: DocumentMut = "[audio]\nmode = { unset_to_none = true }".parse().unwrap();
    let e = decode_onto(&base, &level, settings_ty(), settings_bundle()).unwrap_err();
    assert_eq!(e.path.to_string(), "value.audio.mode");
    assert!(matches!(e.kind, ErrorKind::Unsupported(_)), "{e}");
}

/// A program reads its levels with the model compiled into the API crate (API-73), no source at hand: the bytes are
/// the bundle the crate walker loads, and decode the same levels to the same values.
#[test]
fn compiled_bundle_reads_levels_as_the_loaded_one() {
    use shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned};
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/toml_settings_api");
    let loaded = wire_weaver_core::load(&path, Some("SettingsTest".into()), false).unwrap();
    assert_eq!(
        &toml_settings_api::SETTINGS_TEST_BUNDLE[..],
        &loaded.to_ww_bytes_owned().unwrap()[..]
    );

    let mut compiled =
        ApiBundleOwned::from_ww_bytes_owned(&toml_settings_api::SETTINGS_TEST_BUNDLE).unwrap();
    ww_self::generics::prepare(&mut compiled).unwrap();
    let ty = property(&compiled, "settings");
    let doc: DocumentMut = BUILT_IN.parse().unwrap();
    let base = from_toml(doc.as_item(), ty, &compiled).unwrap();
    assert_eq!(base, built_in());
    let level: DocumentMut = "[audio]\nwindow = \"0.25 s\"\n[swear]\naction = \"mute\""
        .parse()
        .unwrap();
    assert_eq!(
        decode_onto(&base, &level, ty, &compiled).unwrap(),
        decode_onto(&base, &level, settings_ty(), settings_bundle()).unwrap()
    );
}

#[test]
fn use_parent_marker_keeps_the_base_value() {
    let base = built_in();
    // `use_parent` on `window` is the same as leaving the key out: only `gain` changes
    let left_out: DocumentMut = "[audio]\ngain = 3.0".parse().unwrap();
    let marked: DocumentMut = "[audio]\ngain = 3.0\nwindow = { use_parent = true }"
        .parse()
        .unwrap();
    let a = decode_onto(&base, &left_out, settings_ty(), settings_bundle()).unwrap();
    let b = decode_onto(&base, &marked, settings_ty(), settings_bundle()).unwrap();
    assert_eq!(a, b);
}

#[test]
fn write_onto_keeps_an_existing_use_parent_line() {
    let base = built_in();
    let level_text = "[audio]\ngain = 3.0\nwindow = { use_parent = true } # explicit\n";
    let mut level: DocumentMut = level_text.parse().unwrap();
    let value = decode_onto(&base, &level, settings_ty(), settings_bundle()).unwrap();
    write_onto(&mut level, &base, &value, settings_ty(), settings_bundle()).unwrap();
    assert_eq!(level.to_string(), level_text);
}
