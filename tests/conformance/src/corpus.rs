//! `corpus.json`: the cases, read the same way by every runner (this crate and `tests/conformance_py`'s
//! `tests/test_conformance.py`).

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The consumers, in report order.
pub const CONSUMERS: [&str; 6] = ["derive", "borrowed", "dynamic", "explain", "python", "c"];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Corpus {
    /// What the file is, for a person opening it.
    #[serde(rename = "_about")]
    pub about: Vec<String>,
    pub cases: Vec<Case>,
    /// Conversions of a stored number to another scale and storage (STD-63), checked by [crate::requantize].
    #[serde(default)]
    pub requantize: Vec<RequantizeCase>,
    /// Signatures of definitions (EVO-69), checked by [crate::signature].
    #[serde(default)]
    pub signatures: Vec<SignatureCase>,
    /// Cases removed together with the wire feature they covered: the frozen golden bytes guard (TEST-24) lets a sealed
    /// case disappear only when it is named here. Its name stays taken.
    #[serde(default)]
    pub withdrawn: Vec<Withdrawn>,
}

/// A case taken out of the corpus, see [Corpus::withdrawn].
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Withdrawn {
    /// The case's name as it was.
    pub name: String,
    /// `"ID / reason"`: the `FEATURES.md` item that went and why its bytes never need decoding.
    pub reason: String,
    /// The feature was in a release, so its removal is a wire break: `reason` names the `EVO-n` item of it.
    #[serde(default)]
    pub released: bool,
}

/// A number in one scale and storage converted to another with a named rounding and overflow policy: every consumer
/// gives `result` (STD-63).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequantizeCase {
    /// Unique among the requantize cases, `requantize.what`.
    pub name: String,
    /// The typed conversion of the derive, by its id in `tests/conformance/src/requantize.rs`.
    pub conversion: String,
    /// The quotient of the scales, from over to, in the corpus form of a `magnitude` case.
    pub factor: serde_json::Value,
    /// The target storage: `u8`..`u64`, `i8`..`i64`, `f32`, `f64`.
    pub to: String,
    /// The stored number converted (an integer, or a float for a float storage).
    pub value: serde_json::Value,
    /// `truncate`, `floor`, `ceil`, `nearest_even`, `nearest_away`.
    pub rounding: String,
    /// `checked`, `saturate`, `wrap`.
    pub overflow: String,
    /// The stored number after it, `null` for no value (a checked overflow).
    pub result: serde_json::Value,
    /// Consumers that can't run this case yet: consumer -> why, with the FEATURES.md id that will fix it.
    #[serde(default)]
    pub gaps: BTreeMap<String, String>,
    #[serde(default)]
    pub note: Option<String>,
    /// A deliberate change of `result` (TEST-24): `"STD-n / reason"`, as `wire_change` of a case.
    #[serde(default)]
    pub wire_change: Option<String>,
}

impl RequantizeCase {
    pub fn gap(&self, consumer: &str) -> Option<&str> {
        self.gaps.get(consumer).map(String::as_str)
    }
}

/// The two signatures of a definition of `conformance_api` (EVO-69): what a `Skipped*` location of the API model
/// holds, so devices, hosts and snapshots name it by the same bytes. Only `ww_self` calculates them, every consumer
/// goes through it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignatureCase {
    /// Unique among the signature cases, `signature.what`.
    pub name: String,
    /// `type Name` or `trait Name`: the definition in the API model of `conformance_api`.
    pub definition: String,
    /// The shape signature as hex, `?` until the test prints it.
    pub shape: String,
    /// The signature with docs as hex, `?` until the test prints it.
    pub with_docs: String,
    #[serde(default)]
    pub note: Option<String>,
    /// A deliberate change of `shape` or `with_docs` (TEST-24): `"EVO-n / reason"`, as `wire_change` of a case.
    #[serde(default)]
    pub wire_change: Option<String>,
}

