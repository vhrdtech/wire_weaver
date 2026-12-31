//! Values and calls written as Rust expressions (TOOL-9), [ww_self::expr] with `ww_si` quantities: `q!(3300 mV)`,
//! `q!(3.3 V)`, `q!(1.2e-4 N*m/(rad/s))`, `q!("20 °C")` (a string for symbols Rust can't read), or a plain number in
//! the unit itself, wherever the type is a `Quantity<U>` or an `AnyQuantity`. A string alone, `"3.3 V"`, is the same as
//! in `q!(..)`, and a `Point` takes both forms: `"25 °C"`, or `"298.15 K"` from the zero of its unit. Into an `exact_units::Fixed` (CLT-54)
//! `q!(5 ms)` is converted exactly into its scale and storage, a plain number is the stored number (`5000` into a
//! `Fixed<Second, Micro, u32>` is 5 ms); an `Index`, `IndexFrom1` or `Seq` is written as its plain number.

use crate::{
    DynQuantity, fixed_of, is_any_quantity, parse_point_in, parse_quantity_in, point_of,
    stored_number, unit_of,
};
use anyhow::{Result, anyhow};
use ww_self::expr::syn::{self, Expr, Lit};
use ww_self::expr::{self, Hook};
pub use ww_self::expr::{Call, PrintHook, parse_call};
use ww_self::units::{Wrapper, wrapper_of};
use ww_self::{ApiBundleOwned, FieldsValueOwned, TypeOwned, ValueOwned};

/// Parse `text`, a Rust expression, as a value of type `ty`, quantities included.
pub fn parse_value(text: &str, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Result<ValueOwned> {
    expr::parse_value_with(text, ty, bundle, QUANTITIES)
}

/// A value of type `ty` from a parsed expression, quantities included.
pub fn value_from_expr(expr: &Expr, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Result<ValueOwned> {
    expr::value_from_expr_with(expr, ty, bundle, QUANTITIES)
}

const QUANTITIES: Hook = &quantity;

/// `value` of type `ty` written as a Rust expression [parse_value] reads back: [ww_self::expr::to_expr] with
/// quantities as `q!(3300 mV)`, or `q!("20 °C")` where Rust can't read the symbol, and an `Index`, `IndexFrom1` or
/// `Seq` as its plain number.
pub fn to_expr(value: &ValueOwned, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Result<String> {
    expr::to_expr_with(value, ty, bundle, PRINT_QUANTITIES)
}

/// [to_expr] with a [PrintHook] asked before the quantities.
pub fn to_expr_with(
    value: &ValueOwned,
    ty: &TypeOwned,
    bundle: &ApiBundleOwned,
    hook: PrintHook<'_>,
) -> Result<String> {
    expr::to_expr_with(value, ty, bundle, &|value, ty, bundle| {
        hook(value, ty, bundle).or_else(|| print_quantity(value, ty, bundle))
    })
}

const PRINT_QUANTITIES: PrintHook = &print_quantity;

/// A quantity as `q!(..)`, an index as its number, `None` for anything else.
fn print_quantity(
    value: &ValueOwned,
    ty: &TypeOwned,
    bundle: &ApiBundleOwned,
) -> Option<Result<String>> {
    if let Some(Wrapper::Index { .. } | Wrapper::IndexFrom1 { .. } | Wrapper::Seq { .. }) =
        wrapper_of(ty, bundle)
    {
        let ValueOwned::Struct {
            fields: FieldsValueOwned::Named(fields),
        } = value
        else {
            return None;
        };
        let [(_, number)] = fields.as_slice() else {
            return None;
        };
        let storage = wrapper_of(ty, bundle)?.storage_ty()?.clone();
        return Some(expr::to_expr(number, &storage, bundle));
    }
    let q = DynQuantity::from_value(value, ty, bundle)?;
    let text = q.to_string();
    // bare when Rust reads the tokens and they come back as the same quantity, else as a string
    // a unit the reading doesn't know (an `AnyQuantity` of the device's own unit) is left to the usual writing
    [format!("q!({text})"), format!("q!({text:?})")]
        .into_iter()
        .find(|written| {
            parse_value(written, ty, bundle).is_ok_and(|read| {
                // a point's text goes through its origin, so the bytes decide too
                if point_of(ty, bundle).is_some() && read != *value {
                    return false;
                }
                DynQuantity::from_value(&read, ty, bundle).is_some_and(|r| r.to_string() == text)
            })
        })
        .map(Ok)
}

/// A `ww_si` quantity or point from `q!(..)`, a string or a plain number, `None` for anything else (a struct literal
/// of the quantity still works the usual way).
fn quantity(expr: &Expr, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<Result<ValueOwned>> {
    let written = written_quantity(expr);
    if let Some((origin, coord)) = point_of(ty, bundle) {
        let value = match (&written, expr) {
            (Some(text), _) => parse_point_in(text, ty, bundle)?,
            (None, Expr::Lit(_) | Expr::Unary(_)) => {
                let number = quote_text(expr).replace(' ', "");
                let symbol = match origin.symbol.is_empty() {
                    true => fixed_of(&coord, bundle)?.unit.symbol(),
                    false => origin.symbol,
                };
                Err(format!(
                    "`{number}` needs its unit, such as \"{number} {symbol}\""
                ))
            }
            _ => return None,
        };
        return Some(value.map_err(|e| anyhow!(e)));
    }
    // an exact_units wrapper: a plain number is what it stores
    if written.is_none()
        && let Expr::Lit(_) | Expr::Unary(_) | Expr::Path(_) = expr
    {
        // a float without a literal (`f32::NAN`, `-f64::INFINITY`) as the text `NaN`, `-inf` that a float parses
        let text = match ww_self::expr::float_value(expr) {
            Some(f) if !f.is_finite() => Some(f.to_string()),
            _ if matches!(expr, Expr::Path(_)) => None,
            _ => Some(quote_text(expr)),
        };
        if let Some(text) = text
            && let Some(value) = stored_number(&text, ty, bundle)
        {
            return Some(value.map_err(|e| anyhow!(e)));
        }
    }
    let fixed = fixed_of(ty, bundle);
    let unit = unit_of(ty, bundle).or_else(|| fixed.as_ref().map(|f| f.unit.clone()));
    if unit.is_none() && !is_any_quantity(ty, bundle) {
        return None;
    }
    let text = match (written, expr) {
        (Some(text), _) => text,
        // a number alone is in the unit itself
        (None, Expr::Lit(_) | Expr::Unary(_)) if unit.is_some() => quote_text(expr),
        _ => return None,
    };
    Some(
        parse_quantity_in(&text, unit.as_ref(), fixed.as_ref().map(|f| &f.prefix))
            .and_then(|q: DynQuantity| q.to_value(ty, bundle))
            .map_err(|e| anyhow!(e)),
    )
}

/// The text of `q!(3300 mV)`, `q!("20 °C")` or `"20 °C"`.
fn written_quantity(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Macro(m) if m.mac.path.is_ident("q") => {
            Some(match syn::parse2::<Lit>(m.mac.tokens.clone()) {
                Ok(Lit::Str(text)) => text.value(),
                _ => m.mac.tokens.to_string(),
            })
        }
        Expr::Lit(literal) => match &literal.lit {
            Lit::Str(text) => Some(text.value()),
            _ => None,
        },
        _ => None,
    }
}

fn quote_text(expr: &Expr) -> String {
    use ww_self::expr::quote::ToTokens;
    expr.to_token_stream().to_string()
}
