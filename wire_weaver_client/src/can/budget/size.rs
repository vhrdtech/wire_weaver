//! How many bytes a value of a type of the API model takes, without a value: the sizes `shrink_wrap` computes at
//! compile time, for a type known only from its model.

use std::collections::{HashMap, HashSet};

use anyhow::{Result, bail};
use wire_weaver::prelude::UNib32;
use wire_weaver::shrink_wrap::{ElementSize, MaxSize};
use ww_numeric::{NumericAnyTypeOwned, NumericBaseType};
use ww_self::{
    ApiBundleOwned, FieldOwned, FieldsOwned, ItemEnumOwned, ItemStructOwned, Repr, TypeOwned,
};

/// The longest value that is sized, in bits: more than any message carries.
const VALUE_BITS_MAX: usize = 8 * 64 * 1024;

/// The fixed size of a value in a `WriteEach`, `None` when values may differ in size: `ww_chorus::each_size` for the
/// model.
pub(super) fn each(bundle: &ApiBundleOwned, ty: &TypeOwned) -> Result<Option<usize>> {
    let Some(bits) = sized_bits(bundle, ty)? else {
        return Ok(None);
    };
    let size = bits.div_ceil(8);
    // a value with padding inside is longer than its bits, and a value of no bytes needs no message
    Ok((size != 0 && max(bundle, ty)? == Some(size)).then_some(size))
}

/// Whether every value has the same size.
pub(super) fn is_fixed(bundle: &ApiBundleOwned, ty: &TypeOwned) -> Result<bool> {
    Ok(field_bits(bundle, ty)?.is_some())
}

/// The most bytes a value takes as the data of a message, `None` when it can grow without a limit.
pub(super) fn max(bundle: &ApiBundleOwned, ty: &TypeOwned) -> Result<Option<usize>> {
    let mut walk = Walk {
        bundle,
        done: HashMap::new(),
        open: HashSet::new(),
    };
    Ok(walk.value(ty)?.map(finished_len))
}

/// The bits of a type whose values all have the same size, `ElementSize::Sized` of the generated code.
fn sized_bits(bundle: &ApiBundleOwned, ty: &TypeOwned) -> Result<Option<usize>> {
    match ty.get_in_line(bundle)? {
        // these have a fixed size only as a field
        TypeOwned::Array { .. } | TypeOwned::Tuple(_) => Ok(None),
        ty => field_bits(bundle, ty),
    }
}

/// [sized_bits] of a field. The model says that a struct or an enum is `sized`, but not how many bits it takes: they
/// are added up from its fields, padding excluded.
fn field_bits(bundle: &ApiBundleOwned, ty: &TypeOwned) -> Result<Option<usize>> {
    Ok(match ty.get_in_line(bundle)? {
        TypeOwned::Bool | TypeOwned::Flag => Some(1),
        TypeOwned::NumericAny(number) => fixed_width(base(number)),
        TypeOwned::Range(base) | TypeOwned::RangeInclusive(base) => {
            fixed_width(base).map(|bits| 2 * bits)
        }
        TypeOwned::Array { len, ty } => {
            let len = usize::try_from(len.fixed()?)?;
            field_bits(bundle, ty)?.map(|bits| bits.saturating_mul(len))
        }
        TypeOwned::Tuple(types) => sum_bits(bundle, types)?,
        TypeOwned::Struct(item) if item.is_transparent() => {
            sized_bits(bundle, &item.transparent_field()?.ty)?
        }
        TypeOwned::Struct(item) if matches!(item.size, ElementSize::Sized { .. }) => {
            let fields = as_slice(&item.fields).iter();
            sum_bits(bundle, fields.map(|field| &field.ty))?
        }
        TypeOwned::Enum(item) if matches!(item.size, ElementSize::Sized { .. }) => {
            // the variants have the same size
            let first = item.variants.first();
            let fields = first.map(|variant| as_slice(&variant.fields));
            let fields = fields.unwrap_or_default().iter();
            let payload = sum_bits(bundle, fields.map(|field| &field.ty))?;
            let discriminant = match &item.repr {
                Repr::Nibble => 4,
                Repr::BitAligned(bits) => usize::from(*bits),
                Repr::UNib32 => return Ok(None),
                Repr::ByteAlignedU8 => 8,
                Repr::ByteAlignedU16 => 16,
                Repr::ByteAlignedU32 => 32,
            };
            payload.map(|bits| bits.saturating_add(discriminant))
        }
        _ => None,
    })
}

