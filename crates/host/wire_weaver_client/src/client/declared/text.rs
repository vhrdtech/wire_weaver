//! Reads the Rust expression of a declared safe value as the firmware's compiler does, or says that it can't: literals,
//! structs, enums and arrays as [ww_self::expr] reads them, and the constructors of `exact_units`' types.

use anyhow::{Result, anyhow, bail};
use ww_numeric::{NumericAnyTypeOwned, NumericBaseType, NumericValue};
use ww_self::expr::quote::ToTokens;
use ww_self::expr::syn::{Expr, Lit, UnOp};
use ww_self::expr::{Hook, parse_value_with, value_from_expr_with};
use ww_self::units::{Wrapper, storage_of, wrapper_of};
use ww_self::{ApiBundleOwned, FieldsOwned, FieldsValueOwned, TypeOwned, ValueOwned};

/// The text comes from the device: the longest one that is read, in bytes.
const TEXT_LEN_MAX: usize = 1024;
/// The most characters in it that can nest one expression in another, as the parser recurses.
const NESTING_MAX: usize = 64;
/// The longest `[value; len]`.
const REPEAT_LEN_MAX: usize = 1024;
/// The most `[value; len]` in a text, one inside the other at worst.
const REPEATS_MAX: usize = 2;

const DECLARED: Hook = &declared;

