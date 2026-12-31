//! A shared clock that never jumps.

use core::cell::Cell;

use ww_chorus_api::TimeQuality;
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Ppb};

use super::{BusClock, Divisor, HOLDOVER, Steer, TimeSource};

/// How fast a [SlewClock] goes to a new line: 0.5 % faster or slower than the line itself.
pub const SLEW: Ppb<i32> = Ppb::new(5_000_000);

/// An offset beyond this one is stepped over: at [SLEW] it would take longer than 26 s.
pub const STEP_FROM: Micros<u32> = Micros::new(128_000);

/// How long after its last point a source still keeps worse ones out.
const FRESH: u64 = 5_000_000;

const PPB: i64 = 1_000_000_000;

/// The odd part of [PPB], after a shift by [PPB_SHIFT].
const PPB_ODD: Divisor = Divisor::new((PPB >> PPB_SHIFT) as u32);
const PPB_SHIFT: u32 = PPB.trailing_zeros();

/// The time in which it slews by 1 µs.
const SLEW_PERIOD: Micros<u32> = Micros::new((PPB / SLEW.get() as i64) as u32);
const SLEWED: Divisor = Divisor::new(SLEW_PERIOD.get());
/// The time of the longest slew.
const SLEW_MAX: Micros<u64> = Micros::new(STEP_FROM.get() as u64 * SLEW_PERIOD.get() as u64);

const _: () = assert!(PPB % SLEW.get() as i64 == 0, "whole microseconds");

/// A shared clock that goes to each new line slowly, so that the time it shows neither jumps nor runs backwards when
/// the bus gets another time leader.
///
/// A [BusClock] for a firmware that has none: in a `Cell`, which the clock closure of the server and the bus's time
/// share by reference. A clock that is off by more than [STEP_FROM] is set at once.
///
/// A sync line comes before the bus, and the bus before a host, but a host before a bus whose leader's clock is worse
/// than [TimeQuality::HOST]. A worse source is taken once the better one gave no point for 5 s.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SlewClock {
    line: Option<(TimeSource, Steer)>,
    /// What it showed at the last point minus the line there, in µs
    off: i64,
    host_first: bool,
}

impl SlewClock {
    /// A clock without the time.
    pub const fn new() -> Self {
        SlewClock {
            line: None,
            off: 0,
            host_first: false,
        }
    }

    /// Takes a host's time before the bus's: for a board that a host steers and that is an
    /// [Explicit](super::Leadership::Explicit) time leader.
    #[must_use]
    pub const fn host_first(mut self) -> Self {
        self.host_first = true;
        self
    }

    /// A point of the time of `source`. False when a better source keeps it out. Its `local` is about now: from there on
    /// the clock goes to the new line.
    // some times a second, from several places: once in the flash
    #[inline(never)]
    pub fn steer_from(&mut self, source: TimeSource, steer: Steer) -> bool {
        if let Some((current, line)) = &self.line
            && source != *current
            && self.rank(source, steer.quality) > self.rank(*current, line.quality)
            && steer.local.raw().saturating_sub(line.local.raw()) < FRESH
        {
            return false;
        }
        let off = self.shared_at(steer.local).map_or(0, |shown| {
            shown.raw().wrapping_sub(steer.shared.raw()) as i64
        });
        self.off = match off.unsigned_abs() > u64::from(STEP_FROM.get()) {
            true => 0,
            false => off,
        };
        self.line = Some((source, steer));
        true
    }

    fn rank(&self, source: TimeSource, quality: TimeQuality) -> u8 {
        match source {
            TimeSource::Line => 0,
            TimeSource::Host if self.host_first => 1,
            TimeSource::Bus if quality <= TimeQuality::HOST => 2,
            TimeSource::Host => 3,
            TimeSource::Bus => 4,
            TimeSource::Free => 5,
        }
    }

