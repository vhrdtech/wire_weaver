//! Settings groups of a crate (`#[derive(ww_settings::Settings)]`, EVO-87), for its snapshot: each struct with its
//! fields' slots and types, its retired slots and its defaults as text. The evolution checker compares them slot by
//! slot (`docs/evolution/rules_settings.md`); codegen never sees them, so introspection data stays as it was.

use super::crate_walker::{CrateContext, Scratch};
use super::ty::convert_fields;
use super::util::collect_docs;
use anyhow::{Context, Result, anyhow};
use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};
use quote::ToTokens;
use shrink_wrap::{ElementSize, UNib32};
use std::rc::Rc;
use syn::punctuated::Punctuated;
use syn::{Attribute, Fields, Item, ItemStruct, LitInt, Token};
use ww_self::{FieldsOwned, ItemStructOwned, SettingsGroupOwned};

/// Every settings group defined in `entry` (a crate root) and in its modules at any depth, `pub` or not, whose
/// `#[cfg]` holds: a group is stored whether other crates can name it or not. In the order of the source.
pub(super) fn collect(
    entry: &Rc<CrateContext>,
    scratch: &mut Scratch,
) -> Result<Vec<SettingsGroupOwned>> {
    let mut groups = vec![];
    let mut modules = vec![entry.clone()];
    while let Some(cx) = modules.pop() {
        for item in &cx.lib_rs_ast.items {
            if let Item::Struct(item_struct) = item
                && derives_settings(&item_struct.attrs)
                && cx.cfg_holds(&item_struct.attrs)
            {
                let group = convert(item_struct, &cx, scratch)
                    .with_context(|| format!("settings group {}", item_struct.ident))
                    .context(cx.err_context())?;
                groups.push(group);
            }
        }
        // depth first, in the order of the source
        let mut children = cx.child_modules(scratch)?;
        children.reverse();
        modules.extend(children);
    }
    Ok(groups)
}

/// `#[derive(.., Settings, ..)]` or `#[derive(ww_settings::Settings)]`.
fn derives_settings(attrs: &[Attribute]) -> bool {
    attrs
        .iter()
        .filter(|a| a.path().is_ident("derive"))
        .filter_map(|a| {
            a.parse_args_with(Punctuated::<syn::Path, Token![,]>::parse_terminated)
                .ok()
        })
        .flatten()
        .any(|path| path.segments.last().is_some_and(|s| s.ident == "Settings"))
}

fn convert(
    item_struct: &ItemStruct,
    cx: &CrateContext,
    scratch: &mut Scratch,
) -> Result<SettingsGroupOwned> {
    let ident = item_struct.ident.to_string();
    if !item_struct.generics.params.is_empty() {
        return Err(anyhow!("a settings group has no generic parameters"));
    }
    let Fields::Named(_) = &item_struct.fields else {
        return Err(anyhow!("a settings group has named fields"));
    };
    let (path, ident) = match cx.public_name(&ident, scratch) {
        Ok(public) => public,
        // stored all the same: known by the module it is declared in
        Err(_) => {
            let path = cx.module_names();
            ((!path.is_empty()).then_some(path), ident)
        }
    };
    let mut fields = convert_fields(&item_struct.fields, cx, scratch, false, &ident)?;
    let mut defaults = vec![];
    let FieldsOwned::Named(converted) = &mut fields else {
        unreachable!("named fields convert to named fields");
    };
    // `convert_fields` leaves `PhantomData` out: without one, its fields line up with the source's
    if converted.len() != item_struct.fields.len() {
        return Err(anyhow!("a settings group has no `PhantomData` fields"));
    }
    for (field, syn_field) in converted.iter_mut().zip(&item_struct.fields) {
        let (slot, default) = setting_attr(&syn_field.attrs).with_context(|| {
            format!(
                "field {}",
                syn_field
                    .ident
                    .as_ref()
                    .map_or(String::new(), |i| i.to_string())
            )
        })?;
        field.slot = Some(UNib32(slot));
        defaults.push(default);
    }
    let mut retired = retired_attr(&item_struct.attrs)?;
    retired.sort_unstable();
    Ok(SettingsGroupOwned {
        def: ItemStructOwned {
            instance_of: None,
            size: ElementSize::Unsized,
            crate_idx: scratch.root_bundle.find_crate_or_create(cx),
            docs: collect_docs(&item_struct.attrs),
            ident,
            generics: vec![],
            fields,
            sparse: false,
            path,
            extra: None,
        },
        retired: retired.into_iter().map(UNib32).collect(),
        defaults,
    })
}

/// A field's `#[setting(slot = N, default = <expr>)]`: the slot and the expression as [expr_text].
fn setting_attr(attrs: &[Attribute]) -> Result<(u32, String)> {
    let mut slot = None;
    let mut default = None;
    for attr in attrs.iter().filter(|a| a.path().is_ident("setting")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("slot") {
                slot = Some(meta.value()?.parse::<LitInt>()?.base10_parse::<u32>()?);
            } else if meta.path.is_ident("default") {
                let expr: syn::Expr = meta.value()?.parse()?;
                default = Some(expr_text(expr.to_token_stream()));
            } else {
                return Err(meta.error("expected `slot = N` or `default = <expr>`"));
            }
            Ok(())
        })?;
    }
    match (slot, default) {
        (Some(slot), Some(default)) => Ok((slot, default)),
        _ => Err(anyhow!(
            "every field of a settings group has #[setting(slot = N, default = <expr>)]"
        )),
    }
}