/// The consumers a requantize case goes through: the explainer shows bytes, it converts nothing.
pub const REQUANTIZE_CONSUMERS: [&str; 4] = ["derive", "dynamic", "python", "c"];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    /// Unique, `area.what`: `int.u8.max`, `enum.unknown_variant`.
    pub name: String,
    /// The property of `conformance_api::Conformance` with the type of this case (`u8`, `shape`), or the Rust type
    /// name of one that isn't in the API model (`HeadTail`).
    #[serde(rename = "type")]
    pub ty: String,
    /// The value, in the form `wire_weaver_py` uses (`docs/serdes/conformance.md`). `null` for `reject` cases.
    #[serde(default)]
    pub value: serde_json::Value,
    /// The golden bytes as hex (spaces allowed), none for `reject_value` cases, `?` until `CONFORMANCE=update` fills
    /// them in.
    #[serde(default)]
    pub bytes: String,
    /// The golden bytes are those of another case (`CONFORMANCE=update` copies them): old data for an evolved type,
    /// a newer variant for an older reader.
    #[serde(default)]
    pub bytes_from: Option<String>,
    #[serde(default)]
    pub direction: Direction,
    /// Consumers that can't express this case yet: consumer -> why, with the FEATURES.md id that will fix it.
    #[serde(default)]
    pub gaps: BTreeMap<String, String>,
    /// What the case checks, when the name doesn't say it all.
    #[serde(default)]
    pub note: Option<String>,
    /// For a case of a codec's `Coded` type (LVL-6): the stored number of the `Fixed` its code means, checked by
    /// [crate::codec] against the typed `Codec::decode` and against the codec's definition in the model.
    #[serde(default)]
    pub decoded: Option<i64>,
    /// The code `decoded` encodes back to (nearest-even), when not the case's own: the redundant negative zero of
    /// μ-law encodes to the positive one.
    #[serde(default)]
    pub encodes_to: Option<i64>,
    /// For a case of a codec with a transfer curve (STD-112): the light its code means, in the curve's unit, where it
    /// is an integer (PQ's black and white); checked against the typed `light_exact` and the model's curve. A case
    /// without it means a light that is no rational.
    #[serde(default)]
    pub light: Option<i64>,
    /// A deliberate wire break (TEST-24, `docs/serdes/conformance.md`): `"EVO-n / reason"`. Without it, the frozen
    /// bytes guard fails when this case's `bytes`, `direction` or `bytes_from` differ from what they were at the
    /// merge base with main; with it, the change is accepted, but still needs the matching EVO item and a
    /// `**Breaking:**` entry in the crate's CHANGELOG.
    #[serde(default)]
    pub wire_change: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// `value` encodes to `bytes` and `bytes` decode to `value`.
    #[default]
    Both,
    /// `bytes` decode to `value`, but `value` encodes to something else: old data read by a newer type, a variant
    /// from a newer version read as unknown.
    Decode,
    /// `bytes` don't decode (malformed, a variant compiled out); `value` is `null`.
    Reject,
    /// `value` doesn't encode (over a `MaxLen` bound); `bytes` is empty.
    RejectValue,
}

/// Golden bytes still to come, filled in by `CONFORMANCE=update`.
const TO_FILL: &str = "\"bytes\": \"?\"";

impl Case {
    /// The golden bytes are still to come (`"bytes": "?"`).
    pub fn to_fill(&self) -> bool {
        self.bytes == "?"
    }

    pub fn golden(&self) -> Vec<u8> {
        assert!(
            !self.to_fill(),
            "case '{}' has no golden bytes yet: just conformance-update",
            self.name
        );
        let hex: String = self.bytes.split_whitespace().collect();
        hex::decode(&hex).unwrap_or_else(|e| panic!("{}: bytes are not hex: {e}", self.name))
    }

    pub fn gap(&self, consumer: &str) -> Option<&str> {
        self.gaps.get(consumer).map(String::as_str)
    }
}

pub fn path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus.json")
}

pub fn load() -> Corpus {
    let text = std::fs::read_to_string(path()).expect("tests/conformance/corpus.json");
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("corpus.json: {e}"))
}

/// Index of the first differing byte, or the shorter length.
pub fn first_diff(a: &[u8], b: &[u8]) -> usize {
    a.iter()
        .zip(b)
        .position(|(x, y)| x != y)
        .unwrap_or(a.len().min(b.len()))
}

/// `case 'x', consumer: ...` with the first differing byte.
pub fn bytes_mismatch(got: &[u8], want: &[u8]) -> String {
    let at = first_diff(got, want);
    format!(
        "bytes differ at byte {at}: got {} ({} bytes), golden {} ({} bytes)",
        hex::encode(got),
        got.len(),
        hex::encode(want),
        want.len()
    )
}

/// `CONFORMANCE=update`: the golden bytes of every case that has them still to come (`"bytes": "?"`), from the
/// derive or from the case named in `bytes_from`. The file is edited in place, everything else is kept as written.
pub fn fill_in_bytes(derive: &crate::derive::Derive) {
    let path = path();
    let mut text = std::fs::read_to_string(&path).expect("corpus.json");
    let corpus = load();
    let encoded = |name: &str| -> Vec<u8> {
        let typed = derive
            .get(name)
            .unwrap_or_else(|| panic!("case '{name}' is not in derive.rs"));
        (typed.encode)()
            .unwrap_or_else(|e| panic!("case '{name}': the derive can't encode it: {e}"))
    };
    let mut fills = vec![];
    for case in &corpus.cases {
        if !case.to_fill() {
            continue;
        }
        let bytes = match &case.bytes_from {
            Some(from) => {
                let other = corpus.cases.iter().find(|c| &c.name == from);
                match other {
                    Some(o) if !o.to_fill() => o.golden(),
                    Some(_) => encoded(from),
                    None => panic!("case '{}': bytes_from '{from}' is no case", case.name),
                }
            }
            None => encoded(&case.name),
        };
        fills.push(hex::encode(bytes));
    }
    for hex in fills {
        let at = text
            .find(TO_FILL)
            .expect("one placeholder per case to fill");
        text.replace_range(at..at + TO_FILL.len(), &format!("\"bytes\": \"{hex}\""));
    }
    std::fs::write(&path, text).expect("corpus.json");
}