/// The bits of `types` one after another, `None` when one of them has no fixed size.
fn sum_bits<'a>(
    bundle: &ApiBundleOwned,
    types: impl IntoIterator<Item = &'a TypeOwned>,
) -> Result<Option<usize>> {
    let mut sum = 0usize;
    for ty in types {
        let Some(bits) = field_bits(bundle, ty)? else {
            return Ok(None);
        };
        sum = sum.saturating_add(bits);
    }
    Ok(Some(sum))
}

fn base(number: &NumericAnyTypeOwned) -> &NumericBaseType {
    match number {
        NumericAnyTypeOwned::Base(base)
        | NumericAnyTypeOwned::SubType { base, .. }
        | NumericAnyTypeOwned::ShiftScale { base, .. } => base,
    }
}

/// The bits of a number of a fixed width.
fn fixed_width(base: &NumericBaseType) -> Option<usize> {
    Some(match base {
        NumericBaseType::Nibble => 4,
        NumericBaseType::UB(bits) => usize::from(bits.0),
        NumericBaseType::IB(bits) => usize::from(bits.0),
        NumericBaseType::U8 | NumericBaseType::I8 => 8,
        NumericBaseType::U16 | NumericBaseType::I16 | NumericBaseType::F16 => 16,
        NumericBaseType::U32 | NumericBaseType::I32 | NumericBaseType::F32 => 32,
        NumericBaseType::U64 | NumericBaseType::I64 | NumericBaseType::F64 => 64,
        NumericBaseType::U128 | NumericBaseType::I128 => 128,
        _ => return None,
    })
}

fn number(base: &NumericBaseType) -> Result<MaxSize> {
    Ok(match base {
        NumericBaseType::Nibble => MaxSize::nibbles(1),
        NumericBaseType::UB(bits) => MaxSize::bits(usize::from(bits.0)),
        NumericBaseType::IB(bits) => MaxSize::bits(usize::from(bits.0)),
        NumericBaseType::UNib32 | NumericBaseType::INib32 => nib32(u32::MAX),
        // 7 bits of the number in each byte
        NumericBaseType::UVlq32 => MaxSize::bytes(32usize.div_ceil(7)),
        NumericBaseType::UVlq64 => MaxSize::bytes(64usize.div_ceil(7)),
        other => match fixed_width(other) {
            Some(bits) => MaxSize::bytes(bits / 8),
            None => bail!("no size is known for a number of type {other:?}"),
        },
    })
}

/// A `UNib32` of at most `max`.
fn nib32(max: u32) -> MaxSize {
    MaxSize::nibbles(UNib32(max).len_nibbles())
}

/// A length of at most `max`, written after the value it is of.
fn length(max: usize) -> MaxSize {
    let max = u32::try_from(max).unwrap_or(u32::MAX);
    MaxSize {
        len_nibbles: UNib32(max).len_nibbles(),
        ..MaxSize::ZERO
    }
}

/// The bytes of a finished value, its lengths behind it.
fn finished_len(size: MaxSize) -> usize {
    (size.bits.div_ceil(4) + size.len_nibbles).div_ceil(2)
}

/// `size`, unless no message can carry it.
fn checked(size: Option<MaxSize>) -> Result<Option<MaxSize>> {
    if size.is_some_and(|size| finished_len(size) > VALUE_BITS_MAX / 8) {
        bail!("a value takes more than {} bytes", VALUE_BITS_MAX / 8);
    }
    Ok(size)
}

