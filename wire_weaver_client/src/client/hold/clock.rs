//! The clock of the holds. The device's hold time goes on while this PC sleeps, the PC's own clock may not: a hold
//! that ended meanwhile would look open until the next sign of life is answered.

use crate::rt::StdInstant;

/// Now, with the time this PC slept. Compared only with other times of this clock, never given to a timer.
///
/// On macOS a sleep isn't counted: there the first answer after it tells of the loss.
pub fn now() -> StdInstant {
    let now = crate::rt::now();
    #[cfg(target_os = "linux")]
    let now = now + sleep::slept();
    now
}

#[cfg(target_os = "linux")]
mod sleep {
    use rustix::time::{ClockId, clock_gettime};
    use std::sync::OnceLock;
    use std::time::Duration;

    fn read(clock: ClockId) -> Duration {
        clock_gettime(clock).try_into().unwrap_or_default()
    }

    /// How long the PC slept since the first call.
    pub(super) fn slept() -> Duration {
        // spirit-level: allow(static-interior-mutability) written once: the sleep before the first hold of the process
        static BEFORE: OnceLock<Duration> = OnceLock::new();
        // the two clocks are read one after the other: never more than it slept, whatever comes between
        let before = *BEFORE.get_or_init(|| {
            let awake = read(ClockId::Monotonic);
            read(ClockId::Boottime).saturating_sub(awake)
        });
        let all = read(ClockId::Boottime);
        since(before, all, read(ClockId::Monotonic))
    }

    /// The sleep after `before`, on clocks that count `all` the time and the time `awake`.
    fn since(before: Duration, all: Duration, awake: Duration) -> Duration {
        all.saturating_sub(awake).saturating_sub(before)
    }

    #[test]
    fn only_a_sleep_counts() {
        let s = Duration::from_secs;
        assert_eq!(since(s(5), s(105), s(100)), s(0));
        assert_eq!(since(s(5), s(405), s(200)), s(200));
        assert_eq!(slept(), Duration::ZERO, "the PC runs this test");
    }
}
