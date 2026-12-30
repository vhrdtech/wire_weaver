//! The range of a number: checked on every write, and told to clients.

use crate::value::Value;

/// The values a number may take, ends included. A client's write outside is refused before the cell changes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Limits {
    /// Every value of the type.
    None,
    /// Of an integer.
    Int {
        /// The smallest.
        min: i64,
        /// The largest.
        max: i64,
    },
    /// Of an `f32` or `f64`, its ends as decimals: `min · 10^-decimals ..= max · 10^-decimals`.
    Decimal {
        /// The smallest.
        min: i64,
        /// The largest.
        max: i64,
        /// Decimal places of both, nine at most.
        decimals: u8,
    },
    /// Ends the model can't carry, see [Limits::is_valid].
    Invalid,
}

/// Decimal places tried for the end of a float range.
const DECIMALS_MAX: u8 = 9;

impl Limits {
    /// Whether the range holds a value and the model can carry its ends: the ends of a float need at most nine
    /// decimals.
    pub fn is_valid(&self) -> bool {
        match *self {
            Limits::None => true,
            Limits::Int { min, max } | Limits::Decimal { min, max, .. } => min <= max,
            Limits::Invalid => false,
        }
    }

    /// Whether every value of `inner` is one of `self`.
    pub(crate) fn contains(&self, inner: &Limits) -> bool {
        match (*self, *inner) {
            (Limits::None, _) => true,
            (Limits::Int { min, max }, Limits::Int { min: a, max: b }) => min <= a && b <= max,
            (
                Limits::Decimal { min, max, decimals },
                Limits::Decimal {
                    min: a,
                    max: b,
                    decimals: others,
                },
            ) => {
                // both in the finer steps; past the end of an `i64` an end still compares as the largest there is
                let finer = decimals.max(others);
                let scaled =
                    |end: i64, from: u8| (from..finer).fold(end, |end, _| end.saturating_mul(10));
                scaled(min, decimals) <= scaled(a, others)
                    && scaled(b, others) <= scaled(max, decimals)
            }
            _ => false,
        }
    }
}

/// How a number is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(missing_docs, reason = "the names of Rust's own types")]
pub enum NumberType {
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
}

impl NumberType {
    /// Bytes on the wire.
    pub(crate) const fn len(self) -> usize {
        match self {
            NumberType::U8 | NumberType::I8 => 1,
            NumberType::U16 | NumberType::I16 => 2,
            NumberType::U32 | NumberType::I32 | NumberType::F32 => 4,
            NumberType::U64 | NumberType::I64 | NumberType::F64 => 8,
        }
    }
}

/// A number a range can be given for.
pub trait Number: Value<Raw = Self> + Copy + Send {
    /// How it is stored.
    const BASE: NumberType;

    /// The range from `min` to `max`.
    fn range(min: Self, max: Self) -> Limits;

    /// Whether it is within `limits`; a NaN is within none.
    fn is_in(self, limits: &Limits) -> bool;
}

macro_rules! integers {
    ($($ty:ident $base:ident)*) => {$(
        impl Number for $ty {
            const BASE: NumberType = NumberType::$base;

            fn range(min: Self, max: Self) -> Limits {
                match (i64::try_from(min), i64::try_from(max)) {
                    (Ok(min), Ok(max)) => Limits::Int { min, max },
                    _ => Limits::Invalid,
                }
            }

            fn is_in(self, limits: &Limits) -> bool {
                match *limits {
                    Limits::None => true,
                    Limits::Int { min, max } => {
                        i64::try_from(self).is_ok_and(|x| min <= x && x <= max)
                    }
                    Limits::Decimal { .. } | Limits::Invalid => false,
                }
            }
        }
    )*};
}

integers!(u8 U8 u16 U16 u32 U32 u64 U64 i8 I8 i16 I16 i32 I32 i64 I64);