fn repeat(item: Option<MaxSize>, count: u32) -> Result<Option<MaxSize>> {
    let Some(size) = item else {
        return Ok((count == 0).then_some(MaxSize::ZERO));
    };
    let count = usize::try_from(count)?;
    let one = size.bits + size.len_nibbles * 4;
    // before the product, which could overflow
    if one > 0 && count > VALUE_BITS_MAX / one {
        bail!("a value takes more than {} bytes", VALUE_BITS_MAX / 8);
    }
    checked(MaxSize::repeat(item, count))
}

/// The composition of `MAX_SIZE` in generated code, over the model. Unlike it, a length counts as the nibbles it takes
/// on the wire and not as its slot in the writer's buffer.
struct Walk<'a> {
    bundle: &'a ApiBundleOwned,
    /// The definitions sized so far, by type index.
    done: HashMap<u32, Option<MaxSize>>,
    /// The definitions being sized.
    open: HashSet<u32>,
}

impl Walk<'_> {
    /// A value by itself.
    fn value(&mut self, ty: &TypeOwned) -> Result<Option<MaxSize>> {
        let size = match ty {
            TypeOwned::Bool | TypeOwned::Flag => Some(MaxSize::bits(1)),
            TypeOwned::NumericAny(any) => Some(number(base(any))?),
            TypeOwned::OutOfLine { type_idx } => return self.definition(type_idx.0),
            // no limit is known
            TypeOwned::String
            | TypeOwned::Vec(_)
            | TypeOwned::Series(_)
            | TypeOwned::RawUnsized
            | TypeOwned::Box(_) => None,
            TypeOwned::Array { len, ty } => {
                let item = self.written(ty)?;
                repeat(item, len.fixed()?)?
            }
            TypeOwned::Tuple(types) => {
                let mut size = Some(MaxSize::ZERO);
                for ty in types {
                    size = checked(MaxSize::seq(size, self.written(ty)?))?;
                }
                size
            }
            TypeOwned::Struct(item) => self.item_struct(item)?,
            TypeOwned::Enum(item) => self.item_enum(item)?,
            TypeOwned::Option { some_ty } => {
                MaxSize::seq(Some(MaxSize::bits(1)), self.written(some_ty)?)
            }
            TypeOwned::Result { ok_ty, err_ty } => {
                let either = MaxSize::one_of(self.written(ok_ty)?, self.written(err_ty)?);
                MaxSize::seq(Some(MaxSize::bits(1)), either)
            }
            TypeOwned::Range(base) | TypeOwned::RangeInclusive(base) => {
                MaxSize::repeat(Some(number(base)?), 2)
            }
            TypeOwned::MaxLen { max_len, ty } => {
                let item = match ty.get_in_line(self.bundle)? {
                    TypeOwned::String => Some(MaxSize::bytes(1)),
                    TypeOwned::Vec(item) => self.written(item)?,
                    other => bail!("a maximum length of {other:?}"),
                };
                let count = max_len.fixed()?;
                let items = repeat(item, count)?;
                MaxSize::seq(Some(length(usize::try_from(count)?)), items)
            }
            TypeOwned::Char => Some(nib32(u32::from(char::MAX))),
            TypeOwned::EnumSet(ty) => {
                let TypeOwned::Enum(item) = ty.get_in_line(self.bundle)? else {
                    bail!("a set of something other than an enum's variants");
                };
                let mask = u32::MAX >> 31u32.saturating_sub(last_discriminant(item));
                Some(nib32(mask))
            }
            TypeOwned::Instance { .. } | TypeOwned::Param(_) => {
                bail!("a generic type without its arguments filled in")
            }
        };
        checked(size)
    }

    /// A value as a field or an element: the size of an evolvable one is written too.
    fn written(&mut self, ty: &TypeOwned) -> Result<Option<MaxSize>> {
        let size = self.value(ty)?;
        if !ty.is_unsized(self.bundle)? {
            return Ok(size);
        }
        Ok(size.map(|size| {
            let bytes = finished_len(size);
            MaxSize {
                len_nibbles: length(bytes).len_nibbles,
                ..MaxSize::bytes(bytes)
            }
        }))
    }

    fn definition(&mut self, type_idx: u32) -> Result<Option<MaxSize>> {
        if let Some(size) = self.done.get(&type_idx) {
            return Ok(*size);
        }
        if !self.open.insert(type_idx) {
            bail!("type {type_idx} contains itself without a box");
        }
        let bundle = self.bundle;
        let size = self.value(bundle.get_ty(type_idx)?.0)?;
        self.open.remove(&type_idx);
        self.done.insert(type_idx, size);
        Ok(size)
    }

    fn item_struct(&mut self, item: &ItemStructOwned) -> Result<Option<MaxSize>> {
        if item.is_transparent() {
            return self.value(&item.transparent_field()?.ty);
        }
        if item.sparse {
            return self.sparse(&item.fields);
        }
        self.fields(&item.fields)
    }

    fn item_enum(&mut self, item: &ItemEnumOwned) -> Result<Option<MaxSize>> {
        let discriminant = match &item.repr {
            Repr::Nibble => MaxSize::nibbles(1),
            Repr::BitAligned(bits) => MaxSize::bits(usize::from(*bits)),
            Repr::UNib32 => nib32(last_discriminant(item)),
            Repr::ByteAlignedU8 => MaxSize::bytes(1),
            Repr::ByteAlignedU16 => MaxSize::bytes(2),
            Repr::ByteAlignedU32 => MaxSize::bytes(4),
        };
        let mut payload = Some(MaxSize::ZERO);
        for variant in &item.variants {
            payload = MaxSize::one_of(payload, self.fields(&variant.fields)?);
        }
        checked(MaxSize::seq(Some(discriminant), payload))
    }

    fn fields(&mut self, fields: &FieldsOwned) -> Result<Option<MaxSize>> {
        let fields = as_slice(fields);
        let mut flags = HashSet::new();
        let mut size = Some(MaxSize::ZERO);
        for field in fields {
            if field.is_flag() {
                flags.insert(field.ident.as_deref());
            }
            let relocated = !field.is_flag() && flags.contains(&field.ident.as_deref());
            let field_size = match &field.ty {
                // its flag came before
                TypeOwned::Option { some_ty } if relocated => self.written(some_ty)?,
                TypeOwned::Result { ok_ty, err_ty } if relocated => {
                    MaxSize::one_of(self.written(ok_ty)?, self.written(err_ty)?)
                }
                ty => self.written(ty)?,
            };
            size = checked(MaxSize::seq(size, field_size))?;
        }
        Ok(size)
    }

    /// The fields as slots of an `OptionAnyVec`, all of them present.
    fn sparse(&mut self, fields: &FieldsOwned) -> Result<Option<MaxSize>> {
        let fields = as_slice(fields);
        let slots = fields
            .iter()
            .filter_map(|field| field.slot)
            .map(|slot| slot.0)
            .max()
            .map_or(0, |last| last.saturating_add(1));
        // the longest header lists every slot: its mode, the number of slots, and a bit for each
        let bits = usize::try_from(slots)?;
        if bits > VALUE_BITS_MAX {
            bail!("a sparse struct with {slots} slots");
        }
        let count = UNib32(slots).len_nibbles();
        let mut size = Some(MaxSize::bits(4 + 4 * count + bits));
        for field in fields {
            let TypeOwned::Option { some_ty } = &field.ty else {
                bail!("a field of a sparse struct is not an Option");
            };
            size = checked(MaxSize::seq(size, self.written(some_ty)?))?;
        }
        Ok(size)
    }
}

