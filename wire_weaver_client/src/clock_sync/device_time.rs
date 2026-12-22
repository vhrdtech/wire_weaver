//! Device timestamps in nanoseconds and back, and the [SteerPointOwned] for a fit.

use super::Fit;
use ww_si::exact_units::Magnitude;
use ww_si::ww_numeric::{NumericBaseType, NumericValue};
use ww_si::{Prefix, Second, Unwrapper};
use ww_timebase::SteerPointOwned;

/// Why a device timestamp can't be used.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DeviceTimeError {
    /// A float, a value that doesn't fit in `u64` nanoseconds, or a prefix that isn't a rational number of them.
    NotATime,
    /// The prefix or storage changed from the first `now()` reading.
    FormatChanged,
}

impl core::fmt::Display for DeviceTimeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            DeviceTimeError::NotATime => {
                write!(f, "device time is not an integer that fits in u64 ns")
            }
            DeviceTimeError::FormatChanged => {
                write!(f, "device time changed its prefix or storage")
            }
        }
    }
}

impl core::error::Error for DeviceTimeError {}

/// A device's time in nanoseconds and back, in the prefix and storage its `Clock::now()` answers with: unwraps a
/// `U32` of µs as it wraps, and writes [SteerPointOwned]s the device can read (a device without 64-bit numbers gets
/// 32-bit ones, wrapping as its `now()` does).
#[derive(Clone, Debug)]
pub struct DeviceTime {
    prefix: Prefix,
    /// Nanoseconds per unit of `prefix` as `(num, den)`: `(1000, 1)` for µs, `(1_953_125, 64)` for `Pow2` 2⁻¹⁵ s.
    ns_per_unit: (i128, i128),
    storage: NumericBaseType,
    unwrapper: Unwrapper,
}

impl DeviceTime {
    /// From the first `now()` reading.
    pub fn new(now: &Second) -> Result<Self, DeviceTimeError> {
        if now.value.is_float() {
            return Err(DeviceTimeError::NotATime);
        }
        let (num, den) = now
            .prefix
            .magnitude()
            .and_then(|m| m.checked_mul(Magnitude::pow10(9)).ok())
            .and_then(|m| m.to_ratio())
            .ok_or(DeviceTimeError::NotATime)?;
        let ns_per_unit = (
            i128::try_from(num).map_err(|_| DeviceTimeError::NotATime)?,
            i128::try_from(den).map_err(|_| DeviceTimeError::NotATime)?,
        );
        Ok(DeviceTime {
            prefix: now.prefix,
            ns_per_unit,
            storage: now.value.ty(),
            unwrapper: Unwrapper::default(),
        })
    }

    /// A `now()` reading (or any full-width device timestamp after the previous one, less than half a wrap
    /// later) in nanoseconds since the device's clock started.
    pub fn to_ns(&mut self, t: &Second) -> Result<u64, DeviceTimeError> {
        if t.prefix != self.prefix || t.value.ty() != self.storage {
            return Err(DeviceTimeError::FormatChanged);
        }
        let full = self
            .unwrapper
            .unwrap(*t)
            .map_err(|_| DeviceTimeError::NotATime)?;
        let v = full.value.to_i128().ok_or(DeviceTimeError::NotATime)?;
        self.ns(v)
            .and_then(|ns| u64::try_from(ns).ok())
            .ok_or(DeviceTimeError::NotATime)
    }

    /// Nanoseconds as a device timestamp in its prefix (rounded down) and storage (wrapping).
    pub fn to_device(&self, ns: i128) -> Result<Second, DeviceTimeError> {
        self.units_to_device(self.units(ns)?)
    }

    /// The steer point for `fit` at device time `local` (ns): `local` rounded down to the device's prefix, and the
    /// shared time of exactly that value. The fit is over the host's monotonic clock, `utc_offset` (ns, from
    /// [HostClock::utc_offset](super::HostClock::utc_offset)) turns it into UTC; `error` is the host's estimate
    /// of its error ([Fit::error_us]).
    pub fn steer_point(
        &self,
        fit: &Fit,
        local: u64,
        utc_offset: i128,
    ) -> Result<SteerPointOwned, DeviceTimeError> {
        let units = self.units(local as i128)?;
        let exact = self.ns(units).ok_or(DeviceTimeError::NotATime)?;
        let shared = i128::from(fit.shared_at(exact as u64)) + utc_offset;
        let shared_us =
            u64::try_from(shared.div_euclid(1000)).map_err(|_| DeviceTimeError::NotATime)?;
        Ok(SteerPointOwned {
            local: self.units_to_device(units)?,
            shared: ww_timebase::UnixMicros::from_raw(shared_us),
            rate: ww_timebase::Ppb::new(fit.rate_ppb),
            error: ww_timebase::Micros::new(fit.error_us()),
            steerer: None,
        })
    }

