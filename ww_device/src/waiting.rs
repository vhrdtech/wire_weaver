//! Requests that wait for their turn by priority (SRV-44) on a [Server](crate::Server) or a
//! [blocking::Server](crate::blocking::Server), feature `waiting`.
//!
//! A server without a [RequestQueue] serves requests in the order they arrive. With one it first takes in what
//! already arrived, then serves the request of the highest priority, the oldest first among equals.

use wire_weaver::{ConnectionId, Priority};
use ww_link::{Kind, Role};

use crate::time::Instant;
use crate::timed::{Next, TimedRequests, Unanswered, sealed};

/// How many requests in a row are served before an older one of a lower priority: then the oldest has its turn.
pub const OVERTAKES_MAX: u8 = 16;

/// A request that waits.
#[derive(Clone, Copy)]
struct Slot<const BYTES: usize> {
    /// Tells which of two came first, see [RequestQueue::age].
    order: u32,
    /// The connection it came on, whose session its reply goes to.
    connection: ConnectionId,
    priority: Priority,
    /// Length of the request in `bytes`, 0 for a free slot (no request is empty).
    len: usize,
    bytes: [u8; BYTES],
}

impl<const BYTES: usize> Slot<BYTES> {
    /// All zeros, so that a queue in a `static` is in `.bss` and takes no flash.
    const FREE: Self = Slot {
        order: 0,
        connection: ConnectionId::LOCAL,
        priority: Priority::LOWEST,
        len: 0,
        bytes: [0; BYTES],
    };
}

/// Up to `SLOTS` requests of up to `BYTES` that wait for their turn, a `static` of the firmware given to a server with
/// `with_waiting`. [new](Self::new) is `const`.
///
/// On a 32-bit device it takes `SLOTS * (BYTES + 16) + 8` bytes of RAM, `BYTES` rounded up to 4.
///
/// Requests of one priority are served in the order they arrived. One that arrived earlier is overtaken by those of
/// a higher priority, at most [OVERTAKES_MAX] times in a row.
pub struct RequestQueue<const SLOTS: usize, const BYTES: usize> {
    slots: [Slot<BYTES>; SLOTS],
    next_order: u32,
    /// Requests served in a row while an older one waited.
    overtakes: u8,
}