fn as_slice(fields: &FieldsOwned) -> &[FieldOwned] {
    match fields {
        FieldsOwned::Named(fields) | FieldsOwned::Unnamed(fields) => fields,
        FieldsOwned::Unit => &[],
    }
}

fn last_discriminant(item: &ItemEnumOwned) -> u32 {
    let discriminants = item.variants.iter().map(|variant| variant.discriminant.0);
    discriminants.max().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ww_self::{ApiItemKindOwned, Length};

    use super::*;

    fn number(base: NumericBaseType) -> TypeOwned {
        TypeOwned::NumericAny(NumericAnyTypeOwned::Base(base))
    }

    fn bundle() -> ApiBundleOwned {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/chorus_bus_api");
        wire_weaver_core::load(&path, None, false).unwrap()
    }

    #[test]
    fn a_value_is_as_long_as_its_type_can_make_it() {
        let array = |len, ty| TypeOwned::Array {
            len: Length::Fixed(UNib32(len)),
            ty: Box::new(ty),
        };
        let limited = |max_len, ty| TypeOwned::MaxLen {
            max_len: Length::Fixed(UNib32(max_len)),
            ty: Box::new(ty),
        };
        let option = |ty| TypeOwned::Option {
            some_ty: Box::new(ty),
        };
        let cases = [
            (number(NumericBaseType::I16), Some(2)),
            // the bit, then the number at the next byte
            (option(number(NumericBaseType::U32)), Some(5)),
            (array(3, number(NumericBaseType::U16)), Some(6)),
            // 9 bits
            (array(9, TypeOwned::Bool), Some(2)),
            // 20 characters and their number in two nibbles
            (limited(20, TypeOwned::String), Some(21)),
            (
                TypeOwned::Tuple(vec![TypeOwned::Bool, number(NumericBaseType::U8)]),
                Some(2),
            ),
            (TypeOwned::String, None),
            (option(TypeOwned::String), None),
            (array(0, TypeOwned::String), Some(0)),
        ];
        let bundle = bundle();
        for (ty, expected) in cases {
            assert_eq!(max(&bundle, &ty).unwrap(), expected, "{ty:?}");
        }
        let huge = array(u32::MAX, array(u32::MAX, number(NumericBaseType::U8)));
        assert!(max(&bundle, &huge).is_err());
    }

    #[test]
    fn values_of_one_size_fit_a_write_each() {
        let bundle = bundle();
        let each = |ty: &TypeOwned| each(&bundle, ty).unwrap();
        assert_eq!(each(&TypeOwned::Bool), Some(1));
        assert_eq!(each(&number(NumericBaseType::I16)), Some(2));
        assert_eq!(each(&number(NumericBaseType::UNib32)), None);
        assert_eq!(each(&TypeOwned::String), None);
    }

    #[test]
    fn sized_structs_and_enums_fit_a_write_each() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/conformance_api");
        let mut bundle = wire_weaver_core::load(&path, Some("Conformance".into()), false).unwrap();
        ww_self::generics::prepare(&mut bundle).unwrap();
        let size = |name: &str| {
            let item = bundle.root.items.iter().find(|item| item.ident == name);
            let ApiItemKindOwned::Property { ty, .. } = &item.unwrap().kind else {
                panic!("{name} is not a property");
            };
            each(&bundle, ty).unwrap()
        };
        // two i16 and a bool
        assert_eq!(size("sized"), Some(5));
        // a u8 discriminant, and a u16 in every variant
        assert_eq!(size("command"), Some(3));
        // 13 bytes on the wire, but `MAX_SIZE` counts the worst padding after the bool and the nibble and says 14, so
        // `ww_chorus::each_size` is 0 and a node refuses them
        assert_eq!(size("plain_sized"), None);
        assert_eq!(size("wrapped_sized"), None);
        // arrays inside: a u8, a u32, [u8; 4], [i16; 2]
        assert_eq!(size("fixed_nested"), Some(13));
        assert_eq!(size("range"), Some(4));
        // no value of these is longer than another, though the arrays have a length of their own in a `WriteEach`
        let array = |ty| TypeOwned::Array {
            len: Length::Fixed(UNib32(3)),
            ty: Box::new(ty),
        };
        for (ty, fixed) in [
            (array(number(NumericBaseType::U16)), true),
            (array(TypeOwned::String), false),
            (number(NumericBaseType::UNib32), false),
        ] {
            assert_eq!(is_fixed(&bundle, &ty).unwrap(), fixed, "{ty:?}");
        }
        // these can grow, or have no fixed size by themselves
        for name in ["rgb", "address", "fixed_maybe", "array_u16", "tuple"] {
            assert_eq!(size(name), None, "{name}");
        }
    }
}
