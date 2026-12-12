//! Messages of error values in dynamic values: the doc lines of enum variants, filled in from the value.

use crate::{ApiBundleOwned, FieldsOwned, FieldsValueOwned, TypeOwned, ValueOwned};
use ww_numeric::NumericValue;

impl ValueOwned {
    /// The first doc line of the variant of an enum value of type `ty`, without the final period, with `{field}`
    /// (and `{field:#x}` for integers) filled in from the value: `In use by USART2` for
    /// `/// In use by {by}.`. A placeholder whose field is an empty string is dropped together with the `: ` or
    /// ` on ` before it (`Refused` for `/// Refused: {reason}.`). A field that is itself an enum with a documented
    /// variant is that variant's message, as its `Display` prints it: `In use by the LEDs` for `/// In use by
    /// {by}.` with `by` a `/// the LEDs` variant. `None` for other values and undocumented variants.
    pub fn doc_message(&self, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<String> {
        message(self, ty, bundle, 0)
    }
}

/// Nesting of enums in enums [ValueOwned::doc_message] follows: a type from a device can be recursive.
const MAX_DEPTH: usize = 16;

fn message(
    value: &ValueOwned,
    ty: &TypeOwned,
    bundle: &ApiBundleOwned,
    depth: usize,
) -> Option<String> {
    let (TypeOwned::Enum(item_enum), ValueOwned::Enum { variant, fields }) =
        (ty.get_in_line(bundle).ok()?, value)
    else {
        return None;
    };
    let def = item_enum.variants.iter().find(|v| &v.ident == variant)?;
    let line = def.docs.first()?.trim();
    let line = line.strip_suffix('.').unwrap_or(line);
    let (FieldsValueOwned::Named(named), FieldsOwned::Named(defs)) = (fields, &def.fields) else {
        return Some(fill(line, &[]));
    };
    let texts: Vec<(String, Text)> = named
        .iter()
        .map(|(name, v)| {
            let nested = defs
                .iter()
                .find(|d| d.ident.as_deref() == Some(name))
                .filter(|_| depth < MAX_DEPTH)
                .and_then(|d| message(v, &d.ty, bundle, depth + 1));
            (name.clone(), nested.map_or(Text::Value(v), Text::Message))
        })
        .collect();
    Some(fill(line, &texts))
}

/// A field in a message: its own message when it is an enum with one, else its value.
enum Text<'v> {
    Message(String),
    Value(&'v ValueOwned),
}

impl Text<'_> {
    fn render(&self, hex: bool) -> String {
        match self {
            Text::Message(text) => text.clone(),
            Text::Value(v) => format_value(v, hex),
        }
    }
}

/// `{name}` and `{name:#x}` in `template` replaced with the value of field `name`, unknown names kept as written.
fn fill(template: &str, fields: &[(String, Text<'_>)]) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let Some(len) = rest[start..].find('}') else {
            break;
        };
        let placeholder = &rest[start + 1..start + len];
        let (name, hex) = match placeholder.strip_suffix(":#x") {
            Some(name) => (name, true),
            None => (placeholder, false),
        };
        let value = fields.iter().find(|(n, _)| n == name).map(|(_, v)| v);
        let before = &rest[..start];
        match value.map(|v| v.render(hex)) {
            Some(text) if text.is_empty() => {
                let before = before
                    .strip_suffix(": ")
                    .or_else(|| before.strip_suffix(" on "))
                    .or_else(|| before.strip_suffix(" by "))
                    .unwrap_or(before);
                out.push_str(before);
            }
            Some(text) => {
                out.push_str(before);
                out.push_str(&text);
            }
            None => out.push_str(&rest[..start + len + 1]),
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    out
}

fn format_value(value: &ValueOwned, hex: bool) -> String {
    match value {
        ValueOwned::String(s) => s.clone(),
        ValueOwned::Bool(b) => b.to_string(),
        ValueOwned::Char(c) => c.to_string(),
        // without its type: the mask, bit n the variant with discriminant n
        ValueOwned::EnumSet(mask) => format!("{mask:#b}"),
        ValueOwned::Numeric(n) => match (integer(n), hex) {
            (Some(i), true) => format!("{i:#x}"),
            (Some(i), false) => i.to_string(),
            (None, _) => format!("{n:?}"),
        },
        other => format!("{other:?}"),
    }
}

fn integer(n: &NumericValue) -> Option<i128> {
    n.to_i128()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Text<'static> {
        Text::Message(v.into())
    }

    static CODE: ValueOwned = ValueOwned::Numeric(NumericValue::U32(42));

    #[test]
    fn fills_placeholders() {
        let fields = vec![
            ("by".to_string(), s("USART2")),
            ("code".into(), Text::Value(&CODE)),
        ];
        assert_eq!(fill("In use by {by}", &fields), "In use by USART2");
        assert_eq!(
            fill("Hardware fault {code:#x}", &fields),
            "Hardware fault 0x2a"
        );
        assert_eq!(
            fill("Fault {code} of {missing}", &fields),
            "Fault 42 of {missing}"
        );
        let empty = vec![("reason".to_string(), s("")), ("rail".into(), s(""))];
        assert_eq!(fill("Refused: {reason}", &empty), "Refused");
        assert_eq!(fill("No power on {rail}", &empty), "No power");
    }
}
