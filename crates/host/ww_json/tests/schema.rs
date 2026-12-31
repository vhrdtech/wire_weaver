//! The JSON Schema of types, arguments and items (INT-15): its shape, and that what the codec writes validates.

mod common;

use common::{load, method_args, property, quantities};
use serde_json::{Value as J, json};
use ww_json::schema::{DIALECT, args_schema, item_schemas, type_schema};
use ww_json::{Codec, args_from_json};
use ww_self::{ApiBundleOwned, ApiItemKindOwned};

fn conformance() -> &'static ApiBundleOwned {
    static B: std::sync::OnceLock<ApiBundleOwned> = std::sync::OnceLock::new();
    B.get_or_init(|| load("conformance_api", "Conformance"))
}

fn validator(schema: &J) -> jsonschema::Validator {
    jsonschema::validator_for(schema).unwrap_or_else(|e| panic!("not a schema: {e}\n{schema:#}"))
}

/// The definition a schema refers to, or the schema itself.
fn deref(schema: &J) -> J {
    match schema.get("$ref").and_then(J::as_str) {
        Some(r) => schema["$defs"][r.trim_start_matches("#/$defs/")].clone(),
        None => schema.clone(),
    }
}

fn schema_of(bundle: &ApiBundleOwned, name: &str) -> J {
    type_schema(property(bundle, name), bundle).unwrap_or_else(|e| panic!("{name}: {e}"))
}

#[test]
fn every_item_has_a_valid_schema() {
    for bundle in [quantities(), conformance()] {
        let mut checked = 0;
        for item in &bundle.root.items {
            if matches!(item.kind, ApiItemKindOwned::Trait { .. }) {
                continue;
            }
            let schemas =
                item_schemas(item, bundle).unwrap_or_else(|e| panic!("{}: {e}", item.ident));
            for schema in [
                &schemas.arguments,
                &schemas.result,
                &schemas.value,
                &schemas.write_error,
            ]
            .into_iter()
            .flatten()
            {
                assert_eq!(schema["$schema"], DIALECT);
                validator(schema);
                checked += 1;
            }
        }
        assert!(checked > 20, "{checked} schemas");
    }
}

#[test]
fn numbers() {
    let b = conformance();
    assert_eq!(schema_of(b, "u8")["maximum"], 255);
    assert_eq!(schema_of(b, "u8")["minimum"], 0);
    assert_eq!(schema_of(b, "i8")["minimum"], -128);
    assert_eq!(schema_of(b, "u4")["maximum"], 15);
    assert_eq!(schema_of(b, "i5")["minimum"], -16);
    assert_eq!(schema_of(b, "bool")["type"], "boolean");
    let set = validator(&schema_of(b, "channels"));
    assert!(set.is_valid(&json!([])) && set.is_valid(&json!(["A", "D"])));
    assert!(set.is_valid(&json!(["A", "<unknown 5>"])));
    assert!(
        !set.is_valid(&json!(["E"]))
            && !set.is_valid(&json!(["A", "A"]))
            && !set.is_valid(&json!("A"))
    );
    let c = validator(&schema_of(b, "char"));
    assert!(c.is_valid(&json!("a")) && c.is_valid(&json!("😀")));
    assert!(!c.is_valid(&json!("")) && !c.is_valid(&json!("ab")) && !c.is_valid(&json!(97)));
    // 64 bits and wider: a number up to 2^53, a string beyond
    let u64 = schema_of(b, "u64");
    let v = validator(&u64);
    assert!(v.is_valid(&json!(5)));
    assert!(v.is_valid(&json!("18446744073709551615")));
    assert!(!v.is_valid(&json!("5.5")));
    assert!(!v.is_valid(&json!(-1)));
    let f = validator(&schema_of(b, "f64"));
    assert!(f.is_valid(&json!(1.5)) && f.is_valid(&json!("NaN")) && f.is_valid(&json!("-inf")));
    assert!(!f.is_valid(&json!("maybe")));
}

