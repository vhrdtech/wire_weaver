//! Names and text in the printed source: identifiers checked, docs, and the paths of types.
//!
//! A type is first written as its whole path between two marks. Once a module's text is complete, [finish] knows every
//! path in it, and shortens the ones that a `use` line can bring in without a clash.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail};

/// Around the path of a type, shortened by [finish] where it can.
const PATH: (char, char) = ('\u{1}', '\u{2}');
/// Around a path that the grammar takes only as one segment: an array's index type, a unit's system.
const SEGMENT: (char, char) = ('\u{3}', '\u{4}');

/// Names that the crate walker reads as a type of the wire format whatever they are defined as, besides the integers
/// of [is_bits_name].
const WIRE_NAMES: &[&str] = &[
    "bool",
    "char",
    "Nibble",
    "nib",
    "u128",
    "i128",
    "UNib32",
    "unib32",
    "INib32",
    "inib32",
    "UVlq32",
    "uvlq32",
    "UVlq32Backfill",
    "UVlq64",
    "uvlq64",
    "UN",
    "un",
    "IN",
    "f16",
    "f32",
    "f64",
    "ULeb32",
    "uleb32",
    "ULeb64",
    "uleb64",
    "ULeb128",
    "uleb128",
    "ILeb32",
    "ileb32",
    "ILeb64",
    "ileb64",
    "ILeb128",
    "ileb128",
    "String",
    "str",
    "Vec",
    "RefVec",
    "MaxLen",
    "ArrayString",
    "ArrayVec",
    "Option",
    "Result",
    "Series",
    "SeriesOwned",
    "Box",
    "RefBox",
];

/// Names of the standard prelude that the printed source uses by themselves.
const STD_NAMES: &[&str] = &[
    "Some",
    "None",
    "Ok",
    "Err",
    "Default",
    "Clone",
    "Copy",
    "Debug",
    "PartialEq",
    "Self",
];

/// Paths that `use ww_api::prelude::*` brings in.
const PRELUDE: &[&str] = &[
    "ww_api::ww_error::CommonError",
    "ww_api::ww_error::Detail",
    "ww_api::ww_version::FullVersion",
];

const KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "do", "dyn",
    "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in", "let",
    "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref", "return",
    "static", "struct", "trait", "true", "try", "type", "typeof", "unsafe", "unsized", "use",
    "virtual", "where", "while", "yield",
];

/// A mark for the type at `path` (`ww_si::units::Volt`, `crate::Mode`).
pub(super) fn path(path: &str) -> String {
    format!("{}{path}{}", PATH.0, PATH.1)
}

/// As [path], where the source takes one segment only: [finish] always brings it in with a `use`.
pub(super) fn segment(path: &str) -> String {
    format!("{}{path}{}", SEGMENT.0, SEGMENT.1)
}

/// `u7`, `U7`, `ub7`, `I12`: an integer of so many bits.
fn is_bits_name(name: &str) -> bool {
    let name = name.to_lowercase();
    let bits = ["ub", "u", "ib", "i"]
        .iter()
        .find_map(|p| name.strip_prefix(p));
    bits.is_some_and(|bits| bits.parse::<u8>().is_ok())
}

/// Whether a definition of this name can't be told from a type of the wire format.
pub(super) fn is_wire_name(name: &str) -> bool {
    WIRE_NAMES.contains(&name) || is_bits_name(name)
}

/// `name` as it is written in Rust. It comes from the device, so anything but an identifier is refused.
pub(super) fn ident(name: &str) -> Result<String> {
    let bare = name.strip_prefix("r#").unwrap_or(name);
    let mut chars = bare.chars();
    let is_ident = chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
        && chars.all(|c| c == '_' || c.is_alphanumeric());
    if !is_ident || matches!(bare, "_" | "self" | "Self" | "super" | "crate") {
        bail!("{name:?} is not a name that Rust source can have");
    }
    Ok(if KEYWORDS.contains(&bare) {
        format!("r#{bare}")
    } else {
        bare.to_owned()
    })
}

/// The name of a crate as a path names it.
pub(super) fn crate_ident(name: &str) -> Result<String> {
    ident(&name.replace('-', "_"))
}

/// `lines` as doc comments, one per line. A line with control characters, a line break among them, is written as
/// an escaped string, so that a device's text never becomes code. It starts with the space that a `/// line` has: the
/// macros take the indent that all lines share off each of them.
pub(super) fn docs(lines: &[String]) -> String {
    lines
        .iter()
        .map(|line| {
            if line.chars().any(char::is_control) {
                format!("#[doc = {:?}]\n", format!(" {line}"))
            } else if line.is_empty() {
                "///\n".to_owned()
            } else {
                format!("/// {line}\n")
            }
        })
        .collect()
}

