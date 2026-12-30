//! When a controller that went bus-off tries the bus again.

use canzone::BusOffState;
use embassy_time::{Duration, Instant};

/// How long a node waits before it comes back from bus-off.
///
/// A controller goes bus-off after too many errors of its own frames: a short, a broken wire, a wrong bit rate. If it
/// came back at once and the fault were still there, it would send damaged frames without a pause and disturb the
/// other nodes. So it waits: `first` after a single fault, then twice as long each time, up to `longest`. After
/// [GOOD_AFTER] on the bus the next wait is `first` again.
///
/// After the end of a fault the node is back within `longest`, and the 1.4 ms that the recovery itself takes at 1
/// Mbit/s.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BusOffRecovery {
    first: Duration,
    longest: Duration,
}

/// How long a node has to stay on the bus until a fault counts as over.
pub const GOOD_AFTER: Duration = Duration::from_secs(1);

impl BusOffRecovery {
    /// 10 ms at first, 200 ms at most.
    pub const DEFAULT: Self = Self::new(Duration::from_millis(10), Duration::from_millis(200));

    /// Waits `first`, then twice as long each time, up to `longest`. The same time twice is a fixed wait.
    ///
    /// # Panics
    /// When `first` is zero or longer than `longest`.
    pub const fn new(first: Duration, longest: Duration) -> Self {
        assert!(first.as_ticks() > 0, "a node waits before it tries again");
        assert!(
            first.as_ticks() <= longest.as_ticks(),
            "the first wait is the shortest"
        );
        Self { first, longest }
    }
}

impl Default for BusOffRecovery {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// What to do now.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Nothing,
    /// Look again at this time.
    WaitUntil(Instant),
    /// Start the recovery.
    Recover,
}

enum Phase {
    /// Since then, or since the start of the driver.
    OnBus(Option<Instant>),
    WaitingUntil(Instant),
    Recovering,
}

/// Follows one controller.
pub(crate) struct Tracker {
    policy: BusOffRecovery,
    next_wait: Duration,
    phase: Phase,
    /// Bus-offs nobody asked for yet.
    count: u32,
}

impl Tracker {
    pub(crate) const fn new(policy: BusOffRecovery) -> Self {
        Self {
            policy,
            next_wait: policy.first,
            phase: Phase::OnBus(None),
            count: 0,
        }
    }

    /// Whether [Self::step] has nothing to do, whatever the time is.
    pub(crate) const fn is_settled(&self, seen: BusOffState) -> bool {
        matches!((seen, &self.phase), (BusOffState::OnBus, Phase::OnBus(_)))
    }

    pub(crate) fn step(&mut self, seen: BusOffState, now: Instant) -> Step {
        match (seen, &self.phase) {
            (BusOffState::OnBus, Phase::OnBus(_)) => Step::Nothing,
            (BusOffState::OnBus, _) => {
                self.phase = Phase::OnBus(Some(now));
                Step::Nothing
            }
            (BusOffState::Recovering, _) => {
                self.phase = Phase::Recovering;
                Step::Nothing
            }
            (BusOffState::Stopped, &Phase::WaitingUntil(at)) if at <= now => {
                self.phase = Phase::Recovering;
                Step::Recover
            }
            (BusOffState::Stopped, &Phase::WaitingUntil(at)) => Step::WaitUntil(at),
            (BusOffState::Stopped, &Phase::OnBus(since)) => {
                let is_good = since.is_none_or(|t| now.saturating_duration_since(t) >= GOOD_AFTER);
                if is_good {
                    self.next_wait = self.policy.first;
                }
                self.stopped(now)
            }
            (BusOffState::Stopped, Phase::Recovering) => self.stopped(now),
        }
    }

    fn stopped(&mut self, now: Instant) -> Step {
        self.count = self.count.saturating_add(1);
        let at = now.saturating_add(self.next_wait);
        self.next_wait = (self.next_wait + self.next_wait).min(self.policy.longest);
        self.phase = Phase::WaitingUntil(at);
        Step::WaitUntil(at)
    }

    pub(crate) fn take_count(&mut self) -> u32 {
        core::mem::take(&mut self.count)
    }
}

/// Tells the interrupt when the receive half has to look, which waits for the end of a bus-off with a timer of its task.
///
/// By the state, not by the interrupt's flag: whoever sees the flag first clears it, also a task.
pub(crate) struct Watch {
    /// At the last interrupt
    was_off: bool,
}

impl Watch {
    pub(crate) const fn new() -> Self {
        Watch { was_off: false }
    }