#[test]
fn bytes_lists_and_limits() {
    let b = conformance();
    let bytes = validator(&schema_of(b, "bytes"));
    assert!(bytes.is_valid(&json!("00ff10")) && bytes.is_valid(&json!([0, 255])));
    assert!(!bytes.is_valid(&json!("0")) && !bytes.is_valid(&json!([256])));
    let array = validator(&schema_of(b, "array_u16"));
    assert!(array.is_valid(&json!([1, 2, 3])));
    assert!(!array.is_valid(&json!([1, 2])) && !array.is_valid(&json!([1, 2, 3, 4])));
    let s = schema_of(b, "max_len_str");
    assert_eq!(s["maxLength"], 4);
    let bytes = validator(&schema_of(b, "max_len_bytes"));
    assert!(bytes.is_valid(&json!("000102")) && !bytes.is_valid(&json!("00010203")));
    let tuple = validator(&schema_of(b, "tuple"));
    assert!(tuple.is_valid(&json!([1, 2, true])) && !tuple.is_valid(&json!([1, 2])));
}

#[test]
fn structs_enums_options() {
    let b = conformance();
    let bits = deref(&schema_of(b, "bits"));
    assert_eq!(bits["additionalProperties"], false);
    assert_eq!(bits["required"].as_array().unwrap().len(), 7);
    let order: Vec<_> = bits["properties"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert_eq!(
        order,
        ["on", "small", "signed", "nib", "byte", "wide", "last"]
    );
    let shape = validator(&schema_of(b, "shape"));
    assert!(shape.is_valid(&json!("Empty")));
    assert!(shape.is_valid(&json!({"Circle": 5})));
    assert!(shape.is_valid(&json!({"Rect": {"w": 1, "h": 2, "label": "x"}})));
    assert!(shape.is_valid(&json!("<unknown 5>")));
    assert!(!shape.is_valid(&json!("Square")));
    assert!(!shape.is_valid(&json!({"Rect": {"w": 1}})));
    let opt = validator(&schema_of(b, "option_u8"));
    assert!(opt.is_valid(&json!(null)) && opt.is_valid(&json!(5)) && !opt.is_valid(&json!(256)));
    let res = validator(&schema_of(b, "result"));
    assert!(res.is_valid(&json!({"Ok": 5})) && res.is_valid(&json!({"Err": "Missing"})));
    assert!(!res.is_valid(&json!({"Ok": 5, "Err": "Missing"})));
}

#[test]
fn recursive_types_are_finite() {
    let tree = schema_of(conformance(), "tree");
    assert!(!tree["$defs"].as_object().unwrap().is_empty(), "{tree:#}");
    validator(&tree);
}

#[test]
fn quantities_name_their_unit_and_bounds() {
    let b = quantities();
    let timeout = schema_of(b, "timeout");
    assert_eq!(timeout["type"], "string");
    assert_eq!(timeout["x-unit"], "ms");
    assert_eq!(timeout["x-quantity"], "fixed");
    assert!(timeout["description"].as_str().unwrap().contains("5 ms"));
    // a quantity of seconds says what clock text it reads (INT-25); a volt does not
    assert!(timeout["description"].as_str().unwrap().contains("H:MM:SS"));
    assert!(
        !schema_of(b, "voltage")["description"]
            .as_str()
            .unwrap()
            .contains("H:MM:SS")
    );
    let window = schema_of(b, "window");
    assert_eq!(window["x-min"], "1 ms");
    assert_eq!(window["x-max"], "5000 ms");
    assert!(
        window["description"]
            .as_str()
            .unwrap()
            .contains("from 1 ms to 5000 ms")
    );
    assert_eq!(schema_of(b, "voltage")["x-unit"], "V");
    assert_eq!(schema_of(b, "board_temp")["x-quantity"], "point");
    assert_eq!(schema_of(b, "board_temp")["x-unit"], "°C");
    assert_eq!(schema_of(b, "sensor")["x-quantity"], "any");
    // a count with a named unit writes text with it, like any other quantity (P2401#14dec-2328)
    let input = schema_of(b, "input");
    assert_eq!(input["type"], "string");
    assert_eq!(input["x-quantity"], "count");
    assert_eq!(input["x-unit"], "item");
    assert!(
        input["description"].as_str().unwrap().contains("1 item"),
        "{input}"
    );
    assert!(
        input["description"].as_str().unwrap().contains("1 to 4"),
        "{input}"
    );
    let frame = schema_of(b, "frame");
    assert_eq!(frame["type"], "string");
    assert_eq!(frame["x-unit"], "frame");
    // a count with no named unit stays a plain number, with its bounds
    let widgets = schema_of(b, "widgets");
    assert_eq!(widgets["type"], "integer");
    assert_eq!(
        (widgets["minimum"].clone(), widgets["maximum"].clone()),
        (json!(0), json!(65535))
    );
}

#[test]
fn arguments_list_what_is_required() {
    let b = conformance();
    let schema = args_schema(method_args(b, "args_defaults"), b).unwrap();
    assert_eq!(schema["required"], json!(["a"]));
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["properties"].as_object().unwrap().len(), 3);
    let v = validator(&schema);
    assert!(v.is_valid(&json!({"a": 1})) && v.is_valid(&json!({"a": 1, "b": 2, "c": null})));
    assert!(!v.is_valid(&json!({"b": 2})) && !v.is_valid(&json!({"a": 1, "z": 2})));
    // what the codec takes, the schema takes
    let args = method_args(b, "args_defaults");
    for input in [
        json!({"a": 1}),
        json!({"a": 1, "b": 2}),
        json!({"a": 1, "b": 2, "c": 3}),
    ] {
        assert!(v.is_valid(&input));
        let values = args_from_json(&input, args, b).unwrap();
        let out = Codec::new(b)
            .root("args")
            .args_to_json(&values, args)
            .unwrap();
        assert!(v.is_valid(&out), "{out}");
    }
    let flat = args_schema(method_args(b, "args_flatten"), b).unwrap();
    assert!(
        flat["properties"].as_object().unwrap().len() >= 2,
        "{flat:#}"
    );
}

