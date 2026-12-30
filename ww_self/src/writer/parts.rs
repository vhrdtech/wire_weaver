//! The items and types a [BundleSource](super::BundleSource) pushes, as references and small numbers.
//!
//! Each `write_*` puts the fields of the model's own type in their order. A `#[default]` field at the end is written
//! too, as the derive does without `elide_defaults`. The tests compare the bytes with the derived serializer's.

use exact_units::{MarkerId, OriginDef, QuantityDef, ScaleDef, UnitDef, UnitExpr};
use shrink_wrap::RefVecBuilder;
use shrink_wrap::buf_writer::UnsizedBuilder;
use shrink_wrap::prelude::*;
use ww_numeric::{NumericBaseType, NumericValue};

use super::{ItemList, TypeList};
use crate::{
    ApiItemKind, Argument, Batching, Delivery, Fields, GenericArg, GenericParam, MarkerDef, Type,
    Variant,
};
use crate::{Length, Multiplicity, PropertyAccess, ReferenceDef, ReferenceHow, Repr, Value};

type Written = Result<(), ShrinkWrapError>;

/// A [Type].
#[derive(Debug, Clone, Copy)]
pub enum TypeRef<'a> {
    /// `bool`.
    Bool,
    /// A plain number.
    Number(&'a NumericBaseType),
    /// `MaxLen<String, N>`.
    Text {
        /// Bytes of the longest text.
        len_max: u32,
    },
    /// The type at an index of the bundle's list.
    OutOfLine(u32),
    /// A generic type of the bundle's list with its arguments.
    Instance {
        /// Its index in the list.
        type_idx: u32,
        /// An argument for each parameter.
        args: &'a [ArgRef<'a>],
    },
    /// The parameter of the generic type around it, by its number.
    Param(u32),
}

/// A [GenericArg].
#[derive(Debug, Clone, Copy)]
pub enum ArgRef<'a> {
    /// A type.
    Type(TypeRef<'a>),
    /// The value of a constant parameter of `i64`.
    Int(i64),
    /// The value of a constant parameter of `i8`.
    Int8(i8),
}

/// A [GenericParam].
#[derive(Debug, Clone, Copy)]
pub enum ParamRef<'a> {
    /// A type parameter.
    Type(&'a str),
    /// A constant of `i64`.
    Int(&'a str),
    /// A constant of `i8`.
    Int8(&'a str),
}

/// A [MarkerDef], from the consts of `exact_units`.
#[derive(Debug, Clone, Copy)]
pub enum MarkerRef<'a> {
    /// A unit.
    Unit(&'a UnitDef<'a>),
    /// A unit of the base of its system.
    Base(&'a UnitDef<'a>),
    /// A quantity.
    Quantity(&'a QuantityDef<'a>),
    /// A scale.
    Scale(&'a ScaleDef),
    /// An origin in a named unit. A time scale is written as [ReferenceHow::RunTime]: its points convert to no other
    /// origin.
    Origin(&'a OriginDef),
    /// `Unbounded`.
    Unbounded,
    /// `Range`.
    Range,
    /// `RangeDec`.
    RangeDec,
}

/// What an [ItemStruct](crate::ItemStruct) has here.
#[derive(Debug, Clone, Copy)]
pub enum StructKind<'a> {
    /// `transparent` with one field.
    Wrapper {
        /// The field's name.
        field: &'a str,
        /// The field's type.
        ty: TypeRef<'a>,
    },
    /// Without fields, known to clients by what it marks.
    Marker(MarkerRef<'a>),
}

/// An [ItemStruct](crate::ItemStruct).
#[derive(Debug, Clone, Copy)]
pub struct StructRef<'a> {
    /// The crate that declares it, by its index in the bundle.
    pub crate_idx: u32,
    /// Its name.
    pub ident: &'a str,
    /// The module it is in, `None` at the crate's root.
    pub module: Option<&'a str>,
    /// Its parameters.
    pub generics: &'a [ParamRef<'a>],
    /// What it is.
    pub kind: StructKind<'a>,
}

/// An [ItemEnum](crate::ItemEnum) without fields, `no_future_version` and `ww_repr = unib32`, its variants numbered
/// from 0.
#[derive(Debug, Clone, Copy)]
pub struct EnumRef<'a> {
    /// The crate that declares it, by its index in the bundle.
    pub crate_idx: u32,
    /// Its name.
    pub ident: &'a str,
    /// Its variants.
    pub variants: &'a [&'a str],
}

