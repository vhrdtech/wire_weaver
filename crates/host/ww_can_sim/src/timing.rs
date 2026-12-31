//! Bit rates and the durations they give.

use std::num::NonZeroU32;
use std::time::Duration;

/// A bit rate of the bus, in bits per second.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BitRate(NonZeroU32);

impl BitRate {
    /// 125 kbit/s.
    pub const K125: Self = Self::new(NonZeroU32::new(125_000).expect("not zero"));
    /// 250 kbit/s.
    pub const K250: Self = Self::new(NonZeroU32::new(250_000).expect("not zero"));
    /// 500 kbit/s.
    pub const K500: Self = Self::new(NonZeroU32::new(500_000).expect("not zero"));
    /// 1 Mbit/s, the fastest arbitration rate.
    pub const M1: Self = Self::new(NonZeroU32::new(1_000_000).expect("not zero"));
    /// 2 Mbit/s, a data phase rate.
    pub const M2: Self = Self::new(NonZeroU32::new(2_000_000).expect("not zero"));
    /// 5 Mbit/s, a data phase rate.
    pub const M5: Self = Self::new(NonZeroU32::new(5_000_000).expect("not zero"));
    /// 8 Mbit/s, a data phase rate.
    pub const M8: Self = Self::new(NonZeroU32::new(8_000_000).expect("not zero"));

    /// Any other rate, in bits per second.
    pub const fn new(bits_per_second: NonZeroU32) -> Self {
        Self(bits_per_second)
    }

    /// How long `bits` bits take, rounded to a nanosecond.
    pub fn bits(self, bits: u32) -> Duration {
        let rate = u64::from(self.0.get());
        Duration::from_nanos((u64::from(bits) * 1_000_000_000 + rate / 2) / rate)
    }
}
