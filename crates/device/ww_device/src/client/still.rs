//! What drives routes by hand, for the unit tests and [check](super::check).

use core::pin::pin;
use core::task::{Context, Poll, Waker};

use super::Peer;
use crate::{Clock, Instant};

/// A clock that stands still.
pub(super) struct NoClock;

impl Clock for NoClock {
    fn now(&self) -> Instant {
        Instant::from_micros(0)
    }

    fn wait_until(&self, _at: Instant) -> impl Future<Output = ()> {
        core::future::pending()
    }
}

/// A board that nobody answers for.
pub(super) type Pool1 = Peer<1, 8, NoClock>;

/// What `future` gives without waiting.
pub(super) fn now<T>(future: impl Future<Output = T>) -> Option<T> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => Some(result),
        Poll::Pending => None,
    }
}