/// What every [ApiItem](crate::ApiItem) has.
#[derive(Debug, Clone, Copy)]
pub struct ItemHead<'a> {
    /// The item's id.
    pub id: u32,
    /// Its name.
    pub ident: &'a str,
    /// Its docs, a line each.
    pub docs: &'a [&'a str],
}

/// The arguments of a method while it is written.
pub struct ArgumentList<'w, 'b> {
    wr: &'w mut BufWriter<'b>,
    list: RefVecBuilder<Argument<'static>>,
}

impl ArgumentList<'_, '_> {
    /// Write the argument `ident` of type `ty` after the ones before it.
    ///
    /// # Errors
    ///
    /// When it doesn't fit the buffer.
    #[inline(never)]
    pub fn push(&mut self, ident: &str, ty: &TypeRef<'_>) -> Written {
        self.list.push_with(self.wr, |wr| {
            wr.write(&ident)?;
            write_type(wr, ty)?;
            wr.write_bool(false)?; // default
            wr.write_bool(false) // flatten
        })
    }
}

impl ItemList<'_, '_> {
    /// Write a property.
    ///
    /// # Errors
    ///
    /// When it doesn't fit the buffer.
    #[inline(never)]
    pub fn property(
        &mut self,
        head: &ItemHead<'_>,
        ty: &TypeRef<'_>,
        access: PropertyAccess,
    ) -> Written {
        self.item(head, &mut |wr| {
            wr.write_nib_masked(item_kind::PROPERTY)?;
            write_type(wr, ty)?;
            wr.write(&access)?;
            // write_err_ty, errors, batched
            write_nones(wr, 3)
        })
    }

    /// Write a stream without arguments, `Counted`, its items of type `ty` in untimed batches.
    ///
    /// # Errors
    ///
    /// When it doesn't fit the buffer.
    #[inline(never)]
    pub fn batched_stream(&mut self, head: &ItemHead<'_>, ty: &TypeRef<'_>) -> Written {
        self.item(head, &mut |wr| {
            wr.write_nib_masked(item_kind::STREAM_FN)?;
            write_type(wr, ty)?;
            wr.write(&Delivery::Counted)?;
            RefVecBuilder::<Argument<'static>>::new(wr)?.finish(wr)?;
            // return_ty, errors
            write_nones(wr, 2)?;
            wr.write(&Some(Batching::Untimed))?;
            // batch_item_ty
            write_nones(wr, 1)
        })
    }

    /// Write a method: `arguments` pushes its arguments in order.
    ///
    /// # Errors
    ///
    /// When it doesn't fit the buffer, or an error of `arguments`.
    #[inline(never)]
    pub fn method(
        &mut self,
        head: &ItemHead<'_>,
        arguments: &mut dyn FnMut(&mut ArgumentList<'_, '_>) -> Written,
        returns: Option<&TypeRef<'_>>,
    ) -> Written {
        self.item(head, &mut |wr| {
            wr.write_nib_masked(item_kind::METHOD)?;
            let mut list = ArgumentList {
                list: RefVecBuilder::new(wr)?,
                wr: &mut *wr,
            };
            arguments(&mut list)?;
            let ArgumentList { list, .. } = list;
            list.finish(wr)?;
            wr.write_bool(returns.is_some())?;
            if let Some(ty) = returns {
                write_type(wr, ty)?;
            }
            wr.write_bool(false) // errors
        })
    }

