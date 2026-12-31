//! What a [Cell](crate::Cell) can hold, an argument can be and a function can return, and how each is described to
//! clients.

use exact_units::{
    Bounds, Fixed, FixedScale, Origin, Point, ScaleDef, Storage, Unit, UnitDef, UnitExpr,
};
use shrink_wrap::prelude::*;
use shrink_wrap::{ArrayString, BufReader, BufWriter, Error};

use crate::range::{Limits, Number, NumberType};

/// A string of at most `N` bytes, for a [Cell](crate::Cell).
pub type Text<const N: usize> = ArrayString<N>;

/// A type clients can read, write, pass and get back.
///
/// `bool`, the integers of 8 to 64 bits, `f32`, `f64`, [Text], `Fixed` and `Point` of `exact_units` (a number with
/// its unit), and enums made with [choice!](crate::choice).
pub trait Value: Sized + 'static {
    /// The plain form a cell keeps: the number of a `Fixed`, otherwise the type itself.
    type Raw: Copy + Send + 'static;

    /// How the type is described to clients.
    const SHAPE: Shape;

    /// The plain form of a value.
    fn to_raw(self) -> Self::Raw;

    /// The value of a plain form, `None` when the type can't hold it (a number outside the bounds of a `Fixed`).
    fn from_raw(raw: Self::Raw) -> Option<Self>;

    /// Write `raw` as the type itself is written on the wire.
    ///
    /// # Errors
    ///
    /// When it doesn't fit the writer.
    fn write(raw: &Self::Raw, wr: &mut BufWriter<'_>) -> Result<(), Error>;

    /// Read a plain form; the number of a `Fixed` is checked against its bounds.
    ///
    /// # Errors
    ///
    /// For bytes that are no value of the type.
    fn read(rd: &mut BufReader<'_>) -> Result<Self::Raw, Error>;

    /// The bounds of the type itself.
    fn limits() -> Limits {
        Limits::None
    }

    /// Whether `raw` is within `limits`.
    fn is_within(raw: &Self::Raw, limits: &Limits) -> bool {
        _ = (raw, limits);
        true
    }
}

/// How a [Value] is described to clients.
#[derive(Debug, Clone, Copy)]
pub enum Shape {
    /// `bool`.
    Bool,
    /// A number, with its unit when it has one.
    Number(NumberShape),
    /// A string of at most this many bytes.
    Text(u32),
    /// One of a list of names.
    Choice(&'static ChoiceDef),
}

impl Shape {
    /// Bytes of the longest value on the wire, at least.
    pub(crate) fn len_max(&self) -> usize {
        match self {
            Shape::Bool => 1,
            Shape::Number(number) => number.base.len(),
            // and the length behind it
            Shape::Text(len_max) => {
                usize::try_from(*len_max).map_or(usize::MAX, |len| len.saturating_add(4))
            }
            Shape::Choice(_) => 4,
        }
    }
}

/// A number of a [Shape].
#[derive(Debug, Clone, Copy)]
pub struct NumberShape {
    /// How it is stored.
    pub base: NumberType,
    /// What it measures, `None` for a bare number.
    pub quantity: Option<Quantity>,
}

/// The unit a number is in, by the definitions of `exact_units`.
#[derive(Debug, Clone, Copy)]
pub struct Quantity {
    /// The unit: `Volt`.
    pub unit: &'static UnitDef<'static>,
    /// The unit is a base of its own (`exact_units::Unit::BASE`): `Byte`, `Radian`.
    pub is_base: bool,
    /// The step of the number, in units: `Milli`. A named one.
    pub scale: &'static ScaleDef,
    /// The zero the number counts from, for a point: `Celsius`.
    pub origin: Option<&'static exact_units::OriginDef>,
}

/// An enum without fields, of a [Shape].
#[derive(Debug, Clone, Copy)]
pub struct ChoiceDef {
    /// The enum's name.
    pub name: &'static str,
    /// The names of its variants, numbered from 0.
    pub variants: &'static [&'static str],
}

impl Value for bool {
    type Raw = bool;
    const SHAPE: Shape = Shape::Bool;

    fn to_raw(self) -> bool {
        self
    }

    fn from_raw(raw: bool) -> Option<Self> {
        Some(raw)
    }

    fn write(raw: &bool, wr: &mut BufWriter<'_>) -> Result<(), Error> {
        raw.ser_shrink_wrap(wr)
    }

    fn read(rd: &mut BufReader<'_>) -> Result<bool, Error> {
        bool::des_shrink_wrap(rd)
    }
}

impl<const N: usize> Value for ArrayString<N> {
    type Raw = Self;
    const SHAPE: Shape = {
        assert!(N <= 0xFFFF, "a text of 65535 bytes at most");
        #[expect(clippy::cast_possible_truncation, reason = "checked above")]
        Shape::Text(N as u32)
    };

    fn to_raw(self) -> Self {
        self
    }

    fn from_raw(raw: Self) -> Option<Self> {
        Some(raw)
    }

    fn write(raw: &Self, wr: &mut BufWriter<'_>) -> Result<(), Error> {
        raw.ser_shrink_wrap(wr)
    }

    fn read(rd: &mut BufReader<'_>) -> Result<Self, Error> {
        Self::des_shrink_wrap(rd)
    }
}

macro_rules! numbers {
    ($($ty:ident)*) => {$(
        impl Value for $ty {
            type Raw = $ty;
            const SHAPE: Shape = Shape::Number(NumberShape {
                base: <$ty as Number>::BASE,
                quantity: None,
            });

            fn to_raw(self) -> $ty {
                self
            }

            fn from_raw(raw: $ty) -> Option<Self> {
                Some(raw)
            }

            fn write(raw: &$ty, wr: &mut BufWriter<'_>) -> Result<(), Error> {
                raw.ser_shrink_wrap(wr)
            }

            fn read(rd: &mut BufReader<'_>) -> Result<$ty, Error> {
                <$ty>::des_shrink_wrap(rd)
            }

            fn is_within(raw: &$ty, limits: &Limits) -> bool {
                raw.is_in(limits)
            }
        }
    )*};
}

numbers!(u8 u16 u32 u64 i8 i16 i32 i64 f32 f64);

/// The definition of the unit `U`, a compile error for an expression.
const fn named_unit<U: Unit>() -> &'static UnitDef<'static> {
    match U::EXPR {
        UnitExpr::Named(def) => def,
        // spirit-level: allow(C0005) evaluated when the crate is built
        _ => panic!(
            "a registry's unit has a name: declare `V/s` with `exact_units::unit!`, not as `Per<Volt, Second>`"
        ),
    }
}

/// The definition of the scale `P`, a compile error for one without a name.
const fn named_scale<P: FixedScale>() -> &'static ScaleDef {
    assert!(
        P::ID.is_some(),
        "a registry's scale has a name: declare a full scale or a ratio with `exact_units::scale!`"
    );
    &P::DEF
}

