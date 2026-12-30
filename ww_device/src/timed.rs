//! Requests that run at a shared time (API-66) on a [Server](crate::Server) or a
//! [blocking::Server](crate::blocking::Server): what the server asks its queue, and the queue itself with the
//! device's shared clock ([Timed], feature `timed`). A server without one ([NoTimed], the default) has no code for
//! it: its dispatcher refuses such a request.

use crate::time::Instant;
use wire_weaver::lifecycle::{Event, Levels};
#[cfg(feature = "safe-levels")]
use wire_weaver::lifecycle::{Gate, Place};
use wire_weaver::{ConnectionId, Priority};
#[cfg(feature = "safe-levels")]
use ww_client_server::terms::Millis;

/// What a server asks about requests that run later. Implemented by [NoTimed] and [Timed], sealed.
pub trait TimedRequests: sealed::Sealed {
    /// Whether requests can wait at all: without, a server leaves out the code that runs them.
    const QUEUES: bool;

    /// Looks at a request that arrived on `connection`. `None`: the dispatcher's, to serve now. Else it is taken care
    /// of, and this is its answer, empty when none is expected or [next](Self::next) hands it out right away.
    fn arrived<'s>(
        &mut self,
        request: &[u8],
        connection: ConnectionId,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]>;

    /// Whether [next](Self::next) has one: a request whose time came, or one to drop.
    fn due(&self) -> bool;

    /// The next one whose time came.
    fn next<'q, 's>(&'q mut self, scratch: &'s mut [u8]) -> Option<Next<'q, 's>>;

    /// Works out [wake](Self::wake) again, `now` being the server's own clock.
    fn rearm(&mut self, now: Instant);

    /// When to ask for the [next](Self::next) one, on the server's own clock.
    fn wake(&self) -> Option<Instant>;

    /// Forgets the ones that came on `connection`: its session is gone.
    fn forget(&mut self, connection: ConnectionId);

    /// Forgets every one that waits: the medium is gone, or its only session.
    fn clear(&mut self);

    /// Whether requests wait for their turn by priority (SRV-44, `waiting::Waiting`): without, each is served when it
    /// arrives, and the server leaves out the code below.
    const TURNS: bool = false;

    /// Keeps a request that came on `connection` until its [turn](Self::next_turn), false when it can't wait.
    fn keep(&mut self, _request: &[u8], _connection: ConnectionId) -> bool {
        false
    }

    /// Whether a request that waits has its turn before the received `message` of `kind` is looked at.
    fn turn_before(&mut self, _kind: u8, _message: &[u8]) -> bool {
        false
    }

    /// The request whose turn it is, and the connection it came on.
    fn next_turn(&mut self) -> Option<(ConnectionId, &[u8])> {
        None
    }

    /// Whether a request waits for its turn.
    fn waits(&self) -> bool {
        false
    }

    /// Whether levels can be held (SRV-118, `lifecycle::WithHolds`): without, the server leaves out the code for it.
    const HOLDS: bool = false;

    /// Takes out one request that `gone` names by its bytes, `None` once none is left.
    fn forget_if(&mut self, _gone: &dyn Fn(&[u8]) -> bool) -> Option<Unanswered> {
        None
    }

    /// Answers a request for a hold that came on `connection`, `None` for any other one. An answer is empty when none
    /// is expected.
    fn hold_arrived<'s>(
        &mut self,
        _request: &[u8],
        _connection: ConnectionId,
        _now: Instant,
        _levels: Option<&mut dyn Levels>,
        _scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        None
    }

    /// Ends the holds whose time is over. `received`: a message arrived, so a sign of life can still wait behind it.
    fn expire(&mut self, _now: Instant, _received: bool) {}

    /// Takes a sign of life, or the end of a hold, out of a `message` of `kind` that arrived on a link that is down
    /// since: a write was given up. The requests before it are not run, so every end counts as a loss.
    fn sign(
        &mut self,
        _kind: u8,
        _message: &[u8],
        _now: Instant,
        _levels: Option<&mut dyn Levels>,
        _scratch: &mut [u8],
    ) {
    }

    /// What [or_changed](Self::or_changed) compares with, read before [wake](Self::wake).
    #[inline(always)]
    fn changes(&self) -> u32 {
        0
    }

    /// Ends with `other`, or once a hold changed on another server since `seen` was read.
    #[inline(always)]
    fn or_changed(&self, _seen: u32, other: impl Future<Output = ()>) -> impl Future<Output = ()> {
        other
    }

    /// Takes out one request that waited for a level whose hold ended, with its answer, `None` once none is left.
    /// Asked before anything that waits runs or a new request is kept. `bus` takes one out of those of the bus, as
    /// [forget_if](Self::forget_if) does of its own.
    fn next_dropped<'s>(
        &mut self,
        _bus: &mut ForgetIf<'_>,
        _scratch: &'s mut [u8],
    ) -> Option<(Unanswered, &'s [u8])> {
        None
    }

    /// Starts the action of the whole device.
    fn begin(&mut self, _event: Event, _now: Instant, _levels: Option<&mut dyn Levels>) {}

    /// When the action of the whole device goes on, `None` once it is over.
    fn device_wake(&self) -> Option<Instant> {
        None
    }

    /// Goes on with the actions of levels until there is a value to write: its request is at the start of `scratch`.
    fn own_write(
        &mut self,
        _now: Instant,
        _levels: Option<&mut dyn Levels>,
        _scratch: &mut [u8],
    ) -> Option<OwnWrite> {
        None
    }

    /// `write` ran: its `request`, and the event that answers it.
    fn written(&mut self, _write: OwnWrite, _request: &[u8], _reply: &[u8]) {}

    /// What the generated server asks before a handler, open for the holds' own writes while they run.
    fn gate(&self) -> OwnGate {
        OwnGate::default()
    }

    /// Whether a program that is in charge of a level gave its last sign of life on `connection`.
    fn holds_on(&self, _connection: ConnectionId) -> bool {
        false
    }
}

