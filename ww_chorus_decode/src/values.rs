//! Values of a message as text, by the types of the bus API.

use anyhow::{Context, Result, ensure};
use shrink_wrap::BufReader;
use ww_quantity::{DynCount, DynQuantity, expr};
use ww_self::{ApiBundleOwned, ArgumentOwned, TypeOwned, ValueOwned};

/// `0x0102`, or `no data` for none.
pub(crate) fn hex(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        "no data".to_owned()
    } else {
        format!("0x{}", hex::encode(bytes))
    }
}

/// The value in `bytes`, or its bytes when they hold none of `ty`.
pub(crate) fn value(bytes: &[u8], ty: &TypeOwned, bundle: &ApiBundleOwned) -> String {
    or_bytes(bytes, try_value(bytes, ty, bundle))
}

/// The arguments of a call, `limit: 3 A, slow: true`.
pub(crate) fn args(bytes: &[u8], args: &[ArgumentOwned], bundle: &ApiBundleOwned) -> String {
    or_bytes(bytes, try_args(bytes, args, bundle))
}

/// The values of a write to each member, `[1 V, 2 V]`.
pub(crate) fn each(bytes: &[u8], ty: &TypeOwned, bundle: &ApiBundleOwned) -> String {
    or_bytes(bytes, try_each(bytes, ty, bundle))
}

fn or_bytes(bytes: &[u8], text: Result<String>) -> String {
    text.unwrap_or_else(|_| format!("{} (not of its type)", hex(bytes)))
}

fn try_value(bytes: &[u8], ty: &TypeOwned, bundle: &ApiBundleOwned) -> Result<String> {
    let value = ValueOwned::des_shrink_wrap_dyn(bytes, ty, bundle)?;
    text(&value, ty, bundle)
}

fn try_args(bytes: &[u8], args: &[ArgumentOwned], bundle: &ApiBundleOwned) -> Result<String> {
    let fields = ArgumentOwned::as_fields(args, bundle)?;
    let values = ValueOwned::des_args_dyn(bytes, args, bundle)?;
    let mut texts = Vec::with_capacity(fields.len());
    for (field, value) in fields.iter().zip(&values) {
        let text = text(value, &field.ty, bundle)?;
        texts.push(match &field.ident {
            Some(name) => format!("{name}: {text}"),
            None => text,
        });
    }
    Ok(texts.join(", "))
}

fn try_each(bytes: &[u8], ty: &TypeOwned, bundle: &ApiBundleOwned) -> Result<String> {
    let mut rd = BufReader::new(bytes);
    let mut texts = Vec::new();
    while rd.bytes_left() > 0 {
        let before = rd.bytes_left();
        let value = ValueOwned::des_shrink_wrap_field_dyn(&mut rd, ty, bundle)?;
        rd.align_byte();
        ensure!(rd.bytes_left() < before, "a value without bytes");
        texts.push(text(&value, ty, bundle)?);
    }
    Ok(format!("[{}]", texts.join(", ")))
}

fn text(value: &ValueOwned, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Result<String> {
    if let ValueOwned::Opaque(opaque) = value {
        return Ok(hex(&opaque.bytes));
    }
    if let Some(quantity) = DynQuantity::from_value(value, ty, bundle) {
        return Ok(quantity.to_string());
    }
    if let Some(count) = DynCount::from_value(value, ty, bundle) {
        return Ok(count.to_string());
    }
    expr::to_expr(value, ty, bundle).context("a value without a text")
}
