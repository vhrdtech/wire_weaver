//! Division by a number known before, as a multiplication.

/// Numbers below 2^31 are divided by a multiplication.
const FAST_BITS: u32 = 31;

/// A number to divide by, for a CPU without a divide instruction: what takes a division is done once, in [new](Self::new).
/// The results are exact.
///
/// ```
/// use ww_chorus::time::Divisor;
///
/// const PERIOD: Divisor = Divisor::new(10_000);
/// assert_eq!(PERIOD.divide(29_999), 2);
/// assert_eq!(PERIOD.remainder(29_999), 9_999);
/// ```
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Divisor {
    by: u32,
    /// 2^`shift` / `by`, rounded up
    multiplier: u32,
    shift: u32,
}

impl Divisor {
    /// Divides by `by`.
    ///
    /// # Panics
    ///
    /// `by` is 0 or above 2^31: at compile time in a `const`.
    pub const fn new(by: u32) -> Self {
        assert!(by != 0, "a division by zero");
        assert!(by <= 1 << 31, "a divisor of 2^31 at most");
        // so that `by` <= 2^log. The multiplier is too large by less than 1, so the quotient of n by less than n / 2^shift
        // <= 1 / 2^log <= 1 / by: too little to reach the next whole number
        let log = u32::BITS - (by - 1).leading_zeros();
        let shift = FAST_BITS + log;
        let multiplier = (1_u64 << shift).div_ceil(by as u64) as u32; // below 2^32, as `by` > 2^(log - 1) or a power of 2
        Divisor {
            by,
            multiplier,
            shift,
        }
    }

    /// `number` divided by it, rounded down. One of 2^31 or more takes a division.
    pub const fn divide(self, number: u64) -> u64 {
        if number >> FAST_BITS == 0 {
            (number * self.multiplier as u64) >> self.shift
        } else {
            number / self.by as u64
        }
    }

    /// `number` divided by it, rounded up.
    pub const fn divide_up(self, number: u32) -> u64 {
        self.divide(number as u64 + self.by as u64 - 1)
    }

    /// What is left of `number`.
    pub const fn remainder(self, number: u64) -> u32 {
        (number - self.divide(number) * self.by as u64) as u32 // below `by`
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_divides_as_a_division_does() {
        let divisors = [
            1,
            2,
            3,
            7,
            200,
            999,
            1_000,
            1_024,
            10_000,
            999_999,
            1_000_000,
            1_953_125,
            0x7FFF_FFFF,
            0x8000_0000,
        ];
        for by in divisors {
            let divisor = Divisor::new(by);
            let wide = u64::from(by);
            // around the multiples, where a quotient changes, and around the end of the multiplication
            let last = (1 << FAST_BITS) / wide;
            let multiples = [
                0,
                1,
                2,
                3,
                1_000,
                65_537,
                last / 3,
                last / 2,
                last - 1,
                last,
                last + 1,
            ];
            for multiple in multiples {
                for off in [0, 1, 2, wide / 2, wide - 1] {
                    for number in [multiple * wide + off, (multiple * wide).saturating_sub(off)] {
                        assert_eq!(divisor.divide(number), number / wide, "{number} / {by}");
                        let left = u64::from(divisor.remainder(number));
                        assert_eq!(left, number % wide, "{number} % {by}");
                        if let Ok(number) = u32::try_from(number) {
                            let up = u64::from(number).div_ceil(wide);
                            assert_eq!(divisor.divide_up(number), up, "{number} / {by}, up");
                        }
                    }
                }
            }
            assert_eq!(divisor.divide(u64::MAX), u64::MAX / wide);
        }
    }
}