/// Milliseconds from `at` to `now`.
#[cfg(feature = "safe-levels")]
pub(crate) fn ago(at: Instant, now: Instant) -> Millis<u32> {
    let ago = now.as_micros().saturating_sub(at.as_micros()) / 1000;
    Millis::new(u32::try_from(ago).unwrap_or(u32::MAX))
}

/// `time` after `at`.
#[cfg(feature = "safe-levels")]
#[inline(never)]
pub(crate) fn after(at: Instant, time: Millis<u32>) -> Instant {
    Instant::from_micros(at.as_micros() + u64::from(time.get()) * 1000)
}

/// Takes out one request that is named by its bytes, `None` once none is left.
pub type ForgetIf<'f> = dyn FnMut(&dyn Fn(&[u8]) -> bool) -> Option<Unanswered> + 'f;

/// A request that was dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unanswered {
    /// The connection it came on.
    pub connection: ConnectionId,
    /// Its seq, 0 when no answer is expected.
    pub seq: u32,
    /// Its priority, which the answer takes over.
    pub priority: Priority,
}

/// A write of the holds themselves, for the dispatcher.
#[cfg(feature = "safe-levels")]
#[derive(Clone, Copy, Debug)]
pub struct OwnWrite {
    /// The place whose value it is.
    pub(crate) place: Place,
    /// Which action of the place it belongs to.
    pub(crate) ends: u32,
    /// Length of the request.
    pub(crate) len: usize,
}

/// There is none without the feature `lifecycle` or `arming`: an `Option` of it takes no space in the future of a server.
#[cfg(not(feature = "safe-levels"))]
#[derive(Clone, Copy, Debug)]
pub enum OwnWrite {}

impl OwnWrite {
    /// Length of the request.
    pub(crate) fn request_len(self) -> usize {
        #[cfg(feature = "safe-levels")]
        return self.len;
        #[cfg(not(feature = "safe-levels"))]
        match self {}
    }
}