    /// Where its time is from at `now`: [TimeSource::Free] once the last point is [HOLDOVER] old. `None` before the first
    /// point.
    pub fn source(&self, now: DeviceMicros<u64>) -> Option<TimeSource> {
        let (source, line) = self.line?;
        let coasts = now.raw().saturating_sub(line.local.raw());
        Some(match coasts < u64::from(HOLDOVER.get()) {
            true => source,
            false => TimeSource::Free,
        })
    }

    /// The shared time it shows at `local`, `None` before the first point.
    pub fn shared_at(&self, local: DeviceMicros<u64>) -> Option<UnixMicros<u64>> {
        self.shared_with(local, self.left_at(local))
    }

    /// [Self::shared_at] with what [Self::left_at] says for `local`.
    pub(super) fn shared_with(
        &self,
        local: DeviceMicros<u64>,
        left: Micros<i32>,
    ) -> Option<UnixMicros<u64>> {
        let shared = self.line_at(local)?.raw();
        let left = i64::from(left.get());
        Some(UnixMicros::from_raw(shared.wrapping_add_signed(left)))
    }

    /// The line it goes to, and where that is from.
    pub(super) fn line(&self) -> Option<(TimeSource, &Steer)> {
        self.line.as_ref().map(|(source, line)| (*source, line))
    }

    /// How far it is ahead of its line at `local`, 0 once it is there.
    pub(super) fn left_at(&self, local: DeviceMicros<u64>) -> Micros<i32> {
        let Some((_, line)) = &self.line else {
            return Micros::new(0);
        };
        let passed = local.raw().wrapping_sub(line.local.raw()) as i64;
        let passed = passed.max(0) as u64;
        if self.off == 0 || passed >= SLEW_MAX.get() {
            return Micros::new(0);
        }
        // to the nearest µs
        let slewed = SLEWED.divide(passed + u64::from(SLEW_PERIOD.get() / 2));
        // at most `STEP_FROM`
        let left = self.off.unsigned_abs().saturating_sub(slewed) as i32;
        Micros::new(if self.off < 0 { -left } else { left })
    }

    /// The shared time of its line at `local`, which it shows once it has slewed there. `None` before the first point.
    pub fn line_at(&self, local: DeviceMicros<u64>) -> Option<UnixMicros<u64>> {
        let (_, line) = self.line?;
        let passed = local.raw().wrapping_sub(line.local.raw()) as i64;
        let ahead = mul_ppb(Micros::new(passed), line.rate).get();
        let shared = line.shared.raw();
        Some(UnixMicros::from_raw(
            shared.wrapping_add_signed(passed + ahead),
        ))
    }
}

impl Default for SlewClock {
    fn default() -> Self {
        Self::new()
    }
}

impl BusClock for &Cell<SlewClock> {
    fn source(&self, now: DeviceMicros<u64>) -> Option<TimeSource> {
        self.get().source(now)
    }

    fn line_at(&self, local: DeviceMicros<u64>) -> Option<UnixMicros<u64>> {
        self.get().line_at(local)
    }

    fn steer(&mut self, steer: Steer) {
        let mut clock = self.get();
        clock.steer_from(TimeSource::Bus, steer);
        self.set(clock);
    }
}

