//! Messages that wait for a shared time: the store under the timed requests of a link
//! ([timed::AtQueue](crate::timed::AtQueue), feature `timed`) and those of a bus (`ww_chorus::Node`).
//!
//! It does no IO, knows no clock and never looks into a message: the caller says what the shared time is.

use wire_weaver::{ConnectionId, Priority};
use ww_si::{Micros, origins::UnixMicros};

/// The shared time (UTC, µs since the Unix epoch) a device's timebase has now, and how far it can be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedTime {
    /// Following a source within tolerance (`ww_timebase::SyncState::Locked`): timed requests are taken.
    Locked(UnixMicros<u64>),
    /// Was locked and still keeps time (`Holdover`, or `Acquiring` after a lock): requests that wait run, new ones are
    /// refused with [ErrorKind::ClockNotLocked](crate::ErrorKind::ClockNotLocked).
    Holdover(UnixMicros<u64>),
    /// No shared time (`Free`, `Conflict`): new requests are refused, the ones that wait are dropped, each answered
    /// with [ErrorKind::ClockNotLocked](crate::ErrorKind::ClockNotLocked).
    Free,
}

impl SharedTime {
    /// The time, `None` when there is none.
    pub fn now(&self) -> Option<UnixMicros<u64>> {
        match self {
            SharedTime::Locked(now) | SharedTime::Holdover(now) => Some(*now),
            SharedTime::Free => None,
        }
    }
}

/// Who waits for the answer of a timed request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// The request's seq, 0 when no answer is expected.
    pub seq: u32,
    /// The request's priority, which its answer takes over.
    pub priority: Priority,
}

/// Why [Held::put] kept nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PutError {
    /// No slot is free.
    Full,
    /// Longer than a slot.
    TooLong,
}

/// What [Held::pop] hands out.
#[derive(Debug, PartialEq, Eq)]
pub struct Released<'q> {
    /// The connection it came on.
    pub connection: ConnectionId,
    /// Who waits for its answer.
    pub waiting: Waiting,
    /// The message, `None` when it is dropped, for the shared time is gone.
    pub message: Option<&'q mut [u8]>,
}

/// One message that waits.
#[derive(Clone, Copy)]
struct Slot<const BYTES: usize> {
    /// Shared time it is due at, µs since the Unix epoch.
    t: u64,
    /// Which of two with the same time came first, see [Held::pop].
    order: u32,
    /// The connection it came on, whose session its answer goes to.
    connection: ConnectionId,
    waiting: Waiting,
    /// Length of the message in `bytes`, 0 for a free slot (no message is empty).
    len: usize,
    bytes: [u8; BYTES],
}

impl<const BYTES: usize> Slot<BYTES> {
    /// All zeros, so that a store in a `static` is in `.bss` and takes no flash.
    const FREE: Self = Slot {
        t: 0,
        order: 0,
        connection: ConnectionId::LOCAL,
        waiting: Waiting {
            seq: 0,
            priority: Priority::LOWEST,
        },
        len: 0,
        bytes: [0; BYTES],
    };
}

/// Up to `SLOTS` messages that wait for their time, each up to `BYTES` long. [new](Self::new) is `const`, so it is set
/// up in place in a `static`.
///
/// They come out in the order of their times, two with the same time in the order they came.
pub struct Held<const SLOTS: usize, const BYTES: usize> {
    slots: [Slot<BYTES>; SLOTS],
    next_order: u32,
}

impl<const SLOTS: usize, const BYTES: usize> Default for Held<SLOTS, BYTES> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const SLOTS: usize, const BYTES: usize> Held<SLOTS, BYTES> {
    /// An empty store.
    pub const fn new() -> Self {
        Held {
            slots: [Slot::FREE; SLOTS],
            next_order: 0,
        }
    }

    /// Keep `message`, which came on `connection`, until `t`, and return the copy that is kept.
    ///
    /// # Errors
    ///
    /// See [PutError]; nothing is kept.
    pub fn put(
        &mut self,
        message: &[u8],
        t: UnixMicros<u64>,
        connection: ConnectionId,
        waiting: Waiting,
    ) -> Result<&mut [u8], PutError> {
        if message.len() > BYTES {
            return Err(PutError::TooLong);
        }
        if self.is_empty() {
            self.next_order = 0;
        }
        let order = self.next_order;
        let slot = self.slots.iter_mut().find(|slot| slot.len == 0);
        let slot = slot.ok_or(PutError::Full)?;
        let kept = &mut slot.bytes[..message.len()];
        kept.copy_from_slice(message);
        slot.t = t.raw();
        slot.order = order;
        slot.connection = connection;
        slot.waiting = waiting;
        slot.len = message.len();
        self.next_order = order.wrapping_add(1);
        Ok(kept)
    }

    /// The next message that is due, or to drop, at the shared time `shared`, `None` when there is none yet. Its slot
    /// is free once the borrow ends.
    pub fn pop(&mut self, shared: SharedTime) -> Option<Released<'_>> {
        let slot = self.slots.iter_mut().filter(|slot| slot.len != 0);
        let slot = slot.min_by_key(|slot| (slot.t, slot.order))?;
        let now = shared.now();
        if now.is_some_and(|now| slot.t > now.raw()) {
            return None;
        }
        let len = core::mem::take(&mut slot.len);
        Some(Released {
            connection: slot.connection,
            waiting: slot.waiting,
            message: now.is_some().then_some(&mut slot.bytes[..len]),
        })
    }

    /// How long the owner may sleep before it calls [pop](Self::pop) again: `None` while nothing waits, zero when
    /// something is due or the shared time is gone.
    ///
    /// A little less than the time left when that is long, for the sleep is measured on the device's own clock and
    /// the two may run apart by up to 1/512 (2000 ppm): the owner wakes early and asks again.
    pub fn sleep(&self, shared: SharedTime) -> Option<Micros<u64>> {
        let waiting = self.slots.iter().filter(|slot| slot.len != 0);
        let t = waiting.map(|slot| slot.t).min()?;
        let left = shared.now().map_or(0, |now| t.saturating_sub(now.raw()));
        Some(Micros::new(left - left / 512))
    }

    /// No message waits.
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(|slot| slot.len == 0)
    }

    /// Forget every message that waits, with no answer: the link they came from is gone.
    pub fn clear(&mut self) {
        for slot in &mut self.slots {
            slot.len = 0;
        }
    }

    /// Forget the messages that came on `connection`, with no answer: its session is gone.
    pub fn forget(&mut self, connection: ConnectionId) {
        self.forget_if(|on| on == connection);
    }

    /// Forget the messages that came on a connection `gone` names, with no answer.
    pub fn forget_if(&mut self, gone: impl Fn(ConnectionId) -> bool) {
        let slots = self.slots.iter_mut();
        for slot in slots.filter(|slot| gone(slot.connection)) {
            slot.len = 0;
        }
    }

    /// Take out one message that `gone` names by its bytes, and say who waits for its answer: the caller gives it.
    /// `None` once none is left.
    pub fn forget_where(
        &mut self,
        gone: impl Fn(&[u8]) -> bool,
    ) -> Option<(ConnectionId, Waiting)> {
        let mut slots = self.slots.iter_mut().filter(|slot| slot.len != 0);
        let slot = slots.find(|slot| gone(&slot.bytes[..slot.len]))?;
        slot.len = 0;
        Some((slot.connection, slot.waiting))
    }
}
