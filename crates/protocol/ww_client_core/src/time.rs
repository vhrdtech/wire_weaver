//! The time a caller passes in.

use core::ops::{Div, Mul};
use core::time::Duration;
use ww_client_server::ww_si::{Micros, Millis};

/// Deadlines this close to now are due, so that a caller doesn't spin on tiny sleeps.
const TOLERANCE: Micros<u32> = Micros::new(10);

/// A length of time, as [Time] measures it.
pub trait Span:
    Copy + Ord + core::fmt::Debug + Mul<u32, Output = Self> + Div<u32, Output = Self>
{
    /// This many milliseconds.
    fn from_millis(time: Millis<u32>) -> Self;
    /// This many microseconds.
    fn from_micros(time: Micros<u32>) -> Self;
}

/// A point on the caller's monotonic clock.
///
/// A PC uses `std::time::Instant` (feature `std`), firmware a `u64` of microseconds since boot. Lengths of time are
/// a type of their own, so that firmware computes them in 32 bits.
pub trait Time: Copy + Ord + core::fmt::Debug {
    /// What lies between two points in time.
    type Span: Span;

    /// The point `span` later.
    #[must_use]
    fn after(self, span: Self::Span) -> Self;
    /// The point `span` earlier, or this one when the clock doesn't reach that far back.
    #[must_use]
    fn before(self, span: Self::Span) -> Self;
    /// The time since `earlier`, zero when that is later.
    fn since(self, earlier: Self) -> Self::Span;

    /// Whether this deadline has come at `now`.
    fn is_due(self, now: Self) -> bool {
        self <= now.latest_due()
    }
    /// The latest deadline that has come at this time.
    #[must_use]
    fn latest_due(self) -> Self {
        self.after(Self::Span::from_micros(TOLERANCE))
    }
}

/// The earlier of two points in time, `None` when there is neither: when to look at two things.
///
/// Firmware takes several timers together with it, where chained iterators take more flash.
#[inline]
pub fn earliest<T: Time>(a: Option<T>, b: Option<T>) -> Option<T> {
    match (a, b) {
        (Some(a), Some(b)) if b < a => Some(b),
        (None, b) => b,
        (a, _) => a,
    }
}

impl Span for Duration {
    fn from_millis(time: Millis<u32>) -> Self {
        Self::from_millis(time.get().into())
    }

    fn from_micros(time: Micros<u32>) -> Self {
        Self::from_micros(time.get().into())
    }
}

/// Microseconds, up to 71 minutes.
impl Span for u32 {
    fn from_millis(time: Millis<u32>) -> Self {
        time.get().saturating_mul(1000)
    }

    fn from_micros(time: Micros<u32>) -> Self {
        time.get()
    }
}

/// Microseconds since boot.
impl Time for u64 {
    type Span = u32;

    fn after(self, span: u32) -> Self {
        // the clock doesn't get to the end in half a million years, and saturating costs firmware 0.4 KB
        self.wrapping_add(span.into())
    }

    fn before(self, span: u32) -> Self {
        self.checked_sub(span.into()).unwrap_or(self)
    }

    fn since(self, earlier: Self) -> u32 {
        u32::try_from(self.saturating_sub(earlier)).unwrap_or(u32::MAX)
    }
}

#[cfg(feature = "std")]
impl Time for std::time::Instant {
    type Span = Duration;

    fn after(self, span: Duration) -> Self {
        self + span
    }

    fn before(self, span: Duration) -> Self {
        self.checked_sub(span).unwrap_or(self)
    }

    fn since(self, earlier: Self) -> Duration {
        self.saturating_duration_since(earlier)
    }
}

#[cfg(all(feature = "web", target_arch = "wasm32"))]
impl Time for web_time::Instant {
    type Span = Duration;

    fn after(self, span: Duration) -> Self {
        self + span
    }

    fn before(self, span: Duration) -> Self {
        self.checked_sub(span).unwrap_or(self)
    }

    fn since(self, earlier: Self) -> Duration {
        self.saturating_duration_since(earlier)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earliest_of_two_timers() {
        assert_eq!(earliest(Some(2_u64), Some(1)), Some(1));
        assert_eq!(earliest(Some(1_u64), Some(2)), Some(1));
        assert_eq!(earliest(None, Some(2_u64)), Some(2));
        assert_eq!(earliest(Some(1_u64), None), Some(1));
        assert_eq!(earliest::<u64>(None, None), None);
    }
}