macro_rules! floats {
    ($($ty:ident $base:ident $ends:ident)*) => {$(
        /// The ends of a range as numbers, the same the range was made of.
        fn $ends(limits: &Limits) -> Option<($ty, $ty)> {
            let Limits::Decimal { min, max, decimals } = *limits else {
                return None;
            };
            let power = (0..decimals).fold(1.0, |power, _| power * 10.0);
            Some((min as $ty / power, max as $ty / power))
        }

        impl Number for $ty {
            const BASE: NumberType = NumberType::$base;

            /// The ends in the fewest decimals that give them back.
            fn range(min: Self, max: Self) -> Limits {
                let mut power: $ty = 1.0;
                for decimals in 0..=DECIMALS_MAX {
                    let end = |x: $ty| {
                        let steps = x * power;
                        // below 2^62: the cast is exact for a whole number
                        let whole = steps as i64;
                        let is_exact = steps.abs() < 4.6e18 && whole as $ty == steps;
                        (is_exact && steps / power == x).then_some(whole)
                    };
                    if let (Some(min), Some(max)) = (end(min), end(max)) {
                        return Limits::Decimal { min, max, decimals };
                    }
                    power *= 10.0;
                }
                Limits::Invalid
            }

            fn is_in(self, limits: &Limits) -> bool {
                match $ends(limits) {
                    Some((min, max)) => min <= self && self <= max,
                    None => matches!(limits, Limits::None),
                }
            }
        }
    )*};
}

floats!(f32 F32 ends_f32 f64 F64 ends_f64);

#[cfg(test)]
mod tests {
    use super::*;

    fn decimal(min: f32, max: f32) -> Option<(i64, i64, u8)> {
        let range = f32::range(min, max);
        let Limits::Decimal {
            min: a,
            max: b,
            decimals,
        } = range
        else {
            return None;
        };
        assert_eq!(ends_f32(&range), Some((min, max)), "the ends come back");
        Some((a, b, decimals))
    }

    /// The ends are the decimals a person wrote, in as few places as both need.
    #[test]
    fn float_ends_are_the_decimals_written() {
        assert_eq!(decimal(0.0, 100.0), Some((0, 100, 0)));
        assert_eq!(decimal(-0.5, 2.25), Some((-50, 225, 2)));
        assert_eq!(decimal(0.1, 0.3), Some((1, 3, 1)));
        assert_eq!(decimal(0.001, 1234.567), Some((1, 1_234_567, 3)));
        // one third as an `f32` is a number of eight decimals
        assert_eq!(decimal(0.0, 1.0 / 3.0), Some((0, 33_333_334, 8)));
        assert_eq!(decimal(0.0, 1e-12), None);
        assert_eq!(decimal(0.0, f32::NAN), None);
        assert_eq!(decimal(0.0, f32::INFINITY), None);
        assert_eq!(decimal(0.0, 1e30), None);
        let range = f64::range(1e-6, 0.123_456);
        assert_eq!(
            range,
            Limits::Decimal {
                min: 1,
                max: 123_456,
                decimals: 6
            }
        );
        assert_eq!(ends_f64(&range), Some((1e-6, 0.123_456)));
    }

    #[test]
    fn a_range_is_valid_when_it_holds_a_value() {
        assert!(u8::range(1, 1).is_valid());
        assert!(!u8::range(2, 1).is_valid());
        assert!(!f32::range(1.0, 0.0).is_valid());
        assert!(!f32::range(f32::NAN, 1.0).is_valid());
        assert!(!u64::range(0, u64::MAX).is_valid());
    }

    #[test]
    fn a_range_is_part_of_a_wider_one() {
        let outer = f32::range(-0.5, 100.0);
        for (min, max, is_part) in [
            (-0.5, 100.0, true),
            (0.125, 99.5, true),
            (-0.501, 1.0, false),
            (0.0, 100.5, false),
        ] {
            assert_eq!(
                outer.contains(&f32::range(min, max)),
                is_part,
                "{min} {max}"
            );
        }
        assert!(!outer.contains(&u8::range(0, 1)));
        assert!(Limits::None.contains(&outer));
    }

    /// A NaN is in no range, and the ends are in theirs.
    #[test]
    fn numbers_are_checked_against_their_range() {
        let limits = f32::range(0.0, 1.0);
        for (x, is_within) in [(0.0, true), (1.0, true), (1.5, false), (f32::NAN, false)] {
            assert_eq!(Number::is_in(x, &limits), is_within, "{x}");
        }
        assert!(Number::is_in(-5i8, &i8::range(-5, 5)));
        assert!(!Number::is_in(6i8, &i8::range(-5, 5)));
        assert!(!Number::is_in(u64::MAX, &u64::range(0, 5)));
    }
}
