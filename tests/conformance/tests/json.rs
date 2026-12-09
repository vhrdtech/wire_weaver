//! The JSON codec of `ww_json` (INT-14) on every case of the corpus: the corpus value through the structural form
//! and back, then through the natural form (quantities as text, bytes as hex, big integers as strings) and back.
//! Every value the codec writes validates against the JSON Schema of its type (INT-15). The scaled form (INT-19) reads
//! back into what the natural form does, and validates against its own schema.

use conformance::corpus::{self, Direction};
use conformance::dynamic::{bundle, method_args, property_ty};
use std::collections::HashMap;
use ww_json::Codec;
use ww_json::schema::{SchemaError, args_schema, type_schema};
use ww_self::{TypeOwned, ValueOwned};

/// NaN equals nothing, also itself: a value holding one compares by its Debug text (NUM-19).
fn same(a: &ValueOwned, b: &ValueOwned) -> bool {
    a == b || format!("{a:?}") == format!("{b:?}")
}

#[test]
fn every_case_round_trips() {
    let bundle = bundle();
    let raw = Codec::new(bundle).raw();
    let natural = Codec::new(bundle);
    let scaled = Codec::new(bundle).scaled();
    let (mut checked, mut args_checked, mut rescaled) = (0, 0, 0);
    let mut validators: HashMap<String, jsonschema::Validator> = HashMap::new();
    let mut scaled_validators: HashMap<String, jsonschema::Validator> = HashMap::new();
    let mut inexact = vec![];
    for case in corpus::load().cases {
        if case.value.is_null() && case.direction == Direction::Reject {
            continue;
        }
        if let Some(ty) = property_ty(&case.ty) {
            let Ok(value) = raw.from_json(&case.value, ty) else {
                // a value that doesn't encode is refused by the codec too (over a `MaxLen`)
                assert_eq!(case.direction, Direction::RejectValue, "{}", case.name);
                continue;
            };
            // the structural form: the corpus value itself
            let json = raw
                .to_json(&value, ty)
                .unwrap_or_else(|e| panic!("{}: {e}", case.name));
            let back = raw
                .from_json(&json, ty)
                .unwrap_or_else(|e| panic!("{}: {e}", case.name));
            assert!(same(&value, &back), "{}: {json}", case.name);
            // the natural form
            let json = natural
                .to_json(&value, ty)
                .unwrap_or_else(|e| panic!("{}: {e}", case.name));
            let back = match natural.from_json(&json, ty) {
                Ok(back) => back,
                // read from a device of a newer version, written back to none (a scale this host doesn't know)
                Err(_) if case.direction == Direction::Decode => continue,
                Err(e) => panic!("{}: {e}\n{json}", case.name),
            };
            // a `ww_si::Quantity` stores any number type and its text is read as an `i32` or an `f32`: the same
            // quantity, so the same JSON, but another number type than the corpus value's
            if !same(&value, &back) {
                inexact.push(case.name.clone());
            }
            assert_eq!(
                natural.to_json(&back, ty).unwrap(),
                json,
                "{}: stable",
                case.name
            );
            // the schema of the type describes what the codec wrote
            let validator = validators.entry(case.ty.clone()).or_insert_with(|| {
                let schema = type_schema(ty, bundle).unwrap_or_else(|e| panic!("{}: {e}", case.ty));
                jsonschema::validator_for(&schema)
                    .unwrap_or_else(|e| panic!("{}: not a schema: {e}\n{schema:#}", case.ty))
            });
            if let Err(e) = validator.validate(&json) {
                panic!(
                    "{}: {json} is not valid against the schema of {}: {e}",
                    case.name, case.ty
                );
            }
            // the scaled form: what the natural form reads back, valid against the scaled codec's schema
            let scaled_json = scaled
                .to_json(&value, ty)
                .unwrap_or_else(|e| panic!("{}: {e}", case.name));
            let scaled_back = scaled
                .from_json(&scaled_json, ty)
                .unwrap_or_else(|e| panic!("{}: {e}\n{scaled_json}", case.name));
            assert!(same(&back, &scaled_back), "{}: {scaled_json}", case.name);
            rescaled += usize::from(scaled_json != json);
            let validator = scaled_validators
                .entry(case.ty.clone())
                .or_insert_with(|| schema_validator(case.ty.as_str(), scaled.type_schema(ty)));
            if let Err(e) = validator.validate(&scaled_json) {
                panic!(
                    "{}: {scaled_json} is not valid against the scaled schema of {}: {e}",
                    case.name, case.ty
                );
            }
            checked += 1;
        } else if let Some(defs) = method_args(&case.ty) {
            let Ok(values) = raw.root("args").args_from_json(&case.value, defs) else {
                assert_eq!(case.direction, Direction::RejectValue, "{}", case.name);
                continue;
            };
            let json = natural
                .root("args")
                .args_to_json(&values, defs)
                .unwrap_or_else(|e| panic!("{}: {e}", case.name));
            let back = natural
                .root("args")
                .args_from_json(&json, defs)
                .unwrap_or_else(|e| panic!("{}: {e}\n{json}", case.name));
            assert!(
                values.len() == back.len() && values.iter().zip(&back).all(|(a, b)| same(a, b)),
                "{}: {json}",
                case.name
            );
            let validator = validators.entry(case.ty.clone()).or_insert_with(|| {
                let schema =
                    args_schema(defs, bundle).unwrap_or_else(|e| panic!("{}: {e}", case.ty));
                jsonschema::validator_for(&schema)
                    .unwrap_or_else(|e| panic!("{}: not a schema: {e}\n{schema:#}", case.ty))
            });
            if let Err(e) = validator.validate(&json) {
                panic!(
                    "{}: {json} is not valid against the schema of the arguments: {e}",
                    case.name
                );
            }
            let scaled_json = scaled
                .root("args")
                .args_to_json(&values, defs)
                .unwrap_or_else(|e| panic!("{}: {e}", case.name));
            let scaled_back = scaled
                .root("args")
                .args_from_json(&scaled_json, defs)
                .unwrap_or_else(|e| panic!("{}: {e}\n{scaled_json}", case.name));
            assert!(
                back.len() == scaled_back.len()
                    && back.iter().zip(&scaled_back).all(|(a, b)| same(a, b)),
                "{}: {scaled_json}",
                case.name
            );
            let validator = scaled_validators
                .entry(case.ty.clone())
                .or_insert_with(|| schema_validator(case.ty.as_str(), scaled.args_schema(defs)));
            if let Err(e) = validator.validate(&scaled_json) {
                panic!(
                    "{}: {scaled_json} is not valid against the scaled schema of the arguments: {e}",
                    case.name
                );
            }
            args_checked += 1;
        }
    }
    assert!(checked > 300, "{checked} cases through the property types");
    assert!(args_checked > 0, "{args_checked} cases through arguments");
    assert!(
        rescaled > 0,
        "{rescaled} values in another prefix when scaled"
    );
    eprintln!(
        "{checked} values, {args_checked} argument lists; other number type, same quantity: {inexact:?}"
    );
    // a codec's redundant code (μ-law's negative zero) is written as the value it means, and encodes to the main code
    let quantity_types = ["stdlib.si.", "stdlib.timebase."];
    for name in &inexact {
        assert!(
            quantity_types.iter().any(|p| name.starts_with(p)),
            "{name}: reads back as another value"
        );
    }
}

fn schema_validator(
    ty: &str,
    schema: Result<serde_json::Value, SchemaError>,
) -> jsonschema::Validator {
    let schema = schema.unwrap_or_else(|e| panic!("{ty}: {e}"));
    jsonschema::validator_for(&schema)
        .unwrap_or_else(|e| panic!("{ty}: not a schema: {e}\n{schema:#}"))
}

#[test]
fn types_resolve() {
    // a type that is not in the model has no JSON form to guess
    let _: Option<&TypeOwned> = property_ty("no_such_type");
}
