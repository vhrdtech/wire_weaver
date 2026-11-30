//! The report, `docs/serdes/conformance_matrix.md`: every case and what each consumer does with it, from the corpus
//! and its gap marks (the consumer tests check the marks are true, Python's too).

use crate::corpus::{CONSUMERS, Corpus, Direction, REQUANTIZE_CONSUMERS};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

pub fn path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/serdes/conformance_matrix.md")
}

/// The FEATURES.md id a gap reason names, the last `(XX-n)` in it.
fn gap_id(reason: &str) -> Option<&str> {
    let start = reason.rfind('(')?;
    let id = reason[start + 1..].strip_suffix(')')?;
    id.split_once('-')
        .filter(|(area, n)| {
            area.chars().all(|c| c.is_ascii_uppercase()) && n.chars().all(|c| c.is_ascii_digit())
        })
        .map(|_| id)
}

/// The page's front matter, title and how to read its tables.
const INTRO: &str = "---
level: nomicon
---

# Conformance matrix

<!-- Generated from tests/conformance/corpus.json by `just conformance-update`, do not edit. -->

The [conformance corpus](conformance.md) is a set of values with their [[golden bytes]]. Several implementations of the
[[wire format]] run it, and this page shows what each of them does with each case. A cell holds one of four marks:

| Mark | Meaning |
|---|---|
| ✅ | The consumer does what the case's direction asks: it encodes to the golden bytes and decodes them back, or only decodes or rejects them. |
| gap | The consumer can't run the case yet. The mark names the item of the feature tracker that closes the gap. |
| reader only | The consumer decodes the case but can't encode it. |
| by design | The consumer behaves differently on purpose. |

The tests fail when a mark is missing, and when a consumer passes a case that carries a mark.

";

pub fn render(corpus: &Corpus) -> String {
    let mut out = String::new();
    let n = corpus.cases.len();
    out.push_str(INTRO);
    let _ = writeln!(out, "| Consumer | Cases run | Gaps |\n|---|---|---|");
    for consumer in CONSUMERS {
        let gaps = corpus
            .cases
            .iter()
            .filter(|c| c.gap(consumer).is_some())
            .count();
        let _ = writeln!(out, "| {consumer} | {} of {n} | {gaps} |", n - gaps);
    }
    let _ = writeln!(
        out,
        "\n| Case | Type | Direction | {} |\n|---|---|---|{}",
        CONSUMERS.join(" | "),
        "---|".repeat(CONSUMERS.len())
    );
    for case in &corpus.cases {
        let direction = match case.direction {
            Direction::Both => "both",
            Direction::Decode => "decode",
            Direction::Reject => "reject",
            Direction::RejectValue => "reject value",
        };
        let cells: Vec<String> = CONSUMERS
            .iter()
            .map(|c| match case.gap(c) {
                None => "✅".into(),
                Some(reason) => {
                    let id = gap_id(reason).unwrap_or("-");
                    if reason.starts_with("by design") {
                        format!("by design ({id})")
                    } else if reason.starts_with("reader only") {
                        format!("reader only ({id})")
                    } else {
                        format!("gap {id}")
                    }
                }
            })
            .collect();
        let _ = writeln!(
            out,
            "| `{}` | `{}` | {direction} | {} |",
            case.name,
            case.ty,
            cells.join(" | ")
        );
    }
    if !corpus.requantize.is_empty() {
        let _ = writeln!(
            out,
            "\n## Requantize\n\nA requantize case converts a stored number to another scale and storage, with a \
             named rounding and overflow policy (STD-63, [Rounding and overflow](../std_library/rounding.md)). Every \
             consumer gives the result, or `none` for no value.\n\n| Case | Conversion | Value | Rounding | Overflow | Result | {} |\n|---|---|---|---|---|---|{}",
            REQUANTIZE_CONSUMERS.join(" | "),
            "---|".repeat(REQUANTIZE_CONSUMERS.len())
        );
        for case in &corpus.requantize {
            let cells: Vec<String> = REQUANTIZE_CONSUMERS
                .iter()
                .map(|c| match case.gap(c) {
                    None => "✅".into(),
                    Some(reason) => format!("gap {}", gap_id(reason).unwrap_or("-")),
                })
                .collect();
            let result = if case.result.is_null() {
                "none".to_string()
            } else {
                case.result.to_string()
            };
            let _ = writeln!(
                out,
                "| `{}` | {} | {} | {} | {} | {result} | {} |",
                case.name,
                case.conversion,
                case.value,
                case.rounding,
                case.overflow,
                cells.join(" | ")
            );
        }
    }
    if !corpus.signatures.is_empty() {
        let _ = writeln!(
            out,
            "\n## Signatures\n\nA signature case gives the [[shape signature]] of a definition and its signature \
             with docs (EVO-69). By them a device leaves the definition out of its [[introspection]] data, and a \
             host or a [[snapshot]] finds it again. Only `ww_self` calculates them.\n\n| Case | Definition | Shape | With docs |\n|---|---|---|---|"
        );
        for case in &corpus.signatures {
            let _ = writeln!(
                out,
                "| `{}` | `{}` | `{}` | `{}` |",
                case.name, case.definition, case.shape, case.with_docs
            );
        }
    }
    // every reason once, with its cases
    let mut reasons: BTreeMap<(&str, &str), Vec<&str>> = BTreeMap::new();
    let gaps = corpus
        .cases
        .iter()
        .map(|c| (&c.name, &c.gaps))
        .chain(corpus.requantize.iter().map(|c| (&c.name, &c.gaps)));
    for (name, case_gaps) in gaps {
        for (consumer, reason) in case_gaps {
            reasons
                .entry((consumer.as_str(), reason.as_str()))
                .or_default()
                .push(name);
        }
    }
    let _ = writeln!(
        out,
        "\n## Gaps\n\nEach row is one reason that a consumer gives for its gap marks, with the cases that carry \
         it.\n\n| Consumer | Reason | Cases |\n|---|---|---|"
    );
    for ((consumer, reason), names) in reasons {
        let _ = writeln!(
            out,
            "| {consumer} | {reason} | {} |",
            names
                .iter()
                .map(|n| format!("`{n}`"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let wire_changes: Vec<_> = corpus
        .cases
        .iter()
        .filter_map(|c| c.wire_change.as_deref().map(|w| (c.name.as_str(), w)))
        .collect();
    if !wire_changes.is_empty() {
        let _ = writeln!(
            out,
            "\n## Wire changes\n\nThe frozen [[golden bytes]] guard (TEST-24) accepts these cases as deliberate breaks. \
             Each one has its `EVO-n` item and a `**Breaking:**` CHANGELOG entry.\n\n| Case | Change |\n|---|---|"
        );
        for (name, reason) in wire_changes {
            let _ = writeln!(out, "| `{name}` | {reason} |");
        }
    }
    out
}
