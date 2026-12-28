//! A shared clock that knows how far it may be from the bus's time, for the slots of a schedule (CBUS-23).

use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Ppb};

use super::slew::{PPB, SLEW, STEP_FROM, SlewClock};
use super::{Steer, TimeSource};

/// A step of a leader's own clock up to here is within what the other nodes can't tell from the scatter of its syncs.
const SMALL_STEP: Micros<u32> = Micros::new(5);

/// How much local time it takes to slew by 1 µs, in µs.
const SLEW_TIME: u64 = (PPB / SLEW.get() as i64) as u64;

/// The time in µs in which a crystal whose rate was measured seconds ago gets off by 1 µs at most.
const DRIFT: u32 = 1_000_000;

/// What a node that is the bus's time leader tells its clock ([BusClock::lead](super::BusClock::lead)): how far the
/// other nodes still are from its line.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Lead {
    /// How far the time they had before is from its line at most.
    pub off: Micros<u32>,
    /// From when on it sends its line.
    pub since: DeviceMicros<u64>,
    /// How long until they have learned it. Then they slew to it.
    pub follow: Micros<u32>,
}

impl Lead {
    /// Whether some nodes may not have arrived at the line by `local`.
    fn is_settling(&self, local: DeviceMicros<u64>) -> bool {
        // a clock that is farther off steps
        let slews = u64::from(self.off.get().min(STEP_FROM.get())) * SLEW_TIME;
        let until = self.since.raw() + u64::from(self.follow.get()) + slews;
        local.raw() < until
    }
}

/// What a [BoundedClock] shows at one moment.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    /// The shared time.
    pub shared: UnixMicros<u64>,
    /// How far it may be from the time of another node on the bus.
    pub bound: Micros<u32>,
    /// Shared rate minus local rate, of the line it goes to.
    rate: Ppb<i32>,
    /// How far it is still ahead of that line.
    left: Micros<i32>,
}

impl Reading {
    /// The node's own time that passes while the shared time moves on by `span`, up to a few seconds.
    pub const fn local_span(&self, span: Micros<u32>) -> Micros<u32> {
        let span = span.get() as i64;
        // 1100 / 2^40 is 1 ppb, without a division
        let rate = (span * self.rate.get() as i64 * 1100) >> 40;
        let left = self.left.get() as i64;
        // 5 / 1024 is about the 0.5 % of the slew
        let slewed = (span * 5) >> 10;
        let slewed = if left > slewed {
            slewed
        } else if left < -slewed {
            -slewed
        } else {
            left
        };
        let local = span - rate + slewed;
        Micros::new(if local > 0 { local as u32 } else { 0 })
    }
}

/// A [SlewClock] that knows how far it may be from the time of the other nodes.
///
/// The bound adds up the error of the last point of the bus's time, what is left of the slew, the drift since then, and
/// what the node knows about a change of the leader. The time leader gives the bus its time, so its own error doesn't
/// count, also when it runs free. It counts how far the others still are from its line.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BoundedClock {
    slew: SlewClock,
    /// While the node is the time leader
    lead: Option<Lead>,
    /// How far the line of a new leader is from the one it follows still
    doubt: Micros<u32>,
}

impl BoundedClock {
    /// A clock without the time.
    pub const fn new() -> Self {
        BoundedClock {
            slew: SlewClock::new(),
            lead: None,
            doubt: Micros::new(0),
        }
    }

    /// As [SlewClock::host_first].
    #[must_use]
    pub const fn host_first(self) -> Self {
        BoundedClock {
            slew: self.slew.host_first(),
            ..self
        }
    }

    /// As [SlewClock::steer_from]. When the node is the time leader, a step of its line is one that the other nodes have
    /// to follow first.
    pub fn steer_from(&mut self, source: TimeSource, steer: Steer) -> bool {
        let before = self.slew.line_at(steer.local);
        if !self.slew.steer_from(source, steer) {
            return false;
        }
        self.doubt = Micros::new(0);
        if let (Some(lead), Some(before)) = (&mut self.lead, before) {
            let step = saturated(before.raw().abs_diff(steer.shared.raw()));
            if step > SMALL_STEP {
                let still = match lead.is_settling(steer.local) {
                    true => lead.off.get(),
                    false => 0,
                };
                lead.off = Micros::new(still.saturating_add(step.get()));
                lead.since = steer.local;
            }
        }
        true
    }

    /// See [BusClock::lead](super::BusClock::lead).
    pub fn lead(&mut self, lead: Option<Lead>) {
        self.lead = lead;
    }

    /// See [BusClock::doubt](super::BusClock::doubt).
    pub fn doubt(&mut self, off: Micros<u32>) {
        self.doubt = off;
    }

    /// As [SlewClock::source].
    pub fn source(&self, now: DeviceMicros<u64>) -> Option<TimeSource> {
        self.slew.source(now)
    }

    /// As [SlewClock::shared_at].
    pub fn shared_at(&self, local: DeviceMicros<u64>) -> Option<UnixMicros<u64>> {
        self.slew.shared_at(local)
    }

    /// As [SlewClock::line_at].
    pub fn line_at(&self, local: DeviceMicros<u64>) -> Option<UnixMicros<u64>> {
        self.slew.line_at(local)
    }