    /// `ns` in whole units of the device's prefix, rounded down.
    fn units(&self, ns: i128) -> Result<i128, DeviceTimeError> {
        let (num, den) = self.ns_per_unit;
        ns.checked_mul(den)
            .map(|x| x.div_euclid(num))
            .ok_or(DeviceTimeError::NotATime)
    }

    /// `units` of the device's prefix in nanoseconds, rounded down.
    fn ns(&self, units: i128) -> Option<i128> {
        let (num, den) = self.ns_per_unit;
        Some(units.checked_mul(num)?.div_euclid(den))
    }

    fn units_to_device(&self, units: i128) -> Result<Second, DeviceTimeError> {
        let value: NumericValue = self
            .storage
            .from_i128_wrapping(units)
            .ok_or(DeviceTimeError::NotATime)?;
        Ok(Second::from_parts(self.prefix, value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtc_ticks_of_32768_hz() {
        // an RTC counting 2⁻¹⁵ s: 30.517578125 µs per tick
        let tick = Prefix::from_magnitude(&Magnitude::pow2(-15)).unwrap();
        let first = Second::new(tick, 32768u32);
        let dt = DeviceTime::new(&first).unwrap();
        let mut dt2 = dt.clone();
        assert_eq!(dt2.to_ns(&first).unwrap(), 1_000_000_000);
        assert_eq!(
            dt2.to_ns(&Second::new(tick, 32769u32)).unwrap(),
            1_000_030_517
        );
        assert_eq!(
            dt.to_device(1_000_030_600).unwrap(),
            Second::new(tick, 32769u32)
        );
    }

    #[test]
    fn u32_micros_device_unwraps_and_steers_wrapped() {
        // a device with 32-bit µs: now() wraps every 71.6 minutes
        let first = Second::micro(u32::MAX - 1_000_000);
        let mut dt = DeviceTime::new(&first).unwrap();
        assert_eq!(
            dt.to_ns(&first).unwrap(),
            (u32::MAX as u64 - 1_000_000) * 1000
        );
        let after_wrap = Second::micro(500_000u32);
        let ns = dt.to_ns(&after_wrap).unwrap();
        assert_eq!(ns, ((1u64 << 32) + 500_000) * 1000);
        // a fit where shared = local + 1 s, at the same rate
        let fit = Fit {
            local: ns,
            shared: ns as i64 + 1_000_000_000,
            rate_ppb: 0,
            min_rtt: 0,
            max_rtt: 0,
            used: 4,
            residual_rms: 0,
            rate_sensitivity: 0,
            prior: false,
        };
        // UTC is the monotonic clock + 1.7e18 ns
        let utc = 1_700_000_000_000_000_000;
        let p = dt.steer_point(&fit, ns + 1_234, utc).unwrap();
        // 32-bit µs again, wrapped as the device's own clock: 1.234 µs is cut to 1 µs, shared of exactly that
        assert_eq!(p.local, Second::micro(500_001u32));
        let shared_ns = ns as i128 + 1000 + 1_000_000_000 + utc;
        assert_eq!(p.shared.raw() as i128, shared_ns / 1000);
        assert_eq!(p.rate.get(), 0);
        // a different storage is refused
        assert_eq!(
            dt.to_ns(&Second::micro(5u64)),
            Err(DeviceTimeError::FormatChanged)
        );
        assert_eq!(
            DeviceTime::new(&Second::from_parts(Prefix::Micro, NumericValue::F32(1.0)))
                .unwrap_err(),
            DeviceTimeError::NotATime
        );
    }

    #[test]
    fn u64_micros_device() {
        let mut dt = DeviceTime::new(&Second::micro(5u64)).unwrap();
        assert_eq!(dt.to_ns(&Second::micro(7u64)).unwrap(), 7_000);
        let fit = Fit {
            local: 7_000,
            shared: 1_000_000_000_000,
            rate_ppb: -1000,
            min_rtt: 0,
            max_rtt: 0,
            used: 4,
            residual_rms: 0,
            rate_sensitivity: 0,
            prior: false,
        };
        let p = dt.steer_point(&fit, 7_000, 0).unwrap();
        assert_eq!(p.local, Second::micro(7u64));
        assert_eq!(p.shared.raw(), 1_000_000_000);
        assert_eq!(p.rate.get(), -1000);
        // before the Unix epoch: refused
        assert!(dt.steer_point(&fit, 7_000, -2_000_000_000_000).is_err());
    }
}
