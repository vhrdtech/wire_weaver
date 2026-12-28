//! How long a published value may wait to be sent (TR-54): [MaxAge], a part of a [Hold](super::hold::Hold).
//!
//! A controller repeats a frame until it gets through, also after minutes without a node that acknowledges, and after a
//! bus-off. Requests, answers and split messages need that. A value doesn't: a newer one follows, and a receiver takes
//! an old one for new. A [Hold](super::hold::Hold) with a [MaxAge] cancels a value in the controller once it is too old,
//! and drops one that it keeps itself.
//!
//! - **What counts as a value:** a publication of the bus API that fits one frame. A [CanSink](super::CanSink) tells the
//!   driver ([CanTx::send_frame](super::CanTx::send_frame)). Requests, answers, urgent events, split messages, slots, the
//!   sync and a stop have no limit.
//! - **From when:** the age starts when the sink gives the value to the driver, so waiting for room counts. A server that
//!   knows how old the value is by then says so before ([CanTx::set_age](super::CanTx::set_age)). The time between a hold
//!   and its release doesn't count.
//! - **On the wire:** a frame that is being sent ends its attempt. Until its outcome is known it isn't counted as dropped,
//!   and when it was sent it never is.

use core::fmt::Debug;
use core::time::Duration;

use ww_client_server::ww_si::{Count, units};

use super::hold::add_one;
use crate::Clock;
use crate::time::Instant;

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::NoAge {}
    impl<C> Sealed for super::MaxAge<C> {}
}

/// The limit of a [Hold](super::hold::Hold) on the age of a value: [NoAge] or [MaxAge]. Sealed.
///
/// Its times are on a clock of its own that stands still during a hold.
pub trait Age: sealed::Sealed {
    /// When a value is too old. A type without values for [NoAge], so nothing of it is left in a firmware.
    type Due: Copy + Debug + PartialEq + Eq;
    /// Whether there is a limit at all.
    const USED: bool;

    /// The clock that stands still during a hold.
    fn now(&self) -> Instant;
    /// How old the next value is already when the driver gets it.
    fn set_age(&mut self, age: Duration);
    /// The due time of a value given to the driver now. It uses up the [age](Self::set_age) set before.
    fn due(&mut self) -> Option<Self::Due>;
    fn is_old(due: &Self::Due, now: Instant) -> bool;
    /// When a value is too old on the firmware's clock, if no hold comes in between.
    fn old_at(&self, due: &Self::Due) -> Instant;
    fn pause(&mut self);
    fn resume(&mut self);
    /// A value was dropped that was never queued. It is missing as the queued ones are.
    fn dropped_before(&mut self);
    /// So many queued values were dropped, and whether other frames still wait.
    fn dropped(&mut self, count: usize, others_wait: bool);
    /// A frame went to the controller.
    fn queued(&mut self);
    /// Dropped values that still count as waiting while `waiting` frames do, see [Hold::waiting](super::hold::Hold::waiting).
    fn missing(&mut self, waiting: usize) -> usize;
    /// None counts as waiting any more: all frames were cancelled.
    fn forget_missing(&mut self);
}

/// A value waits as long as every other frame does.
#[derive(Copy, Clone, Debug, Default)]
pub struct NoAge;

impl Age for NoAge {
    type Due = core::convert::Infallible;
    const USED: bool = false;

    #[inline(always)]
    fn now(&self) -> Instant {
        Instant::from_micros(0)
    }

    #[inline(always)]
    fn set_age(&mut self, _age: Duration) {}

    #[inline(always)]
    fn due(&mut self) -> Option<Self::Due> {
        None
    }

    #[inline(always)]
    fn is_old(due: &Self::Due, _now: Instant) -> bool {
        match *due {}
    }

    #[inline(always)]
    fn old_at(&self, due: &Self::Due) -> Instant {
        match *due {}
    }

    #[inline(always)]
    fn pause(&mut self) {}

    #[inline(always)]
    fn resume(&mut self) {}

    #[inline(always)]
    fn dropped_before(&mut self) {}

    #[inline(always)]
    fn dropped(&mut self, _count: usize, _others_wait: bool) {}

    #[inline(always)]
    fn queued(&mut self) {}

    #[inline(always)]
    fn missing(&mut self, _waiting: usize) -> usize {
        0
    }

    #[inline(always)]
    fn forget_missing(&mut self) {}
}

/// The time after which a value is dropped: one publish period by default. See the [module docs](self).
#[derive(Clone, Debug)]
pub struct MaxAge<C> {
    clock: C,
    limit: Duration,
    /// How old the next value is already
    age: Duration,
    /// Since when a hold lasts
    held_since: Option<Instant>,
    /// How long all holds before took together
    held: Duration,
    /// Values dropped
    dropped: Count<units::Frame, u32>,
    /// Values dropped since a frame was last seen to go out, from the queue or before it
    missing: usize,
    /// Another frame waits, or was queued, since the last value was dropped
    has_others: bool,
}

impl<C> MaxAge<C> {
    /// Drops a value that waited for one `publish_period`: the next one is there by then. For values with different periods
    /// take the shortest one, or set a limit [of your own](Self::with_limit).
    pub const fn new(clock: C, publish_period: Duration) -> Self {
        MaxAge {
            clock,
            limit: publish_period,
            age: Duration::ZERO,
            held_since: None,
            held: Duration::ZERO,
            dropped: Count::new(0),
            missing: 0,
            has_others: false,
        }
    }

    /// Another limit than the publish period.
    #[must_use]
    pub const fn with_limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }

    /// Values dropped so far because they were too old, wrapping.
    pub const fn values_dropped(&self) -> Count<units::Frame, u32> {
        self.dropped
    }
}

impl<C: Clock> Age for MaxAge<C> {
    type Due = Instant;
    const USED: bool = true;

    fn now(&self) -> Instant {
        let now = self.held_since.unwrap_or_else(|| self.clock.now());
        Instant::from_micros(now.as_micros().saturating_sub(micros(self.held)))
    }

    fn set_age(&mut self, age: Duration) {
        self.age = age;
    }

    fn due(&mut self) -> Option<Instant> {
        let age = core::mem::take(&mut self.age);
        Some(self.now() + self.limit.saturating_sub(age))
    }

    fn is_old(due: &Instant, now: Instant) -> bool {
        now >= *due
    }

    fn old_at(&self, due: &Instant) -> Instant {
        *due + self.held
    }

    fn pause(&mut self) {
        if self.held_since.is_none() {
            self.held_since = Some(self.clock.now());
        }
    }

    fn resume(&mut self) {
        if let Some(since) = self.held_since.take() {
            let passed = self
                .clock
                .now()
                .as_micros()
                .saturating_sub(since.as_micros());
            self.held += Duration::from_micros(passed);
        }
    }

    fn dropped_before(&mut self) {
        add_one(&mut self.dropped);
        self.missing += 1;
    }

    fn dropped(&mut self, count: usize, others_wait: bool) {
        for _ in 0..count {
            add_one(&mut self.dropped);
        }
        self.missing += count;
        self.has_others = others_wait;
    }

    fn queued(&mut self) {
        self.has_others = true;
    }

    fn missing(&mut self, waiting: usize) -> usize {
        // the others went out, so the bus works
        if waiting == 0 && self.has_others {
            self.missing = 0;
        }
        self.missing
    }

    fn forget_missing(&mut self) {
        self.missing = 0;
    }
}

fn micros(time: Duration) -> u64 {
    // more than 500 000 years otherwise
    time.as_micros() as u64
}