impl<const SLOTS: usize, const BYTES: usize> Default for RequestQueue<SLOTS, BYTES> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const SLOTS: usize, const BYTES: usize> RequestQueue<SLOTS, BYTES> {
    /// An empty queue.
    pub const fn new() -> Self {
        RequestQueue {
            slots: [Slot::FREE; SLOTS],
            next_order: 0,
            overtakes: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.slots.iter().all(|slot| slot.len == 0)
    }

    /// Whether a request of `len` bytes can wait.
    fn fits(&self, len: usize) -> bool {
        (1..=BYTES).contains(&len) && self.slots.iter().any(|slot| slot.len == 0)
    }

    /// Keeps a copy of `request`, false when it doesn't [fit](Self::fits).
    fn put(&mut self, request: &[u8], connection: ConnectionId, priority: Priority) -> bool {
        if !self.fits(request.len()) {
            return false;
        }
        let Some(slot) = self.slots.iter_mut().find(|slot| slot.len == 0) else {
            return false;
        };
        slot.bytes[..request.len()].copy_from_slice(request);
        slot.len = request.len();
        slot.connection = connection;
        slot.priority = priority;
        slot.order = self.next_order;
        self.next_order = self.next_order.wrapping_add(1);
        true
    }

    /// How many requests arrived since `slot`'s, also past the wrap of the order.
    fn age(&self, slot: &Slot<BYTES>) -> u32 {
        self.next_order.wrapping_sub(slot.order)
    }

    /// The slots that hold a request, with their indices.
    fn waiting(&self) -> impl Iterator<Item = (usize, &Slot<BYTES>)> {
        let slots = self.slots.iter().enumerate();
        slots.filter(|(_, slot)| slot.len != 0)
    }

    /// The oldest request.
    fn oldest(&self) -> Option<usize> {
        let oldest = self.waiting().max_by_key(|(_, slot)| self.age(slot));
        oldest.map(|(at, _)| at)
    }

    /// Whether a request that waits is served before one of `priority` that arrived last. When not, that one
    /// overtakes them.
    fn goes_before(&mut self, priority: Priority) -> bool {
        if self.is_empty() {
            return false;
        }
        if self.overtakes >= OVERTAKES_MAX
            || self.waiting().any(|(_, slot)| slot.priority >= priority)
        {
            return true;
        }
        self.overtakes += 1;
        false
    }

    /// The request whose turn it is. Its slot is free once the borrow ends.
    fn pop(&mut self) -> Option<(ConnectionId, &[u8])> {
        let oldest = self.oldest()?;
        let first = self
            .waiting()
            .max_by_key(|(_, slot)| (slot.priority, self.age(slot)));
        let first = first.map_or(oldest, |(at, _)| at);
        let turn = if first == oldest || self.overtakes >= OVERTAKES_MAX {
            self.overtakes = 0;
            oldest
        } else {
            self.overtakes += 1;
            first
        };
        let slot = self.slots.get_mut(turn)?;
        let len = core::mem::take(&mut slot.len);
        Some((slot.connection, slot.bytes.get(..len)?))
    }

    /// Forgets the requests that came on `connection`, with no answer.
    fn forget(&mut self, connection: ConnectionId) {
        for slot in &mut self.slots {
            if slot.connection == connection {
                slot.len = 0;
            }
        }
    }

    /// Takes out one request that `gone` names by its bytes, for the caller to answer.
    fn forget_if(&mut self, gone: &dyn Fn(&[u8]) -> bool) -> Option<Unanswered> {
        let mut slots = self.slots.iter_mut().filter(|slot| slot.len != 0);
        let slot = slots.find(|slot| gone(&slot.bytes[..slot.len]))?;
        let request = &slot.bytes[..core::mem::take(&mut slot.len)];
        Some(Unanswered {
            connection: slot.connection,
            // one that doesn't decode gets no answer
            seq: ww_client_server::Request::peek_seq(request).unwrap_or(0),
            priority: slot.priority,
        })
    }

    fn clear(&mut self) {
        for slot in &mut self.slots {
            slot.len = 0;
        }
        self.overtakes = 0;
    }
}

/// A [RequestQueue] in front of a server's timed requests `Q`, see `with_waiting`.
pub struct Waiting<'a, Q, const SLOTS: usize, const BYTES: usize> {
    queue: &'a mut RequestQueue<SLOTS, BYTES>,
    timed: Q,
}

impl<'a, Q: TimedRequests, const SLOTS: usize, const BYTES: usize> Waiting<'a, Q, SLOTS, BYTES> {
    /// `queue` with what waited in it forgotten, and the server's timed requests, [NoTimed](crate::timed::NoTimed)
    /// without any.
    pub fn new(queue: &'a mut RequestQueue<SLOTS, BYTES>, timed: Q) -> Self {
        const { assert!(SLOTS > 0 && BYTES > 0, "a queue that holds a request") };
        const { assert!(!Q::HOLDS, "with_lifecycle comes after with_waiting") };
        queue.clear();
        Waiting { queue, timed }
    }
}

impl<Q, const SLOTS: usize, const BYTES: usize> sealed::Sealed for Waiting<'_, Q, SLOTS, BYTES> {}

