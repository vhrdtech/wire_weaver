//! Values of C variables without their types: the bits of a number, moved between memory and the wire.
//!
//! One function for all types, where a generic one would be there once per type: the static library is linked into
//! small chips.

use shrink_wrap::{BufReader, BufWriter, Error};
use ww_registry::{Limits, Number, NumberType, Shape};

/// The type of a C variable of a fixed size, by the numbers of the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plain {
    Bool,
    Number(NumberType),
}

/// The numbers of the header's `WW_BOOL` to `WW_F64`.
pub(crate) const TYPES: [Plain; 11] = [
    Plain::Bool,
    Plain::Number(NumberType::U8),
    Plain::Number(NumberType::U16),
    Plain::Number(NumberType::U32),
    Plain::Number(NumberType::U64),
    Plain::Number(NumberType::I8),
    Plain::Number(NumberType::I16),
    Plain::Number(NumberType::I32),
    Plain::Number(NumberType::I64),
    Plain::Number(NumberType::F32),
    Plain::Number(NumberType::F64),
];

/// A type of Rust that a C variable has.
pub(crate) trait CType: Copy {
    const PLAIN: Plain;

    fn to_bits(self) -> u64;

    fn from_bits(bits: u64) -> Self;
}

impl CType for bool {
    const PLAIN: Plain = Plain::Bool;

    fn to_bits(self) -> u64 {
        self.into()
    }

    fn from_bits(bits: u64) -> Self {
        bits != 0
    }
}

macro_rules! c_types {
    ($($ty:ident $bits:ident $to_bits:expr, $from_bits:expr;)*) => {$(
        impl CType for $ty {
            const PLAIN: Plain = Plain::Number(<$ty as Number>::BASE);

            fn to_bits(self) -> u64 {
                let bits: $bits = $to_bits(self);
                bits.into()
            }

            #[expect(clippy::cast_possible_truncation, reason = "the bits above are not the value's")]
            fn from_bits(bits: u64) -> Self {
                $from_bits(bits as $bits)
            }
        }
    )*};
}

/// The unsigned types are their own bits.
const fn same<T: Copy>(value: T) -> T {
    value
}

c_types! {
    u8 u8 same, same;
    u16 u16 same, same;
    u32 u32 same, same;
    i8 u8 i8::cast_unsigned, u8::cast_signed;
    i16 u16 i16::cast_unsigned, u16::cast_signed;
    i32 u32 i32::cast_unsigned, u32::cast_signed;
    f32 u32 f32::to_bits, f32::from_bits;
}

macro_rules! c_types_of_8_bytes {
    ($($ty:ident $to_bits:expr, $from_bits:expr;)*) => {$(
        impl CType for $ty {
            const PLAIN: Plain = Plain::Number(<$ty as Number>::BASE);

            fn to_bits(self) -> u64 {
                $to_bits(self)
            }

            fn from_bits(bits: u64) -> Self {
                $from_bits(bits)
            }
        }
    )*};
}

c_types_of_8_bytes! {
    u64 same, same;
    i64 i64::cast_unsigned, u64::cast_signed;
    f64 f64::to_bits, f64::from_bits;
}

impl Plain {
    /// A `uint8_t`.
    pub const BYTE: Plain = Plain::Number(NumberType::U8);

    /// The type that `shape` is stored as, `None` for a text and an enum.
    pub fn of(shape: &Shape) -> Option<Self> {
        match shape {
            Shape::Bool => Some(Plain::Bool),
            Shape::Number(number) => Some(Plain::Number(number.base)),
            Shape::Text(_) | Shape::Choice(_) => None,
        }
    }

    /// Bytes in memory; a number takes as many on the wire.
    pub const fn size(self) -> usize {
        match self {
            Plain::Bool | Plain::Number(NumberType::U8 | NumberType::I8) => 1,
            Plain::Number(NumberType::U16 | NumberType::I16) => 2,
            Plain::Number(NumberType::U32 | NumberType::I32 | NumberType::F32) => 4,
            Plain::Number(NumberType::U64 | NumberType::I64 | NumberType::F64) => 8,
        }
    }

    /// The bits of the variable at `value`.
    ///
    /// # Safety
    ///
    /// `value` points to a variable of this type that nothing writes meanwhile, but for one access of the CPU.
    pub unsafe fn load(self, value: *const u8) -> u64 {
        // SAFETY: of this size and aligned by this function's own condition; volatile, as C code changes it at any
        // time. A `bool` is read as the byte it is, so that any content is fine
        unsafe {
            match self.size() {
                1 => value.read_volatile().into(),
                2 => value.cast::<u16>().read_volatile().into(),
                4 => value.cast::<u32>().read_volatile().into(),
                _ => value.cast::<u64>().read_volatile(),
            }
        }
    }