    /// With each interrupt, as one comes with every change. True while the controller `is_off` the bus, also when nothing
    /// seems to have changed: it may have come back and left again in between. True once more when it came back, so that
    /// [Tracker] notes since when it is on the bus.
    pub(crate) const fn is_due(&mut self, is_off: bool) -> bool {
        let was_off = self.was_off;
        self.was_off = is_off;
        is_off || was_off
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use BusOffState::{OnBus, Recovering, Stopped};

    fn at(ms: u64) -> Instant {
        Instant::from_millis(ms)
    }

    /// Goes bus-off at `now` and comes back when the tracker says so; the time it recovers.
    fn stop(tracker: &mut Tracker, now: u64) -> u64 {
        let Step::WaitUntil(until) = tracker.step(Stopped, at(now)) else {
            panic!("a stopped node waits");
        };
        assert_eq!(
            tracker.step(Stopped, until - Duration::from_ticks(1)),
            Step::WaitUntil(until),
            "a look before the time doesn't move it"
        );
        assert_eq!(tracker.step(Stopped, until), Step::Recover);
        until.as_millis()
    }

    #[test]
    fn waits_longer_while_the_fault_stays() {
        let mut tracker = Tracker::new(BusOffRecovery::DEFAULT);
        let mut now = 5000;
        let mut waits = [0; 7];
        for wait in &mut waits {
            let back = stop(&mut tracker, now);
            *wait = back - now;
            // the recovery ends, the next frame meets the fault
            now = back + 1;
            assert_eq!(tracker.step(Recovering, at(now)), Step::Nothing);
            now += 2;
            assert_eq!(tracker.step(OnBus, at(now)), Step::Nothing);
            now += 1;
        }
        assert_eq!(waits, [10, 20, 40, 80, 160, 200, 200]);
        assert_eq!(tracker.take_count(), 7);
        assert_eq!(tracker.take_count(), 0);
    }

    #[test]
    fn a_second_on_the_bus_ends_a_fault() {
        let mut tracker = Tracker::new(BusOffRecovery::DEFAULT);
        let mut back = 0;
        for _ in 0..4 {
            back = stop(&mut tracker, back + 5);
        }
        assert_eq!(tracker.step(OnBus, at(back + 2)), Step::Nothing);
        assert_eq!(tracker.step(OnBus, at(back + 900)), Step::Nothing);
        let again = back + 1002;
        assert_eq!(stop(&mut tracker, again) - again, 10);
    }

    #[test]
    fn a_node_that_stops_again_unseen_still_waits() {
        let mut tracker = Tracker::new(BusOffRecovery::DEFAULT);
        let back = stop(&mut tracker, 100);
        // the recovery ended and the node went bus-off again between two looks
        assert_eq!(stop(&mut tracker, back + 3) - (back + 3), 20);
    }

    #[test]
    fn only_a_controller_that_stays_on_the_bus_is_settled() {
        let mut tracker = Tracker::new(BusOffRecovery::DEFAULT);
        assert!(tracker.is_settled(OnBus));
        assert!(!tracker.is_settled(Stopped));
        stop(&mut tracker, 100);
        // the tracker has to note the end of the recovery
        assert!(!tracker.is_settled(OnBus));
        assert_eq!(tracker.step(OnBus, at(200)), Step::Nothing);
        assert!(tracker.is_settled(OnBus));
    }

    #[test]
    fn an_interrupt_on_the_bus_wakes_nobody() {
        let mut watch = Watch::new();
        assert!(!watch.is_due(false));
        assert!(watch.is_due(true), "it left the bus");
        assert!(watch.is_due(true), "and maybe once more");
        assert!(watch.is_due(false), "it came back");
        assert!(!watch.is_due(false));
    }

    /// Every order of states that 8 interrupts find. The receive half looks only when it is woken.
    #[test]
    fn no_bus_off_stays_unseen() {
        for states in 0..1u32 << 8 {
            let mut watch = Watch::new();
            let mut tracker = Tracker::new(BusOffRecovery::DEFAULT);
            for n in 0..8 {
                let is_off = states >> n & 1 == 1;
                let seen = if is_off { Stopped } else { OnBus };
                let is_woken = watch.is_due(is_off);
                if is_woken {
                    let step = tracker.step(seen, at(u64::from(n)));
                    let has_timer = matches!(step, Step::WaitUntil(_));
                    assert_eq!(has_timer, is_off, "interrupt {n} of {states:#b}");
                }
                assert!(
                    is_woken || tracker.is_settled(seen),
                    "interrupt {n} of {states:#b}"
                );
            }
        }
    }

    #[test]
    fn a_fixed_wait() {
        let wait = Duration::from_millis(50);
        let mut tracker = Tracker::new(BusOffRecovery::new(wait, wait));
        let back = stop(&mut tracker, 100);
        assert_eq!(back, 150);
        assert_eq!(stop(&mut tracker, back + 3), back + 53);
    }
}