/// The slots of `#[settings(retired(a, b))]`, none without it.
fn retired_attr(attrs: &[Attribute]) -> Result<Vec<u32>> {
    let mut retired = vec![];
    for attr in attrs.iter().filter(|a| a.path().is_ident("settings")) {
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident("retired") {
                return Err(meta.error("expected `retired(..)`"));
            }
            let content;
            syn::parenthesized!(content in meta.input);
            let slots = Punctuated::<LitInt, Token![,]>::parse_terminated(&content)?;
            for slot in slots {
                retired.push(slot.base10_parse::<u32>()?);
            }
            Ok(())
        })?;
    }
    Ok(retired)
}

/// An expression written out on one line with the spaces rustfmt puts there (`MeterWindow::bounded(100)`,
/// `Config { gain: -2, mode: Mode::Fast }`), whatever the source's layout: the same expression gives the same text, for
/// a snapshot and for the checker's note on a changed default.
pub(crate) fn expr_text(tokens: TokenStream) -> String {
    let mut out = String::new();
    write_tokens(&mut out, tokens);
    out
}

/// What came before a token, deciding the space in front of it.
#[derive(Clone, Copy, PartialEq)]
enum Before {
    /// The start of a group, an operator or a separator: no space.
    Nothing,
    /// An identifier, a literal or a group: a space before another one or a binary operator.
    Operand,
    /// `::`, `.`, a macro's `!`, a turbofish's `<`: nothing in between.
    Glue,
}

fn write_tokens(out: &mut String, tokens: TokenStream) {
    let mut before = Before::Nothing;
    let mut op = String::new();
    // turbofish generics open (`::<`): their `<` and `>` glue
    let mut angles = 0usize;
    for token in tokens {
        if let TokenTree::Punct(p) = &token {
            op.push(p.as_char());
            if p.spacing() == Spacing::Joint && p.as_char() != '\'' {
                continue;
            }
            before = write_op(out, &std::mem::take(&mut op), before, &mut angles);
            continue;
        }
        match token {
            TokenTree::Ident(_) | TokenTree::Literal(_) => {
                if before == Before::Operand {
                    out.push(' ');
                }
                out.push_str(&token.to_string());
            }
            TokenTree::Group(group) => {
                let (open, close) = match group.delimiter() {
                    Delimiter::Parenthesis => ("(", ")"),
                    Delimiter::Bracket => ("[", "]"),
                    Delimiter::Brace if group.stream().is_empty() => ("{}", ""),
                    Delimiter::Brace => ("{ ", " }"),
                    Delimiter::None => ("", ""),
                };
                // a call or an index follows its operand, a struct literal's braces stand apart
                if before == Before::Operand && group.delimiter() == Delimiter::Brace {
                    out.push(' ');
                }
                out.push_str(open);
                write_tokens(out, group.stream());
                // a trailing comma keeps no space before the closing delimiter
                if out.ends_with(", ") {
                    out.pop();
                }
                out.push_str(close);
            }
            TokenTree::Punct(_) => unreachable!("punctuation is written above"),
        }
        before = Before::Operand;
    }
    if !op.is_empty() {
        write_op(out, &op, before, &mut angles);
    }
}

/// Writes the operator or separator `op` after `before`; what comes before the next token.
fn write_op(out: &mut String, op: &str, before: Before, angles: &mut usize) -> Before {
    match op {
        "," | ";" => {
            out.push_str(op);
            out.push(' ');
            Before::Nothing
        }
        ":" => {
            out.push_str(": ");
            Before::Nothing
        }
        "::" | "." | ".." | "#" | "'" | "$" => {
            out.push_str(op);
            Before::Glue
        }
        "!" if before == Before::Operand => {
            out.push('!');
            Before::Glue
        }
        "<" if before == Before::Glue => {
            *angles += 1;
            out.push('<');
            Before::Nothing
        }
        ">" if *angles > 0 => {
            *angles -= 1;
            out.push('>');
            Before::Operand
        }
        _ if before == Before::Operand => {
            out.push(' ');
            out.push_str(op);
            out.push(' ');
            Before::Nothing
        }
        // unary: `-1`, `&X`, `!flag`
        _ => {
            out.push_str(op);
            Before::Nothing
        }
    }
}

#[cfg(test)]
mod tests {
    use super::expr_text;

    #[test]
    fn expressions_are_written_on_one_line() {
        for (source, text) in [
            (
                "MeterWindow :: bounded ( 100 )",
                "MeterWindow::bounded(100)",
            ),
            ("ArrayString::new()", "ArrayString::new()"),
            ("false", "false"),
            ("- 5", "-5"),
            ("a + b * 2", "a + b * 2"),
            ("x == - 1", "x == -1"),
            ("[0u8; 4]", "[0u8; 4]"),
            ("vec![1, 2,]", "vec![1, 2,]"),
            (
                "Config { gain: -2, mode: Mode::Fast }",
                "Config { gain: -2, mode: Mode::Fast }",
            ),
            ("Empty {}", "Empty {}"),
            ("Fixed::<u8>::new(3)", "Fixed::<u8>::new(3)"),
            ("&LIMITS[1..3]", "&LIMITS[1..3]"),
            ("x.max(1) >= y", "x.max(1) >= y"),
            ("\"a :: b\"", "\"a :: b\""),
            ("b'x'", "b'x'"),
        ] {
            let expr: syn::Expr = syn::parse_str(source).expect(source);
            assert_eq!(
                expr_text(quote::ToTokens::to_token_stream(&expr)),
                text,
                "{source}"
            );
        }
    }
}