impl<Q: TimedRequests, const SLOTS: usize, const BYTES: usize> TimedRequests
    for Waiting<'_, Q, SLOTS, BYTES>
{
    const QUEUES: bool = true;
    const TURNS: bool = true;

    fn arrived<'s>(
        &mut self,
        request: &[u8],
        connection: ConnectionId,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        self.timed.arrived(request, connection, scratch)
    }

    fn due(&self) -> bool {
        self.timed.due()
    }

    fn next<'q, 's>(&'q mut self, scratch: &'s mut [u8]) -> Option<Next<'q, 's>> {
        self.timed.next(scratch)
    }

    fn rearm(&mut self, now: Instant) {
        self.timed.rearm(now);
    }

    fn wake(&self) -> Option<Instant> {
        self.timed.wake()
    }

    fn forget(&mut self, connection: ConnectionId) {
        self.queue.forget(connection);
        self.timed.forget(connection);
    }

    fn clear(&mut self) {
        self.queue.clear();
        self.timed.clear();
    }

    fn forget_if(&mut self, gone: &dyn Fn(&[u8]) -> bool) -> Option<Unanswered> {
        let waiting = self.queue.forget_if(gone);
        waiting.or_else(|| self.timed.forget_if(gone))
    }

    fn keep(&mut self, request: &[u8], connection: ConnectionId) -> bool {
        let priority = crate::request_priority(request);
        self.queue.put(request, connection, priority)
    }

    fn turn_before(&mut self, kind: u8, message: &[u8]) -> bool {
        if kind == Kind::Data0 as u8 {
            !self.queue.fits(message.len())
                && self.queue.goes_before(crate::request_priority(message))
        } else {
            // what starts or ends a session comes after the requests sent before it; the others need no order
            let session = [Kind::Hello, Kind::LinkSetup, Kind::Disconnect];
            session.iter().any(|&of| of as u8 == kind)
                && ww_link::sender_of(kind, message) != Some(Role::Device)
                && self.waits()
        }
    }

    fn next_turn(&mut self) -> Option<(ConnectionId, &[u8])> {
        self.queue.pop()
    }

    fn waits(&self) -> bool {
        !self.queue.is_empty()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec;

    use super::*;

    const A: ConnectionId = ConnectionId(1);
    const B: ConnectionId = ConnectionId(2);

    fn put<const SLOTS: usize>(queue: &mut RequestQueue<SLOTS, 4>, priority: Priority, id: u8) {
        assert!(queue.put(&[id], A, priority), "{id} fits");
    }

    /// The ids of all that wait, in the order of their turns.
    fn turns<const SLOTS: usize>(queue: &mut RequestQueue<SLOTS, 4>) -> Vec<u8> {
        let mut ids = Vec::new();
        while let Some((_, request)) = queue.pop() {
            ids.push(request[0]);
        }
        ids
    }

    #[test]
    fn the_highest_priority_first_the_oldest_among_equals() {
        let mut queue = RequestQueue::<6, 4>::new();
        // past the wrap of the order too
        queue.next_order = u32::MAX - 1;
        for (priority, id) in [
            (Priority::NORMAL, 1),
            (Priority::LOWEST, 2),
            (Priority::URGENT, 3),
            (Priority::NORMAL, 4),
            (Priority::URGENT, 5),
        ] {
            put(&mut queue, priority, id);
        }
        assert_eq!(turns(&mut queue), [3, 5, 1, 4, 2]);
    }

    #[test]
    fn the_oldest_has_its_turn_after_the_most_overtakes() {
        let mut queue = RequestQueue::<2, 4>::new();
        put(&mut queue, Priority::LOWEST, 0xFF);
        for id in 0..OVERTAKES_MAX {
            put(&mut queue, Priority::URGENT, id);
            assert_eq!(queue.pop(), Some((A, &[id][..])));
        }
        put(&mut queue, Priority::URGENT, 0xFE);
        assert_eq!(turns(&mut queue), [0xFF, 0xFE]);
    }

    #[test]
    fn a_request_that_does_not_fit_overtakes_lower_ones_only() {
        let mut queue = RequestQueue::<1, 4>::new();
        assert!(!queue.goes_before(Priority::LOWEST), "nothing waits");
        assert!(!queue.fits(5) && !queue.fits(0) && queue.fits(4));
        put(&mut queue, Priority::NORMAL, 1);
        assert!(!queue.fits(1), "full");
        assert!(queue.goes_before(Priority::NORMAL));
        for _ in 0..OVERTAKES_MAX {
            assert!(!queue.goes_before(Priority::URGENT));
        }
        assert!(queue.goes_before(Priority::URGENT), "overtaken enough");
        assert_eq!(turns(&mut queue), [1]);
    }

    #[test]
    fn requests_of_a_session_that_ended_are_forgotten() {
        let mut queue = RequestQueue::<2, 4>::new();
        put(&mut queue, Priority::NORMAL, 1);
        assert!(queue.put(&[2], B, Priority::NORMAL));
        queue.forget(A);
        assert_eq!(queue.pop(), Some((B, &[2][..])));
        assert!(queue.is_empty());
    }

    #[test]
    fn a_request_is_taken_out_by_its_bytes() {
        let mut queue = RequestQueue::<3, 4>::new();
        put(&mut queue, Priority::NORMAL, 1);
        put(&mut queue, Priority::URGENT, 2);
        let two = |request: &[u8]| request == [2];
        let dropped = queue.forget_if(&two).expect("it waits");
        assert_eq!(
            (dropped.connection, dropped.priority),
            (A, Priority::URGENT)
        );
        assert_eq!(queue.forget_if(&two), None);
        assert_eq!(turns(&mut queue), [1]);
    }
}