    fn item(
        &mut self,
        head: &ItemHead<'_>,
        kind: &mut dyn FnMut(&mut BufWriter<'_>) -> Written,
    ) -> Written {
        const { assert_unsized::<ApiItemKind<'static>>() };
        self.list.push_with(self.wr, |wr| {
            wr.write_unib32(head.id)?;
            nested(wr, |wr| kind(wr))?;
            wr.write(&Multiplicity::Flat)?;
            wr.write_bool(false)?; // since
            wr.write(&head.ident)?;
            write_lines(wr, head.docs)?;
            // optional, meta, identity
            write_nones(wr, 3)
        })
    }
}

impl TypeList<'_, '_> {
    /// Write a struct after the types before it: its index is the number of those.
    ///
    /// # Errors
    ///
    /// When it doesn't fit the buffer, or an origin without a named unit.
    #[inline(never)]
    pub fn structure(&mut self, item: &StructRef<'_>) -> Written {
        self.ty(item.crate_idx, type_kind::STRUCT, &mut |wr| {
            write_struct(wr, item)
        })
    }

    /// Write an enum after the types before it: its index is the number of those.
    ///
    /// # Errors
    ///
    /// When it doesn't fit the buffer.
    #[inline(never)]
    pub fn enumeration(&mut self, item: &EnumRef<'_>) -> Written {
        self.ty(item.crate_idx, type_kind::ENUM, &mut |wr| {
            write_enum(wr, item)
        })
    }

    /// `TypeLocation::InLine` of a type of the `kind` whose definition `write` writes.
    fn ty(
        &mut self,
        crate_idx: u32,
        kind: u32,
        write: &mut dyn FnMut(&mut BufWriter<'_>) -> Written,
    ) -> Written {
        self.list.push_with(self.wr, |wr| {
            wr.write_un8(2, 0)?;
            nested(wr, |wr| {
                wr.write_unib32(kind)?;
                nested(wr, |wr| write(wr))
            })?;
            wr.write_unib32(crate_idx)
        })
    }
}

/// The numbers of the [Type]s written here.
mod type_kind {
    pub const BOOL: u32 = 0;
    pub const NUMERIC_ANY: u32 = 1;
    pub const OUT_OF_LINE: u32 = 2;
    pub const STRING: u32 = 4;
    pub const STRUCT: u32 = 8;
    pub const ENUM: u32 = 9;
    pub const MAX_LEN: u32 = 15;
    pub const INSTANCE: u32 = 16;
    pub const PARAM: u32 = 17;
}

/// The numbers of the [ApiItemKind]s written here.
mod item_kind {
    pub const METHOD: u8 = 0;
    pub const PROPERTY: u8 = 1;
    pub const STREAM_FN: u8 = 5;
}

/// The numbers of the [MarkerDef]s written here.
mod marker_kind {
    pub const UNIT: u32 = 0;
    pub const SCALE: u32 = 1;
    pub const UNBOUNDED: u32 = 10;
    pub const RANGE: u32 = 11;
    pub const RANGE_DEC: u32 = 13;
    pub const ORIGIN: u32 = 14;
    pub const BASE: u32 = 22;
    pub const QUANTITY: u32 = 23;
}

/// Fails the build when values of `T` have no length around them: [nested] is not what the derive writes then.
const fn assert_unsized<T: SerializeShrinkWrap>() {
    assert!(
        matches!(T::ELEMENT_SIZE, ElementSize::Unsized),
        "written with a length around it"
    );
}

/// Write an unsized value, whose length goes around what `write` writes.
fn nested<'b>(
    wr: &mut BufWriter<'b>,
    write: impl FnOnce(&mut BufWriter<'b>) -> Written,
) -> Written {
    let around = UnsizedBuilder::new(wr)?;
    write(wr)?;
    around.finish(wr)
}

/// `count` fields that are `None` or `false`.
fn write_nones(wr: &mut BufWriter<'_>, count: usize) -> Written {
    (0..count).try_for_each(|_| wr.write_bool(false))
}

fn write_lines(wr: &mut BufWriter<'_>, lines: &[&str]) -> Written {
    wr.write(&RefVec::Slice { slice: lines })
}

#[inline(never)]
fn write_type(wr: &mut BufWriter<'_>, ty: &TypeRef<'_>) -> Written {
    const { assert_unsized::<Type<'static>>() };
    nested(wr, |wr| match *ty {
        TypeRef::Bool => wr.write_unib32(type_kind::BOOL),
        TypeRef::Number(base) => {
            wr.write_unib32(type_kind::NUMERIC_ANY)?;
            nested(wr, |wr| {
                wr.write_unib32(0)?;
                wr.write(base)
            })
        }
        TypeRef::Text { len_max } => {
            wr.write_unib32(type_kind::MAX_LEN)?;
            wr.write(&Length::Fixed(UNib32(len_max)))?;
            nested(wr, |wr| wr.write_unib32(type_kind::STRING))
        }
        TypeRef::OutOfLine(type_idx) => {
            wr.write_unib32(type_kind::OUT_OF_LINE)?;
            wr.write_unib32(type_idx)
        }
        TypeRef::Instance { type_idx, args } => {
            wr.write_unib32(type_kind::INSTANCE)?;
            wr.write_unib32(type_idx)?;
            wr.write_rev_len(args.len())?;
            args.iter().try_for_each(|arg| write_arg(wr, arg))
        }
        TypeRef::Param(number) => {
            wr.write_unib32(type_kind::PARAM)?;
            wr.write_unib32(number)
        }
    })
}

fn write_arg(wr: &mut BufWriter<'_>, arg: &ArgRef<'_>) -> Written {
    const { assert_unsized::<GenericArg<'static>>() };
    const { assert_unsized::<Value<'static>>() };
    nested(wr, |wr| match arg {
        ArgRef::Type(ty) => {
            wr.write_un8(2, 0)?;
            write_type(wr, ty)
        }
        ArgRef::Int(value) => write_const(wr, &NumericValue::I64(*value)),
        ArgRef::Int8(value) => write_const(wr, &NumericValue::I8(*value)),
    })
}

fn write_const(wr: &mut BufWriter<'_>, value: &NumericValue) -> Written {
    wr.write_un8(2, 1)?;
    nested(wr, |wr| {
        wr.write_unib32(1)?;
        wr.write(value)
    })
}

fn write_generics(wr: &mut BufWriter<'_>, generics: &[ParamRef<'_>]) -> Written {
    const { assert_unsized::<GenericParam<'static>>() };
    wr.write_rev_len(generics.len())?;
    generics.iter().try_for_each(|param| {
        nested(wr, |wr| {
            let (ident, constant) = match param {
                ParamRef::Type(ident) => (ident, None),
                ParamRef::Int(ident) => (ident, Some(NumericBaseType::I64)),
                ParamRef::Int8(ident) => (ident, Some(NumericBaseType::I8)),
            };
            wr.write(ident)?;
            nested(wr, |wr| {
                wr.write_bool(constant.is_some())?;
                match &constant {
                    Some(number) => write_type(wr, &TypeRef::Number(number)),
                    None => Ok(()),
                }
            })
        })
    })
}

fn write_struct(wr: &mut BufWriter<'_>, item: &StructRef<'_>) -> Written {
    const { assert_unsized::<Fields<'static>>() };
    wr.write(&match item.kind {
        StructKind::Wrapper { .. } => ElementSize::UnsizedFinalStructure,
        StructKind::Marker(_) => ElementSize::Unsized,
    })?;
    wr.write_unib32(item.crate_idx)?;
    write_lines(wr, &[])?;
    wr.write(&item.ident)?;
    write_generics(wr, item.generics)?;
    nested(wr, |wr| match &item.kind {
        StructKind::Wrapper { field, ty } => {
            wr.write_un8(2, 0)?;
            wr.write_rev_len(1)?;
            nested(wr, |wr| {
                write_nones(wr, 2)?; // the flags of since and default
                wr.write(&Some(*field))?;
                write_type(wr, ty)?;
                write_lines(wr, &[])?;
                // slot, series_opaque
                write_nones(wr, 2)
            })
        }
        StructKind::Marker(_) => wr.write_un8(2, 2),
    })?;
    wr.write_bool(false)?; // sparse
    wr.write_bool(item.module.is_some())?;
    if let Some(module) = item.module {
        write_lines(wr, &[module])?;
    }
    wr.write_bool(false)?; // instance_of
    wr.write_bool(true)?; // extra
    nested(wr, |wr| match &item.kind {
        StructKind::Wrapper { .. } => {
            wr.write_bool(true)?;
            wr.write_bool(false)
        }
        StructKind::Marker(marker) => {
            wr.write_bool(false)?;
            wr.write_bool(true)?;
            write_marker(wr, marker)
        }
    })
}

#[inline(never)]
fn write_marker(wr: &mut BufWriter<'_>, marker: &MarkerRef<'_>) -> Written {
    const { assert_unsized::<MarkerDef<'static>>() };
    nested(wr, |wr| match *marker {
        MarkerRef::Unit(def) => {
            wr.write_unib32(marker_kind::UNIT)?;
            wr.write(def)
        }
        MarkerRef::Base(def) => {
            wr.write_unib32(marker_kind::BASE)?;
            wr.write(def)
        }
        MarkerRef::Quantity(def) => {
            wr.write_unib32(marker_kind::QUANTITY)?;
            wr.write(def)
        }
        MarkerRef::Scale(def) => {
            wr.write_unib32(marker_kind::SCALE)?;
            nested(wr, |wr| {
                wr.write(&scale_id(def))?;
                wr.write(&def.symbol)?;
                wr.write(&def.scale)
            })
        }
        MarkerRef::Origin(def) => {
            wr.write_unib32(marker_kind::ORIGIN)?;
            nested(wr, |wr| write_origin(wr, def))
        }
        MarkerRef::Unbounded => wr.write_unib32(marker_kind::UNBOUNDED),
        MarkerRef::Range => wr.write_unib32(marker_kind::RANGE),
        MarkerRef::RangeDec => wr.write_unib32(marker_kind::RANGE_DEC),
    })
}

/// The id of a scale: one without its own is named after itself, in `exact_units`.
pub fn scale_id(def: &ScaleDef) -> MarkerId<'static> {
    def.id.unwrap_or(MarkerId {
        crate_name: "exact_units",
        name: def.name,
    })
}

fn write_origin(wr: &mut BufWriter<'_>, def: &OriginDef) -> Written {
    const { assert_unsized::<ReferenceDef<'static>>() };
    let UnitExpr::Named(unit) = def.unit else {
        return Err(ShrinkWrapError::SubtypeOutOfRange);
    };
    wr.write(&def.id)?;
    wr.write(*unit)?;
    wr.write(&def.symbol)?;
    nested(wr, |wr| {
        wr.write(&def.reference.id)?;
        wr.write(&def.reference.name)?;
        wr.write(&match def.reference.how {
            exact_units::ReferenceHow::Exact => ReferenceHow::Exact,
            exact_units::ReferenceHow::RunTime | exact_units::ReferenceHow::TimeScale(_) => {
                ReferenceHow::RunTime
            }
        })
    })?;
    wr.write(&def.offset)?;
    wr.write(&def.modulus)?;
    wr.write(&def.step)?;
    wr.write(&def.shown)
}

fn write_enum(wr: &mut BufWriter<'_>, item: &EnumRef<'_>) -> Written {
    const { assert_unsized::<Variant<'static>>() };
    wr.write(&ElementSize::SelfDescribing)?;
    wr.write(&Repr::UNib32)?;
    wr.write_unib32(item.crate_idx)?;
    write_lines(wr, &[])?;
    wr.write(&item.ident)?;
    write_generics(wr, &[])?;
    wr.write_rev_len(item.variants.len())?;
    for (number, variant) in (0..).zip(item.variants) {
        nested(wr, |wr| {
            write_lines(wr, &[])?;
            wr.write(variant)?;
            nested(wr, |wr| wr.write_un8(2, 2))?; // no fields
            wr.write_unib32(number)?;
            wr.write_bool(false) // since
        })?;
    }
    // path, instance_of
    write_nones(wr, 2)?;
    // future_version: off
    wr.write_bool(true)?;
    nested(wr, |wr| wr.write_bool(false))
}
