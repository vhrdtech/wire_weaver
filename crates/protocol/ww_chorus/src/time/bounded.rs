//! A shared clock that knows how far it may be from the bus's time, for the slots of a schedule (CBUS-23).

use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Ppb};

use super::slew::SlewClock;
use super::{Divisor, Steer, TimeSource};

/// A step of a leader's own clock up to here is within what the other nodes can't tell from the scatter of its syncs.
const SMALL_STEP: Micros<u32> = Micros::new(5);

/// The time in µs in which a crystal whose rate was measured seconds ago gets off by 1 µs at most.
const DRIFT: Divisor = Divisor::new(1_000_000);

/// What a node that is the bus's time leader tells its clock ([BusClock::lead](super::BusClock::lead)): how far the
/// other nodes still are from its line.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Lead {
    /// How far the time they had before is from its line at most.
    pub off: Micros<u32>,
    /// From when on it sends its line.
    pub since: DeviceMicros<u64>,
    /// How long until they have learned it. From then on each counts in its own bound how far it still has to slew.
    pub follow: Micros<u32>,
}

impl Lead {
    /// Whether some nodes may not know of the line yet at `local`.
    fn is_settling(&self, local: DeviceMicros<u64>) -> bool {
        local.raw() < self.since.raw() + u64::from(self.follow.get())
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
///
/// A node with a better time of its own, from a sync line or a host, keeps the bus's time beside it until it is the
/// leader: [Self::read] tells the bus's, [Self::shared_at] its own.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BoundedClock {
    slew: SlewClock,
    /// The bus's time alone, the same as `slew` in a node without a time of its own
    bus: SlewClock,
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
            bus: SlewClock::new(),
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
        if source == TimeSource::Bus {
            self.overhear(steer);
        }
        let before = self.slew.line_at(steer.local);
        if !self.slew.steer_from(source, steer) {
            return false;
        }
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
        if self.lead.is_some() && lead.is_none() {
            // the bus had its line so far, which it goes on from only when that was the bus's before
            self.bus = match self.slew.line() {
                Some((TimeSource::Bus, _)) => self.slew,
                _ => SlewClock::new(),
            };
        }
        self.lead = lead;
    }

    /// See [BusClock::overhear](super::BusClock::overhear).
    pub fn overhear(&mut self, steer: Steer) {
        self.bus.steer_from(TimeSource::Bus, steer);
        self.doubt = Micros::new(0);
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

    /// The bus's time at `local` with its bound. `None` before the first point of it, and once the last one is
    /// [HOLDOVER](super::HOLDOVER) old. The leader's own time is the bus's.
    pub fn read(&self, local: DeviceMicros<u64>) -> Option<Reading> {
        let clock = match &self.lead {
            Some(_) => &self.slew,
            None => &self.bus,
        };
        let (_, line) = clock.line()?;
        let left = clock.left_at(local);
        let of_bus = match &self.lead {
            Some(lead) if lead.is_settling(local) => lead.off.get(),
            Some(_) => 0,
            None if clock.source(local) == Some(TimeSource::Bus) => {
                let passed = local.raw().saturating_sub(line.local.raw());
                let drift = DRIFT.divide_up(saturated(passed).get()) as u32; // below 2^13
                let error = line.error.get().saturating_add(drift);
                error.saturating_add(self.doubt.get())
            }
            None => return None,
        };
        Some(Reading {
            shared: clock.shared_with(local, left)?,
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
        // the others know the line then, and their own bounds count the rest
        assert_eq!(bound(&clock, 2_000_999), Some(100));
        assert_eq!(bound(&clock, 2_001_000), Some(0));
        // it leads on when its line went
        assert_eq!(clock.source(at(20_000_000)), Some(TimeSource::Free));
        assert_eq!(bound(&clock, 20_000_000), Some(0));
        clock.lead(None);
        assert_eq!(bound(&clock, 20_000_000), None);
    }

    #[test]
    fn a_node_with_a_time_of_its_own_knows_the_bus_time_until_it_leads() {
        let mut clock = BoundedClock::new();
        clock.steer_from(TimeSource::Bus, point(0, 0));
        clock.steer_from(TimeSource::Line, point(1_000, 500_000));
        clock.overhear(point(2_000, 0));
        // beside each other
        let shown = |clock: &BoundedClock| clock.shared_at(at(2_000)).map(UnixMicros::raw);
        let of_bus = |clock: &BoundedClock| clock.read(at(2_000)).map(|read| read.shared.raw());
        assert_eq!(shown(&clock), Some(EPOCH + 502_000));
        assert_eq!(of_bus(&clock), Some(EPOCH + 2_000));
        assert_eq!(bound(&clock, 2_000), Some(3));
        // a point of its own says nothing about another leader of the bus
        clock.doubt(Micros::new(1_000));
        clock.steer_from(TimeSource::Line, point(2_000, 500_000));
        assert_eq!(bound(&clock, 2_000), Some(1_003));
        // from the takeover on, its own time is the bus's
        clock.lead(Some(Lead {
            off: Micros::new(500_000),
            since: at(2_000),
            follow: Micros::new(2_000_000),
        }));
        assert_eq!(of_bus(&clock), shown(&clock));
        assert_eq!(bound(&clock, 2_000), Some(500_000));
        // the next leader may have any time
        clock.lead(None);
        assert_eq!(bound(&clock, 2_000), None);
    }

    #[test]
    fn a_leader_that_carried_the_bus_time_on_keeps_it_when_it_gives_way() {
        let mut clock = BoundedClock::new();
        clock.steer_from(TimeSource::Bus, point(0, 0));
        clock.lead(Some(Lead {
            off: Micros::new(0),
            since: at(0),
            follow: Micros::new(2_000_000),
        }));
        clock.steer_from(TimeSource::Bus, point(9_000_000, 0));
        clock.lead(None);
        assert_eq!(bound(&clock, 9_000_000), Some(3));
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
        assert_eq!(bound(&clock, 8_999_999), Some(1_000));
        assert_eq!(bound(&clock, 9_000_000), Some(0));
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