    /// Set the variable at `value`.
    ///
    /// # Safety
    ///
    /// As for [load](Self::load), and nothing reads it meanwhile, but for one access of the CPU.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the bits above are not the value's"
    )]
    pub unsafe fn store(self, value: *mut u8, bits: u64) {
        // SAFETY: of this size and aligned by this function's own condition
        unsafe {
            match self.size() {
                1 => value.write_volatile(bits as u8),
                2 => value.cast::<u16>().write_volatile(bits as u16),
                4 => value.cast::<u32>().write_volatile(bits as u32),
                _ => value.cast::<u64>().write_volatile(bits),
            }
        }
    }

    /// Write the value as the serializer of its Rust type does.
    pub fn write(self, bits: u64, wr: &mut BufWriter<'_>) -> Result<(), Error> {
        match self {
            Plain::Bool => wr.write_bool(bits != 0),
            Plain::Number(_) => {
                let bytes = bits.to_le_bytes();
                wr.write_raw_slice(bytes.get(..self.size()).unwrap_or_default())
            }
        }
    }

    /// Read a value as the deserializer of its Rust type does.
    pub fn read(self, rd: &mut BufReader<'_>) -> Result<u64, Error> {
        match self {
            Plain::Bool => rd.read_bool().map(u64::from),
            Plain::Number(_) => {
                let bytes = rd.read_raw_slice(self.size())?;
                Ok(bytes
                    .iter()
                    .rev()
                    .fold(0, |bits, byte| (bits << 8) | u64::from(*byte)))
            }
        }
    }

    /// Whether the value is within `limits`.
    pub fn is_within(self, bits: u64, limits: &Limits) -> bool {
        let Plain::Number(base) = self else {
            return true;
        };
        match base {
            NumberType::U8 => u8::from_bits(bits).is_in(limits),
            NumberType::U16 => u16::from_bits(bits).is_in(limits),
            NumberType::U32 => u32::from_bits(bits).is_in(limits),
            NumberType::U64 => u64::from_bits(bits).is_in(limits),
            NumberType::I8 => i8::from_bits(bits).is_in(limits),
            NumberType::I16 => i16::from_bits(bits).is_in(limits),
            NumberType::I32 => i32::from_bits(bits).is_in(limits),
            NumberType::I64 => i64::from_bits(bits).is_in(limits),
            NumberType::F32 => <f32 as CType>::from_bits(bits).is_in(limits),
            NumberType::F64 => <f64 as CType>::from_bits(bits).is_in(limits),
        }
    }
}

/// A range as one of the header's calls gives it.
#[derive(Clone, Copy)]
pub(crate) enum Ends {
    F32(f32, f32),
    F64(f64, f64),
    I64(i64, i64),
    U64(u64, u64),
}

impl Ends {
    /// The limits for a number stored as `base`; [Limits::Invalid] when its type doesn't have both ends.
    pub fn limits(self, base: NumberType) -> Limits {
        match (self, base) {
            (Ends::F32(min, max), NumberType::F32) => f32::range(min, max),
            // the decimals of the `float`, not those of the `double` nearest to it
            (Ends::F32(min, max), NumberType::F64) => f32::range(min, max),
            #[expect(
                clippy::cast_possible_truncation,
                reason = "to the nearest `float`, as C does"
            )]
            (Ends::F64(min, max), NumberType::F32) => f32::range(min as f32, max as f32),
            (Ends::F64(min, max), NumberType::F64) => f64::range(min, max),
            (Ends::F32(..) | Ends::F64(..), _) => Limits::Invalid,
            (Ends::I64(min, max), base) => whole(min.into(), max.into(), base),
            (Ends::U64(min, max), base) => whole(min.into(), max.into(), base),
        }
    }
}

/// The limits of an integer type, from ends of any.
fn whole(min: i128, max: i128, base: NumberType) -> Limits {
    let (least, most): (i128, i128) = match base {
        NumberType::U8 => (0, u8::MAX.into()),
        NumberType::U16 => (0, u16::MAX.into()),
        NumberType::U32 => (0, u32::MAX.into()),
        NumberType::U64 => (0, u64::MAX.into()),
        NumberType::I8 => (i8::MIN.into(), i8::MAX.into()),
        NumberType::I16 => (i16::MIN.into(), i16::MAX.into()),
        NumberType::I32 => (i32::MIN.into(), i32::MAX.into()),
        NumberType::I64 => (i64::MIN.into(), i64::MAX.into()),
        NumberType::F32 | NumberType::F64 => return Limits::Invalid,
    };
    if min < least || max > most {
        return Limits::Invalid;
    }
    match (i64::try_from(min), i64::try_from(max)) {
        (Ok(min), Ok(max)) => Limits::Int { min, max },
        _ => Limits::Invalid,
    }
}