    /// The shared time at `local` with its bound. `None` without the bus's time: before the first point, once the last one
    /// is [HOLDOVER](super::HOLDOVER) old, and for a node with a time of its own that isn't the leader.
    pub fn read(&self, local: DeviceMicros<u64>) -> Option<Reading> {
        let (source, line) = self.slew.line()?;
        let left = self.slew.left_at(local);
        let of_bus = match &self.lead {
            Some(lead) if lead.is_settling(local) => lead.off.get(),
            Some(_) => 0,
            None if self.source(local) == Some(TimeSource::Bus) => {
                debug_assert!(source == TimeSource::Bus, "the source of its line");
                let passed = local.raw().saturating_sub(line.local.raw());
                let drift = saturated(passed).get().div_ceil(DRIFT);
                let error = line.error.get().saturating_add(drift);
                error.saturating_add(self.doubt.get())
            }
            None => return None,
        };
        Some(Reading {
            shared: self.slew.shared_at(local)?,
            bound: Micros::new(of_bus.saturating_add(left.get().unsigned_abs())),
            rate: line.rate,
            left,
        })
    }
}

impl Default for BoundedClock {
    fn default() -> Self {
        Self::new()
    }
}

/// `span` in µs, the longest one for a longer one.
pub(super) fn saturated(span: u64) -> Micros<u32> {
    Micros::new(u32::try_from(span).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ww_chorus_api::TimeQuality;

    const EPOCH: u64 = 1_798_000_000_000_000;

    fn at(local: u64) -> DeviceMicros<u64> {
        DeviceMicros::from_raw(local)
    }

    fn point(local: u64, off: i64) -> Steer {
        Steer {
            local: at(local),
            shared: UnixMicros::from_raw((EPOCH + local).wrapping_add_signed(off)),
            rate: Ppb::new(0),
            error: Micros::new(3),
            quality: TimeQuality::LINE,
        }
    }

    fn bound(clock: &BoundedClock, local: u64) -> Option<u32> {
        clock.read(at(local)).map(|reading| reading.bound.get())
    }

    #[test]
    fn the_bound_counts_the_error_the_slew_and_the_drift() {
        let mut clock = BoundedClock::new();
        assert_eq!(bound(&clock, 0), None);
        clock.steer_from(TimeSource::Bus, point(0, 0));
        assert_eq!(bound(&clock, 0), Some(3));
        assert_eq!(bound(&clock, 9_999_999), Some(13));
        // the time leader is silent for too long
        assert_eq!(bound(&clock, 10_000_000), None);
        clock.steer_from(TimeSource::Bus, point(10_000_000, 1_000));
        assert_eq!(bound(&clock, 10_000_000), Some(1_003));
        assert_eq!(bound(&clock, 10_100_000), Some(504));
        assert_eq!(bound(&clock, 10_200_000), Some(4));
    }

    #[test]
    fn a_new_leader_with_another_time_is_a_doubt_until_the_next_point() {
        let mut clock = BoundedClock::new();
        clock.steer_from(TimeSource::Bus, point(0, 0));
        clock.doubt(Micros::new(1_000));
        assert_eq!(bound(&clock, 0), Some(1_003));
        clock.steer_from(TimeSource::Bus, point(1_000, 0));
        assert_eq!(bound(&clock, 1_000), Some(3));
    }

    #[test]
    fn a_time_of_its_own_counts_for_the_leader_only() {
        let mut clock = BoundedClock::new();
        clock.steer_from(TimeSource::Line, point(0, 0));
        assert_eq!(bound(&clock, 0), None);
        let lead = Lead {
            off: Micros::new(100),
            since: at(1_000),
            follow: Micros::new(2_000_000),
        };
        clock.lead(Some(lead));
        assert_eq!(bound(&clock, 1_000), Some(100));
        // 100 µs take the others 20 ms
        assert_eq!(bound(&clock, 2_020_999), Some(100));
        assert_eq!(bound(&clock, 2_021_000), Some(0));
        // it leads on when its line went
        assert_eq!(clock.source(at(20_000_000)), Some(TimeSource::Free));
        assert_eq!(bound(&clock, 20_000_000), Some(0));
        clock.lead(None);
        assert_eq!(bound(&clock, 20_000_000), None);
    }

    #[test]
    fn the_others_have_to_follow_a_step_of_the_leader() {
        let mut clock = BoundedClock::new();
        clock.steer_from(TimeSource::Line, point(0, 0));
        clock.lead(Some(Lead {
            off: Micros::new(0),
            since: at(0),
            follow: Micros::new(2_000_000),
        }));
        clock.steer_from(TimeSource::Line, point(5_000_000, 5));
        assert_eq!(bound(&clock, 6_000_000), Some(0), "too small to tell");
        clock.steer_from(TimeSource::Line, point(7_000_000, 1_005));
        // its own slew is over after 200 ms
        assert_eq!(bound(&clock, 7_200_000), Some(1_000));
        assert_eq!(bound(&clock, 9_199_999), Some(1_000));
        assert_eq!(bound(&clock, 9_200_000), Some(0));
    }

    #[test]
    fn a_span_of_shared_time_is_found_on_the_own_clock() {
        for (ppb, step) in [(100_000, 0), (-100_000, 20), (0, -20), (40_000, 900)] {
            let mut clock = BoundedClock::new();
            let steer = |local, off| Steer {
                rate: Ppb::new(ppb),
                ..point(local, off)
            };
            clock.steer_from(TimeSource::Bus, steer(0, 0));
            let moved = i64::from(ppb) / 1_000;
            clock.steer_from(TimeSource::Bus, steer(1_000_000, moved + step));
            let from = clock.read(at(1_000_000)).expect("has the time");
            for span in [0, 200, 6_000, 100_000, 1_000_000] {
                let local = from.local_span(Micros::new(span)).get();
                let shown = clock.shared_at(at(1_000_000 + u64::from(local)));
                let passed = shown.expect("has the time").raw() - from.shared.raw();
                // 5 / 1024 against 0.5 %, and the division
                let near = 3 + u64::from(span) / 5_000;
                let off = passed.abs_diff(span.into());
                assert!(off <= near, "{ppb} ppb, {step} µs: {passed} for {span}");
            }
        }
    }
}