#[test]
fn doc_comments_are_descriptions() {
    let b = quantities();
    let rail = schema_of(b, "rail");
    let _ = rail;
    let item = b.root.items.iter().find(|i| i.ident == "rail").unwrap();
    let s = item_schemas(item, b).unwrap();
    assert_eq!(
        s.description.as_deref(),
        Some("A supply rail, `0 V ..= 3.3 V` whatever prefix a value is sent with (STD-59)")
    );
    let wait = b.root.items.iter().find(|i| i.ident == "wait").unwrap();
    let s = item_schemas(wait, b).unwrap();
    assert!(s.arguments.is_some() && s.result.is_some() && s.value.is_none());
    let bound = &s.arguments.unwrap()["properties"]["delay"];
    assert_eq!(bound["x-max"], "5000000 µs");
}

#[test]
fn scaled_schemas_follow_the_codec() {
    let b = quantities();
    let scaled = Codec::new(b).scaled();
    let schema = |codec: &Codec, name: &str| codec.type_schema(property(b, name)).unwrap();
    let uptime = schema(&scaled, "uptime");
    assert_eq!(uptime["x-scaled"], true);
    assert_eq!(uptime["x-unit"], "µs");
    let description = uptime["description"].as_str().unwrap();
    assert!(
        description.contains("`1.5 s` for `1500000 µs`"),
        "{description}"
    );
    // the default codec's schema has no mark, nor one of a type that doesn't scale
    assert_eq!(schema(&Codec::new(b), "uptime").get("x-scaled"), None);
    assert_eq!(schema_of(b, "uptime"), schema(&Codec::new(b), "uptime"));
    for name in ["buffer", "sense", "adc", "board_temp", "voltage", "voice"] {
        assert_eq!(schema(&scaled, name).get("x-scaled"), None, "{name}");
    }
    // what the scaled codec writes validates against its schema
    let ty = property(b, "uptime");
    let value = scaled.from_json(&json!("12.345 s"), ty).unwrap();
    validator(&uptime)
        .validate(&scaled.to_json(&value, ty).unwrap())
        .unwrap();
    let args = method_args(b, "wait");
    let args_schema = scaled.args_schema(args).unwrap();
    let values = scaled
        .args_from_json(&json!({"delay": "2 s"}), args)
        .unwrap();
    validator(&args_schema)
        .validate(&scaled.args_to_json(&values, args).unwrap())
        .unwrap();
    let item = b.root.items.iter().find(|i| i.ident == "uptime").unwrap();
    assert_eq!(scaled.item_schemas(item).unwrap().value, Some(uptime));
    // the structural form has no schema
    assert!(Codec::new(b).raw().type_schema(ty).is_err());
}