/// What the generated server asks before a handler, for the holds' own writes to open. Nothing without the feature
/// `lifecycle` or `arming`.
#[derive(Clone, Copy, Default)]
pub struct OwnGate(#[cfg(feature = "safe-levels")] pub(crate) Option<&'static Gate>);

impl OwnGate {
    /// Whether an own write runs from now on.
    #[inline(always)]
    pub(crate) fn set_own(self, _on: bool) {
        #[cfg(feature = "safe-levels")]
        if let Some(gate) = self.0 {
            gate.set_own(_on);
        }
    }
}

pub(crate) mod sealed {
    pub trait Sealed {}
    impl Sealed for super::NoTimed {}
    #[cfg(feature = "timed")]
    impl<F, const SLOTS: usize, const BYTES: usize> Sealed for super::Timed<'_, F, SLOTS, BYTES> {}
}

/// What [TimedRequests::next] hands out.
#[derive(Debug)]
pub enum Next<'q, 's> {
    /// A request for the dispatcher, which came on the connection named.
    Run(ConnectionId, &'q [u8]),
    /// An answer to send on the connection named: the request was dropped.
    Answer(ConnectionId, &'s [u8]),
}

/// No requests at a shared time: the server's default.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoTimed;

impl TimedRequests for NoTimed {
    const QUEUES: bool = false;

    #[inline(always)]
    fn arrived<'s>(
        &mut self,
        _request: &[u8],
        _connection: ConnectionId,
        _scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        None
    }

    #[inline(always)]
    fn due(&self) -> bool {
        false
    }

    #[inline(always)]
    fn next<'q, 's>(&'q mut self, _scratch: &'s mut [u8]) -> Option<Next<'q, 's>> {
        None
    }

    #[inline(always)]
    fn rearm(&mut self, _now: Instant) {}

    #[inline(always)]
    fn wake(&self) -> Option<Instant> {
        None
    }

    #[inline(always)]
    fn forget(&mut self, _connection: ConnectionId) {}

    #[inline(always)]
    fn clear(&mut self) {}
}

#[cfg(feature = "timed")]
pub use queue::Timed;

#[cfg(feature = "timed")]
mod queue {
    use super::{Next, TimedRequests, Unanswered};
    use crate::fmt::error;
    use crate::time::Instant;
    use core::time::Duration;
    use wire_weaver::{ConnectionId, shrink_wrap};
    use ww_client_server::timed::{
        AtQueue, BYTES_DEFAULT, Popped, Refusal, SLOTS_DEFAULT, SharedTime, Taken, ser_queued_event,
    };

    /// A link's queue and the clock its times are on, given with `with_timed`.
    pub struct Timed<'a, F, const SLOTS: usize = SLOTS_DEFAULT, const BYTES: usize = BYTES_DEFAULT> {
        queue: &'a mut AtQueue<SLOTS, BYTES>,
        shared: F,
        wake: Option<Instant>,
    }

    impl<'a, F: Fn() -> SharedTime, const SLOTS: usize, const BYTES: usize> Timed<'a, F, SLOTS, BYTES> {
        /// `queue`, a `static` of the firmware, with what waited in it forgotten.
        pub fn new(queue: &'a mut AtQueue<SLOTS, BYTES>, shared: F) -> Self {
            queue.clear();
            Timed {
                queue,
                shared,
                wake: None,
            }
        }
    }

    impl<F: Fn() -> SharedTime, const SLOTS: usize, const BYTES: usize> TimedRequests
        for Timed<'_, F, SLOTS, BYTES>
    {
        const QUEUES: bool = true;

        #[inline(never)]
        fn arrived<'s>(
            &mut self,
            request: &[u8],
            connection: ConnectionId,
            scratch: &'s mut [u8],
        ) -> Option<&'s [u8]> {
            match self.queue.take(request, connection, &self.shared) {
                Taken::Run => None,
                Taken::Due => Some(&[]),
                Taken::Queued(waiting, wait) => {
                    Some(answer(ser_queued_event(scratch, &waiting, wait)))
                }
                Taken::Refused(waiting, refusal) => {
                    Some(answer(refusal.ser_event(scratch, &waiting)))
                }
            }
        }

        fn due(&self) -> bool {
            !self.queue.is_empty()
                && self
                    .queue
                    .sleep((self.shared)())
                    .is_some_and(|left| left.get() == 0)
        }

        fn next<'q, 's>(&'q mut self, scratch: &'s mut [u8]) -> Option<Next<'q, 's>> {
            if self.queue.is_empty() {
                return None;
            }
            Some(match self.queue.pop((self.shared)())? {
                Popped::Run(connection, request) => Next::Run(connection, request),
                Popped::Dropped(connection, waiting) => Next::Answer(
                    connection,
                    answer(Refusal::ClockNotLocked.ser_event(scratch, &waiting)),
                ),
            })
        }

        fn rearm(&mut self, now: Instant) {
            self.wake = None;
            if !self.queue.is_empty() {
                let sleep = self.queue.sleep((self.shared)());
                self.wake = sleep.map(|sleep| now + Duration::from_micros(sleep.get()));
            }
        }

        fn wake(&self) -> Option<Instant> {
            self.wake
        }

        fn forget(&mut self, connection: ConnectionId) {
            self.queue.forget(connection);
        }

        fn clear(&mut self) {
            self.queue.clear();
            self.wake = None;
        }

        fn forget_if(&mut self, gone: &dyn Fn(&[u8]) -> bool) -> Option<Unanswered> {
            let (connection, waiting) = self.queue.forget_if(gone)?;
            Some(Unanswered {
                connection,
                seq: waiting.seq,
                priority: waiting.priority,
            })
        }
    }

    /// A few bytes always fit `scratch`; without them the host runs into its timeout.
    fn answer(event: Result<&[u8], shrink_wrap::Error>) -> &[u8] {
        event.unwrap_or_else(|e| {
            error!("no answer to a timed request: {:?}", e);
            &[]
        })
    }
}