/// Rust text of the model (a `#[default]`, a value of `#[safe(..)]`): one expression that ends where its text ends.
/// Text that could close the attribute around it or start a comment is refused.
pub(super) fn expression(text: &str) -> Result<String> {
    let refused = || anyhow::anyhow!("{text:?} is not one Rust expression");
    let mut open = vec![];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => loop {
                match chars.next().ok_or_else(refused)? {
                    '\\' => {
                        chars.next();
                    }
                    '"' => break,
                    c if c.is_control() => return Err(refused()),
                    _ => {}
                }
            },
            // a character: a lifetime, which no value has, never closes
            '\'' => {
                if chars.next().ok_or_else(refused)? == '\\' {
                    chars.next();
                }
                let closes = |c: char| c == '\'';
                let inner_max = "u{10ffff}".len();
                if !chars.by_ref().take(inner_max).any(closes) {
                    return Err(refused());
                }
            }
            '(' => open.push(')'),
            '[' => open.push(']'),
            '{' => open.push('}'),
            ')' | ']' | '}' if open.pop() != Some(c) => return Err(refused()),
            '/' if matches!(chars.peek(), Some('/' | '*')) => return Err(refused()),
            ';' | '#' => return Err(refused()),
            c if c.is_control() => return Err(refused()),
            _ => {}
        }
    }
    if !open.is_empty() || text.trim().is_empty() {
        return Err(refused());
    }
    Ok(text.trim().to_owned())
}

/// The type an expression starts with by a name alone, and what follows its `::`: `Voltage` and ` bounded (0)` of
/// `Voltage :: bounded (0)`.
pub(super) fn leading_type(text: &str) -> Option<(&str, &str)> {
    let (first, rest) = text.split_once("::")?;
    let first = first.trim();
    let is_type =
        first.starts_with(|c: char| c.is_uppercase()) && ident(first).is_ok_and(|i| i == first);
    is_type.then_some((first, rest))
}

/// The path that a type starts with, when it starts with a mark: `ww_si::Fixed` of a `Fixed<Volt, Milli, u16>`.
pub(super) fn leading_path(ty: &str) -> Option<&str> {
    let (path, _) = ty.strip_prefix(PATH.0)?.split_once(PATH.1)?;
    Some(path)
}

/// What a module defines itself.
#[derive(Default)]
pub(super) struct Own {
    /// Its types and traits, their name by their whole path (`crate::units::Line`).
    pub paths: BTreeMap<String, String>,
    /// Other names a `use` must not take: its modules and aliases.
    pub taken: BTreeSet<String>,
}

/// The `use` lines of a module and its text, with every mark replaced by a name.
pub(super) fn finish(text: &str, own: &Own) -> Result<(String, String)> {
    let marks = marks(text);
    let mut by_ident: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut must = BTreeSet::new();
    for (path, is_segment) in &marks {
        if own.paths.contains_key(*path) {
            continue;
        }
        by_ident.entry(last(path)).or_default().insert(path);
        // the walker can't follow a path into `core`, only a `use` of it
        if *is_segment || path.starts_with("core::") {
            must.insert(*path);
        }
    }
    let mut names: BTreeMap<&str, String> = BTreeMap::new();
    let is_own_or_std = |name: &str| {
        own.taken.contains(name)
            || own.paths.values().any(|own| own == name)
            || is_wire_name(name)
            || STD_NAMES.contains(&name)
    };
    // what a renamed type must not be called: the types above, and the ones renamed before it
    let mut in_use: BTreeSet<String> = by_ident.keys().map(|&ident| ident.to_owned()).collect();
    let mut uses: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (ident, paths) in by_ident {
        let is_taken = is_own_or_std(ident);
        let first_must = paths.iter().find(|p| must.contains(**p)).copied();
        let short =
            first_must.or_else(|| (paths.len() == 1).then(|| paths.first().copied()).flatten());
        for path in paths {
            let (module, _) = path.rsplit_once("::").unwrap_or(("crate", path));
            if !is_taken && short == Some(path) {
                if !PRELUDE.contains(&path) {
                    uses.entry(module.to_owned())
                        .or_default()
                        .push(ident.to_owned());
                }
                names.insert(path, ident.to_owned());
            } else if must.contains(path) {
                if path.starts_with("core::") {
                    bail!(
                        "the API has a type named `{ident}` of its own beside `{path}`, which a trait can't name both"
                    );
                }
                let mut renamed = format!("{ident}Type");
                let mut number = 1u32;
                while is_own_or_std(&renamed) || !in_use.insert(renamed.clone()) {
                    number += 1;
                    renamed = format!("{ident}Type{number}");
                }
                uses.entry(module.to_owned())
                    .or_default()
                    .push(format!("{ident} as {renamed}"));
                names.insert(path, renamed);
            } else {
                names.insert(path, path.to_owned());
            }
        }
    }
    let lines = uses
        .into_iter()
        .map(|(module, names)| format!("use {module}::{{{}}};\n", names.join(", ")))
        .collect();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, path, _, after)) = next_mark(rest) {
        out.push_str(before);
        out.push_str(
            own.paths
                .get(path)
                .or(names.get(path))
                .map_or(path, String::as_str),
        );
        rest = after;
    }
    out.push_str(rest);
    Ok((lines, out))
}