/// The value of type `ty` that `text` says.
///
/// # Errors
///
/// For anything but a value written out: a const, a calculation, a call that isn't a known constructor.
pub(super) fn value(text: &str, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Result<ValueOwned> {
    let count = |of: &[char]| text.chars().filter(|c| of.contains(c)).count();
    if text.len() > TEXT_LEN_MAX
        || count(&['(', '[', '{', '<', '-', '!', '&', '*', '|', '=']) > NESTING_MAX
        || count(&[';']) > REPEATS_MAX
    {
        bail!("the declared text is too long to be read");
    }
    parse_value_with(text, ty, bundle, DECLARED)
}

/// What the usual reading of an expression doesn't know, or takes more freely than Rust does.
fn declared(expr: &Expr, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<Result<ValueOwned>> {
    match expr {
        Expr::Macro(quantity) if quantity.mac.path.is_ident("q") => {
            Some(ww_quantity::expr::value_from_expr(expr, ty, bundle))
        }
        Expr::Reference(reference) => {
            let inner = &reference.expr;
            Some(value_from_expr_with(inner, ty, bundle, DECLARED))
        }
        Expr::Struct(literal) if literal.dot2_token.is_some() => Some(Err(anyhow!(
            "`{}`: the API doesn't say the defaults of a type",
            literal.to_token_stream()
        ))),
        Expr::Repeat(repeat) => {
            let len = number(&repeat.len).and_then(|len| len.parse().ok());
            let is_read = len.is_some_and(|len: usize| len <= REPEAT_LEN_MAX);
            let refused = || {
                anyhow!(
                    "`{}` is no length that is read",
                    repeat.len.to_token_stream()
                )
            };
            (!is_read).then(|| Err(refused()))
        }
        Expr::Call(_) => constructed(expr, ty, bundle),
        Expr::Lit(_) | Expr::Unary(_) if base_of(ty, bundle) == Some(NumericBaseType::F32) => {
            let x = single(&number(expr)?)?;
            Some(Ok(ValueOwned::Numeric(NumericValue::F32(x))))
        }
        _ => None,
    }
}

/// `Voltage::bounded(0)`, `Index::new(3)`, `UNib32(5)`: the value of a constructor that stores its number as it is.
/// `None` for any other call.
fn constructed(expr: &Expr, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<Result<ValueOwned>> {
    let Expr::Call(call) = expr else {
        return None;
    };
    let Expr::Path(path) = &*call.func else {
        return None;
    };
    if path.qself.is_some() || call.args.len() != 1 {
        return None;
    }
    let arg = call.args.first()?;
    let mut names = path.path.segments.iter().rev().map(|s| s.ident.to_string());
    let name = names.next()?;
    if let Some(base) = base_of(ty, bundle) {
        let is_its_own = matches!(
            (base, name.as_str()),
            (NumericBaseType::UNib32, "UNib32")
                | (NumericBaseType::INib32, "INib32")
                | (NumericBaseType::UVlq32, "UVlq32")
                | (NumericBaseType::UVlq64, "UVlq64")
        );
        // without its constructor it is a plain number, which a call inside it is not
        return is_its_own.then(|| value_from_expr_with(arg, ty, bundle, DECLARED));
    }
    let wrapper = wrapper_of(ty, bundle)?;
    // a function of a module may have such a name too, and a type starts with a capital letter
    if !names.next()?.starts_with(char::is_uppercase) {
        return None;
    }
    match (wrapper, name.as_str()) {
        (Wrapper::Point { coord, .. }, "new") => {
            let coord = value_from_expr_with(arg, coord, bundle, DECLARED);
            Some(coord.and_then(|coord| point(coord, ty, bundle)))
        }
        (Wrapper::Point { coord, .. }, "from_raw" | "bounded") => {
            let coord = stored(arg, coord, bundle)?;
            Some(coord.and_then(|coord| point(coord, ty, bundle)))
        }
        (Wrapper::Fixed { .. }, "new" | "of" | "bounded")
        | (Wrapper::Index { .. } | Wrapper::Seq { .. }, "new")
        | (Wrapper::IndexFrom1 { .. }, "bounded") => stored(arg, ty, bundle),
        _ => None,
    }
}

/// The value of the wrapper `ty` that stores the number `arg`, within its bounds. `None` when `arg` is no literal.
fn stored(arg: &Expr, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<Result<ValueOwned>> {
    let wrapper = wrapper_of(ty, bundle)?;
    let base = storage_of(wrapper.storage_ty()?, bundle).ok()?;
    let mut digits = number(arg)?;
    if base == NumericBaseType::F32 {
        // rounded once, as the compiler does: on the way through an `f64` it would be rounded twice
        digits = f64::from(single(&digits)?).to_string();
    }
    let value = ww_quantity::stored_number(&digits, ty, bundle)?;
    Some(value.map_err(|e| anyhow!(e)))
}

/// The point `coord` from the origin of the type `ty`.
fn point(coord: ValueOwned, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Result<ValueOwned> {
    let TypeOwned::Struct(def) = ty.get_in_line(bundle)? else {
        bail!("a point is a struct");
    };
    let FieldsOwned::Named(fields) = &def.fields else {
        bail!("{} has no named field", def.ident);
    };
    let name = fields.first().and_then(|field| field.ident.clone());
    let name = name.ok_or_else(|| anyhow!("{} has no named field", def.ident))?;
    Ok(ValueOwned::Struct {
        fields: FieldsValueOwned::Named(vec![(name, coord)]),
    })
}

/// The digits of a number literal with its sign, without its suffix and in base 10.
fn number(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Lit(literal) => match &literal.lit {
            Lit::Int(int) => Some(int.base10_digits().to_owned()),
            Lit::Float(float) => Some(float.base10_digits().to_owned()),
            _ => None,
        },
        Expr::Unary(negated) if matches!(negated.op, UnOp::Neg(_)) => {
            let Expr::Lit(_) = &*negated.expr else {
                return None;
            };
            Some(format!("-{}", number(&negated.expr)?))
        }
        Expr::Paren(inner) => number(&inner.expr),
        Expr::Group(inner) => number(&inner.expr),
        _ => None,
    }
}

/// `digits` as an `f32`, `None` for a number it can't hold, which the compiler refuses.
fn single(digits: &str) -> Option<f32> {
    digits.parse().ok().filter(|x: &f32| x.is_finite())
}

/// The number type `ty` is, `None` for any other type.
fn base_of(ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<NumericBaseType> {
    match ty.get_in_line(bundle).ok()? {
        TypeOwned::NumericAny(NumericAnyTypeOwned::Base(base)) => Some(base.clone()),
        _ => None,
    }
}