#[test]
fn clock_schemas_follow_the_codec() {
    let b = quantities();
    let clock = Codec::new(b).clock();
    let schema = |codec: &Codec, name: &str| codec.type_schema(property(b, name)).unwrap();
    let uptime = schema(&clock, "uptime");
    assert_eq!(uptime["x-clock"], true);
    let description = uptime["description"].as_str().unwrap();
    assert!(
        description.contains("Written as clock text"),
        "{description}"
    );
    // the default codec's schema has no mark, nor one of another unit
    assert_eq!(schema(&Codec::new(b), "uptime").get("x-clock"), None);
    assert_eq!(schema(&clock, "voltage").get("x-clock"), None);
    // what the clock codec writes validates against its schema
    let ty = property(b, "uptime");
    let value = clock.from_json(&json!("3:31:15.25"), ty).unwrap();
    validator(&uptime)
        .validate(&clock.to_json(&value, ty).unwrap())
        .unwrap();
}

#[test]
fn strict_unit_schemas_follow_the_codec() {
    let b = quantities();
    let strict = Codec::new(b).strict_units();
    let description = |codec: &Codec, name: &str| {
        codec.type_schema(property(b, name)).unwrap()["description"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    for name in ["timeout", "voltage", "buffer"] {
        let text = description(&strict, name);
        assert!(
            text.contains("plain number is not accepted"),
            "{name}: {text}"
        );
        let text = description(&Codec::new(b), name);
        assert!(!text.contains("not accepted"), "{name}: {text}");
    }
    // a ratio has no symbol to write: its number alone is the ratio itself
    for name in ["duty", "luma"] {
        let text = description(&strict, name);
        assert!(
            text.contains("plain number is the ratio itself"),
            "{name}: {text}"
        );
    }
    // a count with a named unit, the same as any other quantity (P2401#14dec-2328)
    let text = description(&strict, "sample");
    assert!(text.contains("plain number is not accepted"), "{text}");
    let text = description(&Codec::new(b), "sample");
    assert!(!text.contains("not accepted"), "{text}");
    // no unit to require: strict leaves a plain count alone
    assert_eq!(
        description(&strict, "widgets"),
        description(&Codec::new(b), "widgets")
    );
}

#[test]
fn the_unit_is_an_empty_list() {
    let bundle = conformance();
    let unit = ww_self::TypeOwned::Tuple(vec![]);
    let schema = type_schema(&unit, bundle).expect("the unit's schema");
    let v = validator(&schema);
    assert!(v.is_valid(&json!([])));
    assert!(!v.is_valid(&json!([0])));
    let result = ww_self::TypeOwned::Result {
        ok_ty: Box::new(unit),
        err_ty: Box::new(ww_self::TypeOwned::Bool),
    };
    let schema = type_schema(&result, bundle).expect("the result's schema");
    assert!(validator(&schema).is_valid(&json!({"Ok": []})));
    let codec = Codec::new(bundle);
    let value = codec.from_json(&json!({"Ok": []}), &result).expect("reads");
    assert_eq!(
        codec.to_json(&value, &result).expect("writes"),
        json!({"Ok": []})
    );
}