/// `Volt` of `ww_si::units::Volt`.
pub(super) fn last(path: &str) -> &str {
    path.rsplit_once("::").map_or(path, |(_, ident)| ident)
}

/// The first mark of `text`: the text before it, its path, whether it is a [SEGMENT], and the text after it.
fn next_mark(text: &str) -> Option<(&str, &str, bool, &str)> {
    let (before, rest) = text.split_once([PATH.0, SEGMENT.0])?;
    let is_segment = text
        .get(before.len()..)
        .is_some_and(|mark| mark.starts_with(SEGMENT.0));
    let (path, after) = rest.split_once([PATH.1, SEGMENT.1])?;
    Some((before, path, is_segment, after))
}

fn marks(text: &str) -> BTreeSet<(&str, bool)> {
    let mut found = BTreeSet::new();
    let mut rest = text;
    while let Some((_, path, is_segment, after)) = next_mark(rest) {
        found.insert((path, is_segment));
        rest = after;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_become_names_where_nothing_clashes() {
        let own = Own {
            paths: [("crate::Mode".to_owned(), "Mode".to_owned())].into(),
            taken: BTreeSet::new(),
        };
        let text = [
            path("crate::Mode"),
            path("ww_si::Fixed"),
            path("ww_si::units::Volt"),
            path("other::Volt"),
            path("other::Mode"),
            path("ww_api::ww_error::CommonError"),
        ]
        .join(" ");
        let (uses, text) = finish(&text, &own).unwrap();
        assert_eq!(uses, "use ww_si::{Fixed};\n");
        assert_eq!(
            text,
            "Mode Fixed ww_si::units::Volt other::Volt other::Mode CommonError"
        );
    }

    #[test]
    fn a_core_range_takes_the_name_before_a_bound() {
        let text = [path("ww_si::Range"), path("core::ops::Range")].join(" ");
        let (uses, text) = finish(&text, &Own::default()).unwrap();
        assert_eq!(uses, "use core::ops::{Range};\n");
        assert_eq!(text, "ww_si::Range Range");
    }

    #[test]
    fn an_index_type_is_always_one_segment() {
        let own = Own {
            paths: [("crate::Slot".to_owned(), "Slot".to_owned())].into(),
            taken: BTreeSet::new(),
        };
        let (uses, text) = finish(&segment("other::Slot"), &own).unwrap();
        assert_eq!(uses, "use other::{Slot as SlotType};\n");
        assert_eq!(text, "SlotType");
    }

    #[test]
    fn the_lines_of_a_doc_share_their_indent() {
        assert_eq!(
            docs(&["plain".into(), "a\tb".into()]),
            "/// plain\n#[doc = \" a\\tb\"]\n"
        );
    }

    #[test]
    fn index_types_of_one_name_are_numbered() {
        let own = Own {
            paths: [("crate::Slot".to_owned(), "Slot".to_owned())].into(),
            taken: ["SlotType2".to_owned()].into(),
        };
        let text = [segment("a::Slot"), segment("b::Slot"), segment("c::Slot")].join(" ");
        let (uses, text) = finish(&text, &own).unwrap();
        assert_eq!(
            uses,
            "use a::{Slot as SlotType};\nuse b::{Slot as SlotType3};\nuse c::{Slot as SlotType4};\n"
        );
        assert_eq!(text, "SlotType SlotType3 SlotType4");
    }

    #[test]
    fn a_devices_text_never_becomes_code() {
        assert_eq!(
            docs(&["a\nfn evil() {}".into()]),
            "#[doc = \" a\\nfn evil() {}\"]\n"
        );
        assert_eq!(docs(&["plain".into(), String::new()]), "/// plain\n///\n");
        for text in [
            "",
            "0)] fn evil() {} #[a(0",
            "0 // x",
            "{ a; b }",
            "\"open",
            "(0]",
            "&'a x",
        ] {
            assert!(expression(text).is_err(), "{text:?}");
        }
        for text in [
            "0",
            "Voltage :: bounded (0)",
            "Limits { low : 1 }",
            "\"a ) b\"",
            "')'",
            "'\\u{b0}'",
        ] {
            assert!(expression(text).is_ok(), "{text:?}");
        }
        for name in ["", "1a", "a b", "a::b", "self", "x;"] {
            assert!(ident(name).is_err(), "{name:?}");
        }
        assert_eq!(ident("type").unwrap(), "r#type");
        assert_eq!(ident("r#type").unwrap(), "r#type");
        assert_eq!(
            leading_type("Voltage :: bounded (0)"),
            Some(("Voltage", " bounded (0)"))
        );
        assert_eq!(leading_type("i8::MIN"), None);
    }
}