/// How far a clock off by `rate` gets in `span`, rounded to the nearest µs.
///
/// Every reading of the clock needs it. It takes no division when that is less than 1100 µs, as in 11 s at 100 ppm.
fn mul_ppb(span: Micros<i64>, rate: Ppb<i32>) -> Micros<i64> {
    let (span, rate) = (span.get(), i64::from(rate.get()));
    if rate == 0 {
        return Micros::new(0);
    }
    if let Ok(span) = i32::try_from(span) {
        let scaled = (i64::from(span) * rate + PPB / 2) >> PPB_SHIFT;
        // rounded down also below 0
        return Micros::new(match scaled < 0 {
            true => !(PPB_ODD.divide(!scaled as u64) as i64),
            false => PPB_ODD.divide(scaled as u64) as i64,
        });
    }
    Micros::new(span / PPB * rate + (span % PPB * rate + PPB / 2).div_euclid(PPB))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPOCH: u64 = 1_798_000_000_000_000;

    fn point(local: u64, off: i64) -> Steer {
        Steer {
            local: DeviceMicros::from_raw(local),
            shared: UnixMicros::from_raw((EPOCH + local).wrapping_add_signed(off)),
            rate: Ppb::new(0),
            error: Micros::new(1),
            quality: TimeQuality::HOST,
        }
    }

    fn off(clock: &SlewClock, local: u64) -> i64 {
        let shown = clock.shared_at(DeviceMicros::from_raw(local));
        shown.expect("has the time").raw() as i64 - (EPOCH + local) as i64
    }

    /// The same with divisions only.
    fn mul_ppb_by_division(span: i64, rate: i32) -> i64 {
        let exact = i128::from(span) * i128::from(rate) + i128::from(PPB / 2);
        exact.div_euclid(PPB.into()) as i64
    }

    #[test]
    fn a_rate_is_applied_as_with_a_division() {
        let spans = [
            0,
            1,
            99,
            100,
            101,
            199,
            200,
            201,
            4_999,
            5_000,
            5_001,
            999_999,
            1_000_000,
            9_999_999,
            10_737_418,
            10_737_419,
            21_474_836,
            2_147_483_647,
            2_147_483_648,
            604_800_000_000,
        ];
        let rates = [
            0,
            1,
            49,
            50,
            1_000,
            33_333,
            99_999,
            100_000,
            200_000,
            5_000_000,
            999_999_999,
            i32::MAX,
        ];
        for span in spans {
            for rate in rates {
                for (span, rate) in [(span, rate), (-span, rate), (span, -rate), (-span, -rate)] {
                    let got = mul_ppb(Micros::new(span), Ppb::new(rate)).get();
                    let expected = mul_ppb_by_division(span, rate);
                    assert_eq!(got, expected, "{span} µs at {rate} ppb");
                }
            }
        }
        // where the rounding changes: half a microsecond more or less
        for micros in -1_200..1_200_i64 {
            for rate in [100_000, -100_000, 31_250] {
                let middle = (micros * PPB + PPB / 2) / i64::from(rate);
                for span in middle - 2..=middle + 2 {
                    let got = mul_ppb(Micros::new(span), Ppb::new(rate)).get();
                    assert_eq!(got, mul_ppb_by_division(span, rate), "{span} at {rate}");
                }
            }
        }
    }

    #[test]
    fn a_slew_ends_as_with_a_division() {
        for to in [1, -1, 77, 1_000, -1_000, 128_000, -128_000] {
            let mut clock = SlewClock::new();
            clock.steer_from(TimeSource::Bus, point(0, 0));
            clock.steer_from(TimeSource::Bus, point(0, to));
            let end = to.unsigned_abs() * u64::from(SLEW_PERIOD.get());
            let near_end = end.saturating_sub(450)..end + 450;
            let all = (0..end).step_by(end as usize / 500 + 1);
            for passed in
                all.chain(near_end)
                    .chain([SLEW_MAX.get() - 1, SLEW_MAX.get(), 1 << 31, 1 << 40])
            {
                let slewed = mul_ppb_by_division(passed as i64, SLEW.get());
                let left = to.unsigned_abs().saturating_sub(slewed as u64) as i32;
                // it showed the old line, which is behind a line further on
                let left = if to > 0 { -left } else { left };
                let got = clock.left_at(DeviceMicros::from_raw(passed)).get();
                assert_eq!(got, left, "{passed} µs of {to}");
            }
        }
    }

    #[test]
    fn it_slews_to_a_new_line_and_stays_there() {
        for to in [1_000, -1_000] {
            let mut clock = SlewClock::new();
            assert!(clock.steer_from(TimeSource::Bus, point(0, 0)));
            assert!(clock.steer_from(TimeSource::Bus, point(1_000_000, to)));
            assert_eq!(off(&clock, 1_000_000), 0);
            // 1 ms at 5 µs a ms
            assert_eq!(off(&clock, 1_100_000), to / 2);
            let line = clock.line_at(DeviceMicros::from_raw(1_100_000));
            assert_eq!(line, Some(point(1_100_000, to).shared));
            assert_eq!(off(&clock, 1_200_000), to);
            assert_eq!(off(&clock, 9_000_000), to);
            // the same line again, halfway: it goes on as before
            let mut again = clock;
            assert!(again.steer_from(TimeSource::Bus, point(1_100_000, to)));
            assert_eq!(off(&again, 1_150_000), off(&clock, 1_150_000));
        }
    }

    #[test]
    fn a_far_line_is_stepped_to() {
        let mut clock = SlewClock::new();
        clock.steer_from(TimeSource::Bus, point(0, 0));
        clock.steer_from(TimeSource::Bus, point(1_000, 128_001));
        assert_eq!(off(&clock, 1_000), 128_001);
    }

    #[test]
    fn a_worse_source_waits_until_the_better_one_is_quiet() {
        let mut clock = SlewClock::new();
        assert!(clock.steer_from(TimeSource::Host, point(0, 0)));
        assert!(clock.steer_from(TimeSource::Bus, point(1, 0)));
        assert!(!clock.steer_from(TimeSource::Host, point(5_000_000, 0)));
        let at = DeviceMicros::from_raw;
        assert_eq!(clock.source(at(5_000_000)), Some(TimeSource::Bus));
        assert!(clock.steer_from(TimeSource::Host, point(5_000_001, 0)));

        let mut clock = SlewClock::new().host_first();
        assert!(clock.steer_from(TimeSource::Bus, point(0, 0)));
        assert!(clock.steer_from(TimeSource::Host, point(1, 0)));
        assert!(!clock.steer_from(TimeSource::Bus, point(2, 0)));
        assert!(clock.steer_from(TimeSource::Line, point(3, 0)));
        assert!(!clock.steer_from(TimeSource::Host, point(4, 0)));
    }

    #[test]
    fn a_host_goes_before_a_bus_that_a_node_carries_on() {
        let carried = |local| Steer {
            quality: TimeQuality::HOST.follower(),
            ..point(local, 0)
        };
        let mut clock = SlewClock::new();
        assert!(clock.steer_from(TimeSource::Bus, point(0, 0)));
        assert!(clock.steer_from(TimeSource::Bus, carried(1)));
        assert!(clock.steer_from(TimeSource::Host, point(2, 0)));
        assert!(!clock.steer_from(TimeSource::Bus, carried(3)));
        let source = clock.source(DeviceMicros::from_raw(3));
        assert_eq!(source, Some(TimeSource::Host));
    }

    #[test]
    fn a_source_counts_until_the_holdover_is_over() {
        let at = DeviceMicros::from_raw;
        let mut clock = SlewClock::new();
        assert_eq!(clock.source(at(0)), None);
        assert!(clock.steer_from(TimeSource::Line, point(0, 0)));
        assert_eq!(clock.source(at(9_999_999)), Some(TimeSource::Line));
        assert_eq!(clock.source(at(10_000_000)), Some(TimeSource::Free));
        assert_eq!(off(&clock, 20_000_000), 0);
        assert!(clock.steer_from(TimeSource::Host, point(20_000_000, 0)));
        assert_eq!(clock.source(at(20_000_000)), Some(TimeSource::Host));
    }

    #[test]
    fn the_rate_holds_over_days() {
        let mut clock = SlewClock::new();
        let steer = Steer {
            rate: Ppb::new(-100_000),
            ..point(0, 0)
        };
        clock.steer_from(TimeSource::Line, steer);
        let week = 7 * 86_400_000_000;
        assert_eq!(off(&clock, week), -(week as i64) / 10_000);
    }
}
