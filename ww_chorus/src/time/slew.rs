//! A shared clock that never jumps.

use core::cell::Cell;

use ww_chorus_api::TimeQuality;
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Ppb};

use super::{BusClock, HOLDOVER, Steer, TimeSource};

/// How fast a [SlewClock] goes to a new line: 0.5 % faster or slower than the line itself.
pub const SLEW: Ppb<i32> = Ppb::new(5_000_000);

/// An offset beyond this one is stepped over: at [SLEW] it would take longer than 26 s.
pub const STEP_FROM: Micros<u32> = Micros::new(128_000);

/// How long after its last point a source still keeps worse ones out.
const FRESH: u64 = 5_000_000;

pub(super) const PPB: i64 = 1_000_000_000;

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
        let shared = self.line_at(local)?.raw();
        let left = i64::from(self.left_at(local).get());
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
        let slewed = mul_ppb(Micros::new(passed.max(0)), SLEW)
            .get()
            .unsigned_abs();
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
fn mul_ppb(span: Micros<i64>, rate: Ppb<i32>) -> Micros<i64> {
    let (span, rate) = (span.get(), i64::from(rate.get()));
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
