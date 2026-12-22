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
    expr::to_expr_with(value, ty, bundle, &newer_variant).context("a value without a text")
}

/// `Mode::<unknown 3>`, a variant newer than the bus API: no Rust expression writes it.
fn newer_variant(value: &ValueOwned, ty: &TypeOwned, _: &ApiBundleOwned) -> Option<Result<String>> {
    let (ValueOwned::Enum { variant, .. }, TypeOwned::Enum(def)) = (value, ty) else {
        return None;
    };
    let known = def.variants.iter().any(|v| v.ident == *variant);
    (!known).then(|| Ok(format!("{}::{variant}", def.ident)))
}

#[cfg(test)]
mod tests {
    use shrink_wrap::{ElementSize, UNib32};
    use ww_self::{
        ApiLevelOwned, FieldsOwned, FieldsValueOwned, FutureVersionOwned, ItemEnumOwned, Repr,
        VariantOwned,
    };
    use ww_version::{FullVersionOwned, VersionOwned};

    use super::*;

    fn bundle() -> ApiBundleOwned {
        ApiBundleOwned {
            magic: ww_self::MAGIC,
            ww_self_version: ww_self::VERSION,
            root: ApiLevelOwned {
                docs: vec![],
                crate_idx: 0.into(),
                compact_id: None,
                meta: None,
                trait_name: "Bus".to_owned(),
                items: vec![],
            },
            types: vec![],
            traits: vec![],
            ext_crates: vec![FullVersionOwned::new(
                "bus_api".to_owned(),
                VersionOwned::new(0, 1, 0),
            )],
            root_omitted: None,
            wire: None,
            ext_wire: None,
            settings: None,
            moved_types: None,
            detail: None,
            short_name: None,
            bus: None,
        }
    }

    /// `enum Mode` with these variants.
    fn mode(variants: &[&str]) -> TypeOwned {
        TypeOwned::Enum(ItemEnumOwned {
            size: ElementSize::Unsized,
            repr: Repr::UNib32,
            crate_idx: 0.into(),
            docs: vec![],
            ident: "Mode".to_owned(),
            generics: vec![],
            variants: (0..)
                .zip(variants)
                .map(|(discriminant, ident)| VariantOwned {
                    docs: vec![],
                    ident: (*ident).to_owned(),
                    fields: FieldsOwned::Unit,
                    discriminant: UNib32(discriminant),
                    since: None,
                })
                .collect(),
            path: None,
            instance_of: None,
            future_version: Some(FutureVersionOwned::Variant {
                ident: "Unknown".to_owned(),
                bits: None,
            }),
        })
    }

    #[test]
    fn a_variant_newer_than_the_api_is_shown_by_number() {
        let bundle = bundle();
        let list = |variants: &[&str]| TypeOwned::Vec(Box::new(mode(variants)));
        let sent = ["Off", "Boost"].map(|variant| ValueOwned::Enum {
            variant: variant.to_owned(),
            fields: FieldsValueOwned::Unit,
        });
        let bytes = ValueOwned::Vec(sent.to_vec())
            .ser_shrink_wrap_dyn(&list(&["Off", "On", "Boost"]), &bundle)
            .expect("a list of modes");
        assert_eq!(
            value(&bytes, &list(&["Off", "On"]), &bundle),
            "[Mode::Off, Mode::<unknown 2>]"
        );
    }
}