impl<U, P, T, B> Value for Fixed<U, P, T, B>
where
    U: Unit,
    P: FixedScale,
    T: Storage + Number,
    B: Bounds<T>,
{
    type Raw = T;
    const SHAPE: Shape = Shape::Number(NumberShape {
        base: T::BASE,
        quantity: Some(Quantity {
            unit: named_unit::<U>(),
            is_base: U::BASE.is_some(),
            scale: named_scale::<P>(),
            origin: None,
        }),
    });

    fn to_raw(self) -> T {
        self.get()
    }

    fn from_raw(raw: T) -> Option<Self> {
        Self::try_new(raw).ok()
    }

    // `Fixed` is transparent: its bytes are those of its number
    fn write(raw: &T, wr: &mut BufWriter<'_>) -> Result<(), Error> {
        T::write(raw, wr)
    }

    fn read(rd: &mut BufReader<'_>) -> Result<T, Error> {
        let raw = T::read(rd)?;
        match B::contains(raw) {
            true => Ok(raw),
            false => Err(Error::SubtypeOutOfRange),
        }
    }

    fn limits() -> Limits {
        match (B::MIN, B::MAX) {
            (Some(min), Some(max)) => T::range(min, max),
            _ => Limits::None,
        }
    }

    fn is_within(raw: &T, limits: &Limits) -> bool {
        Number::is_in(*raw, limits)
    }
}

impl<O, U, P, T, B> Value for Point<O, Fixed<U, P, T, B>>
where
    O: Origin<Unit = U>,
    U: Unit,
    P: FixedScale,
    T: Storage + Number,
    B: Bounds<T>,
{
    type Raw = T;
    const SHAPE: Shape = Shape::Number(NumberShape {
        base: T::BASE,
        quantity: Some(Quantity {
            unit: named_unit::<U>(),
            is_base: U::BASE.is_some(),
            scale: named_scale::<P>(),
            origin: Some(&O::DEF),
        }),
    });

    fn to_raw(self) -> T {
        self.raw()
    }

    fn from_raw(raw: T) -> Option<Self> {
        Fixed::from_raw(raw).map(Point::new)
    }

    fn write(raw: &T, wr: &mut BufWriter<'_>) -> Result<(), Error> {
        T::write(raw, wr)
    }

    fn read(rd: &mut BufReader<'_>) -> Result<T, Error> {
        <Fixed<U, P, T, B> as Value>::read(rd)
    }

    fn limits() -> Limits {
        <Fixed<U, P, T, B> as Value>::limits()
    }

    fn is_within(raw: &T, limits: &Limits) -> bool {
        Number::is_in(*raw, limits)
    }
}
