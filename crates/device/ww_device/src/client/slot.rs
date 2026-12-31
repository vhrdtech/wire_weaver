//! The memory of one call of the async client: its request, then its answer, in the same bytes.
//!
//! The only `unsafe` of the client is here. The bytes have one owner at a time, which the state names; it changes
//! inside a critical section, and only the owner touches the bytes, outside of one:
//!
//! | State | Who owns the bytes |
//! |---|---|
//! | `Free` | nobody |
//! | `Caller` | a [Claimed]: the call writes its request or reads its answer |
//! | `Ready` | nobody: the request waits for the loop |
//! | `Loop` | a [Loaned]: the loop sends the request or writes the answer |
//! | `Waiting` | nobody: the request is sent |
//! | `Done` | nobody: the call has an answer or failed, and wasn't told yet |
//!
//! A future that is dropped or leaked holds no bytes the loop uses, for the caller's own buffer is never lent. Each
//! claim has a turn of its own: whoever comes back to a slot that was given to another call finds another turn and
//! touches nothing.

use core::cell::{Cell, UnsafeCell};
use core::ops::Range;
use core::task::{Context, Poll, Waker};

use critical_section::Mutex;

use super::DisconnectCause;
use super::error::Failure;
use crate::wakers::is_same_task;

/// Tasks that can wait for a free slot, or for the link, without looking again by themselves.
const PARKED_MAX: usize = 4;

/// A place for the task to wake.
pub(crate) struct WakerCell(Mutex<Cell<Option<Waker>>>);

impl WakerCell {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(Cell::new(None)))
    }

    /// Keeps the waker of `cx` in place of the one before.
    pub(crate) fn set(&self, cx: &Context<'_>) {
        let old = critical_section::with(|cs| replace_waker(self.0.borrow(cs), cx.waker()));
        // dropped out here: that can run a destructor
        drop(old);
    }

    /// Keeps the waker of `cx` if the place is empty or has the same task; says whether it did.
    fn set_if_empty(&self, cx: &Context<'_>) -> bool {
        critical_section::with(|cs| {
            let cell = self.0.borrow(cs);
            let old = cell.take();
            let is_ours = old.as_ref().is_none_or(|old| is_same_task(old, cx.waker()));
            cell.set(old.or_else(|| Some(cx.waker().clone())));
            is_ours
        })
    }

    /// Says whether there was a task.
    pub(crate) fn wake(&self) -> bool {
        let waker = critical_section::with(|cs| self.0.borrow(cs).take());
        let is_task = waker.is_some();
        if let Some(waker) = waker {
            waker.wake();
        }
        is_task
    }
}

/// Puts `new` into the cell unless it wakes the same task; the one it replaces is given back.
fn replace_waker(cell: &Cell<Option<Waker>>, new: &Waker) -> Option<Waker> {
    match cell.take() {
        Some(old) if old.will_wake(new) => {
            cell.set(Some(old));
            None
        }
        old => {
            cell.set(Some(new.clone()));
            old
        }
    }
}

/// Who waits for something of a whole pool: its loop, and tasks without a slot.
pub(crate) struct Wakers {
    /// The loop: a request is ready, or a call was given up.
    pub(crate) driver: WakerCell,
    /// Tasks that wait for a free slot or for the link.
    parked: [WakerCell; PARKED_MAX],
    /// One of them was woken for a slot, and no other task made way for it yet.
    has_woken: Mutex<Cell<bool>>,
}

impl Wakers {
    pub(crate) const fn new() -> Self {
        Self {
            driver: WakerCell::new(),
            parked: [const { WakerCell::new() }; PARKED_MAX],
            has_woken: Mutex::new(Cell::new(false)),
        }
    }

    /// Wakes the task of `cx` when a slot gets free or the link changes. `false`: there is no room to remember it.
    pub(crate) fn park(&self, cx: &Context<'_>) -> bool {
        self.parked.iter().any(|cell| cell.set_if_empty(cx))
    }

    /// Wakes the tasks that wait; says whether there were any.
    pub(crate) fn wake_parked(&self) -> bool {
        self.parked
            .iter()
            .fold(false, |any, cell| cell.wake() | any)
    }

    /// A slot is free: the tasks that wait for one go before the one that freed it.
    fn slot_freed(&self) {
        if self.wake_parked() {
            critical_section::with(|cs| self.has_woken.borrow(cs).set(true));
        }
    }

    /// Whether a task that comes now should let one that was woken run first, once for each time some were.
    pub(super) fn has_woken(&self) -> bool {
        critical_section::with(|cs| self.has_woken.borrow(cs).replace(false))
    }
}

/// What became of a call.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Ended {
    /// The slot has the answer as it came.
    Answered,
    /// The slot has a common error alone, its text left out: the answer was longer than the slot.
    Cut,
    /// The link ended.
    Disconnected(DisconnectCause),
    /// No answer in time.
    Timeout,
    /// No request number was free that fits the device's longest message.
    NoNumber,
    /// The answer is longer than the slot, which holds any of this API unless its author gave a shorter `slot_len`.
    TooLong,
}

impl Ended {
    /// Why the call failed, `None` when it has an answer.
    pub(super) const fn failure(self) -> Option<Failure> {
        Some(match self {
            Self::Answered | Self::Cut => return None,
            Self::Disconnected(cause) => Failure::Disconnected(cause),
            Self::Timeout => Failure::Timeout,
            Self::NoNumber => Failure::NoFreeSlot,
            Self::TooLong => Failure::AnswerTooLong,
        })
    }
}

/// A new slot is all zero, so that a `static` of them is in `.bss` and its bytes aren't in flash: hence the
/// representation, with [State::Free] first.
#[derive(Copy, Clone, Debug)]
#[repr(u8)]
enum State {
    Free,
    Caller,
    Ready,
    Loop {
        /// The call was given up meanwhile: the slot gets free once the loop is done with the bytes.
        is_abandoned: bool,
    },
    Waiting,
    Done(Ended),
}

/// Everything of a slot but its bytes.
struct Meta {
    state: Cell<State>,
    /// Whose claim this is: no two calls of a pool have the same one, and a later one is larger.
    turn: Cell<u32>,
    /// Where the request or the answer is in the bytes.
    start: Cell<u16>,
    end: Cell<u16>,
    /// When the call is over, in microseconds; of a call that is done, when nobody is expected to ask anymore.
    deadline: Cell<u64>,
    /// The task that waits for the answer.
    waker: Cell<Option<Waker>>,
    /// A request of an arming: it doesn't wait for calls that wait for their answers.
    #[cfg(feature = "arming")]
    jumps_queue: Cell<bool>,
}

/// One slot; `B` is an array of bytes, `[u8]` where its length doesn't matter.
pub(super) struct Slot<B: ?Sized = [u8]> {
    meta: Mutex<Meta>,
    bytes: UnsafeCell<B>,
}

// SAFETY: `meta` is behind a critical section. `bytes` is reached only through a `Claimed` or a `Loaned`; `meta` lets
// at most one of them exist at a time (`State::Caller`, `State::Loop`), and hands the bytes from one owner to the next
// inside a critical section, which orders their accesses.
unsafe impl<B: ?Sized + Send> Sync for Slot<B> {}

impl<const N: usize> Slot<[u8; N]> {
    pub(super) const fn new() -> Self {
        const { assert!(N <= u16::MAX as usize, "a slot is shorter than 64 KB") };
        Self {
            meta: Mutex::new(Meta {
                state: Cell::new(State::Free),
                turn: Cell::new(0),
                start: Cell::new(0),
                end: Cell::new(0),
                deadline: Cell::new(0),
                waker: Cell::new(None),
                #[cfg(feature = "arming")]
                jumps_queue: Cell::new(false),
            }),
            bytes: UnsafeCell::new([0; N]),
        }
    }
}

/// A slot at one of its turns, with the tasks to wake when it gets free.
#[derive(Copy, Clone)]
struct Place<'p> {
    slot: &'p Slot,
    wakers: &'p Wakers,
    turn: u32,
}

/// What a state change leaves to do outside the critical section.
#[derive(Default)]
struct After {
    /// The task that waited for the answer.
    wake: Option<Waker>,
    is_freed: bool,
}

impl After {
    fn run(self, wakers: &Wakers) {
        if let Some(waker) = self.wake {
            waker.wake();
        }
        if self.is_freed {
            wakers.slot_freed();
        }
    }
}

impl Meta {
    fn is_free(&self) -> bool {
        matches!(self.state.get(), State::Free)
    }

    /// What the loop sees of the slot.
    fn seen(&self) -> Seen {
        match self.state.get() {
            State::Ready => Seen::Ready(self.turn.get()),
            State::Waiting => Seen::Waiting(self.turn.get()),
            _ => Seen::Nothing,
        }
    }

    /// Frees the slot.
    fn free(&self) -> After {
        self.state.set(State::Free);
        After {
            wake: self.waker.take(),
            is_freed: true,
        }
    }

    /// The call is over; its task has until `keep_until` to ask.
    fn done(&self, ended: Ended, keep_until: u64) -> After {
        self.state.set(State::Done(ended));
        self.deadline.set(keep_until);
        After {
            wake: self.waker.take(),
            is_freed: false,
        }
    }

    fn range(&self) -> Range<usize> {
        self.start.get().into()..self.end.get().into()
    }

    fn set_range(&self, range: &Range<usize>) {
        // a slot is shorter than 64 KB: [Slot::new]
        self.start
            .set(u16::try_from(range.start).unwrap_or(u16::MAX));
        self.end.set(u16::try_from(range.end).unwrap_or(u16::MAX));
    }
}

/// What the loop sees of a slot, see [Slot::look].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Seen {
    /// Nothing for the loop.
    Nothing,
    /// A request to send, claimed at this turn.
    Ready(u32),
    /// A sent request.
    Waiting(u32),
}

impl Slot {
    fn with<R>(&self, f: impl FnOnce(&Meta) -> R) -> R {
        critical_section::with(|cs| f(self.meta.borrow(cs)))
    }

    /// Takes the slot for a call at its `turn`, `None` when it is in use.
    pub(super) fn claim<'p>(&'p self, wakers: &'p Wakers, turn: u32) -> Option<Claimed<'p>> {
        let is_claimed = self.with(|meta| {
            let is_free = meta.is_free();
            if is_free {
                meta.state.set(State::Caller);
                meta.turn.set(turn);
                #[cfg(feature = "arming")]
                meta.jumps_queue.set(false);
            }
            is_free
        });
        // not `then_some`: a guard built for nothing frees the slot of another call when it is dropped
        is_claimed.then(|| Claimed {
            place: Place {
                slot: self,
                wakers,
                turn,
            },
        })
    }

    /// What the slot has for the loop.
    pub(super) fn look(&self) -> Seen {
        self.with(Meta::seen)
    }

    /// Whether its request goes out also when no other may wait for an answer.
    #[cfg(feature = "arming")]
    pub(super) fn jumps_queue(&self) -> bool {
        self.with(|meta| meta.jumps_queue.get())
    }

    /// When the loop has to look at the slot at the latest: a request not sent by then is over, and a call nobody
    /// asked about anymore is forgotten.
    pub(super) fn poll_timeout(&self) -> Option<u64> {
        self.with(|meta| match meta.state.get() {
            State::Ready | State::Done(_) => Some(meta.deadline.get()),
            _ => None,
        })
    }

    /// Frees the slot of a request that wasn't sent, or an answer that wasn't taken, by its deadline.
    pub(super) fn expire(&self, wakers: &Wakers, now: u64) {
        let after = self.with(|meta| match meta.state.get() {
            State::Ready | State::Done(_) if meta.deadline.get() <= now => meta.free(),
            _ => After::default(),
        });
        after.run(wakers);
    }

    /// Lends the bytes of the request that is ready at `turn` to the loop, which sends them.
    pub(super) fn lend<'p>(&'p self, wakers: &'p Wakers, turn: u32) -> Option<Loaned<'p>> {
        self.loan(wakers, turn, Seen::Ready(turn))
    }

    /// Lends the bytes for the answer to the request sent at `turn`.
    pub(super) fn lend_for_answer<'p>(
        &'p self,
        wakers: &'p Wakers,
        turn: u32,
    ) -> Option<Loaned<'p>> {
        self.loan(wakers, turn, Seen::Waiting(turn))
    }

    fn loan<'p>(&'p self, wakers: &'p Wakers, turn: u32, from: Seen) -> Option<Loaned<'p>> {
        let lent = self.with(|meta| {
            let is_lent = meta.seen() == from;
            if is_lent {
                meta.state.set(State::Loop {
                    is_abandoned: false,
                });
            }
            is_lent.then(|| (meta.range(), meta.deadline.get()))
        });
        let (range, deadline) = lent?;
        Some(Loaned {
            place: Place {
                slot: self,
                wakers,
                turn,
            },
            range,
            deadline,
        })
    }

    /// The device runs the request later: the call waits until `deadline`.
    pub(super) fn extend(&self, turn: u32, deadline: u64) {
        self.with(|meta| {
            if meta.seen() == Seen::Waiting(turn) {
                meta.deadline.set(deadline);
            }
        });
    }

    /// The request sent at `turn` got no answer in time.
    pub(super) fn time_out(&self, wakers: &Wakers, turn: u32) {
        let after = self.with(|meta| {
            if meta.seen() == Seen::Waiting(turn) {
                meta.free()
            } else {
                After::default()
            }
        });
        after.run(wakers);
    }

    /// Ends a call that waits, sent or not: the link is gone.
    pub(super) fn end(&self, wakers: &Wakers, ended: Ended, keep_until: u64) {
        let after = self.with(|meta| match meta.state.get() {
            State::Ready | State::Waiting => meta.done(ended, keep_until),
            _ => After::default(),
        });
        after.run(wakers);
    }
}

/// A slot whose bytes belong to a call. Dropping it frees the slot.
pub(super) struct Claimed<'p> {
    place: Place<'p>,
}

impl<'p> Claimed<'p> {
    pub(super) fn bytes(&self) -> &[u8] {
        // SAFETY: this `Claimed` made the slot `State::Caller`, which only `submit` and `drop` leave, and both take it:
        // nobody else has a reference. `&self` allows shared ones alone. The pointer is that of a live `UnsafeCell`.
        unsafe { &*self.place.slot.bytes.get() }
    }

    pub(super) fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: as in `bytes`; `&mut self` makes it the only reference.
        unsafe { &mut *self.place.slot.bytes.get() }
    }

    /// Where the answer is in the bytes.
    pub(super) fn range(&self) -> Range<usize> {
        self.place.slot.with(Meta::range)
    }

    /// Lets the request go out ahead of the limit of requests that wait for an answer. Before [Self::submit].
    #[cfg(feature = "arming")]
    pub(super) fn jump_queue(&self) {
        self.place.slot.with(|meta| meta.jumps_queue.set(true));
    }

    /// Gives the bytes to the loop: the request is at `range` in them, the call is over at `deadline`.
    pub(super) fn submit(self, range: &Range<usize>, deadline: u64) -> Submitted<'p> {
        let place = self.place;
        // the slot goes on to its next owner instead of getting free
        core::mem::forget(self);
        place.slot.with(|meta| {
            meta.set_range(range);
            meta.deadline.set(deadline);
            meta.state.set(State::Ready);
        });
        place.wakers.driver.wake();
        Submitted { place }
    }
}

impl Drop for Claimed<'_> {
    fn drop(&mut self) {
        let after = self.place.slot.with(Meta::free);
        after.run(self.place.wakers);
    }
}

/// A call that waits for the loop or for its answer. Dropping it gives the call up.
pub(super) struct Submitted<'p> {
    place: Place<'p>,
}

impl<'p> Submitted<'p> {
    /// Waits for the end of the call: its slot when there is an answer.
    pub(super) fn poll(&self, cx: &Context<'_>) -> Poll<Result<(Claimed<'p>, Ended), Failure>> {
        let place = self.place;
        let (old, ended, freed) = place.slot.with(|meta| {
            // the loop gave the call up at its deadline
            if meta.turn.get() != place.turn || meta.is_free() {
                return (None, Some(Ended::Timeout), false);
            }
            match meta.state.get() {
                State::Done(ended) if ended.failure().is_none() => {
                    meta.state.set(State::Caller);
                    (meta.waker.take(), Some(ended), false)
                }
                State::Done(ended) => {
                    meta.state.set(State::Free);
                    (meta.waker.take(), Some(ended), true)
                }
                _ => (replace_waker(&meta.waker, cx.waker()), None, false),
            }
        });
        drop(old);
        if freed {
            place.wakers.slot_freed();
        }
        match ended {
            None => Poll::Pending,
            Some(ended) => Poll::Ready(match ended.failure() {
                None => Ok((Claimed { place }, ended)),
                Some(failure) => Err(failure),
            }),
        }
    }

    /// When the call is over, `None` once it is.
    pub(super) fn deadline(&self) -> Option<u64> {
        self.place.slot.with(|meta| {
            let is_ours = meta.turn.get() == self.place.turn && !meta.is_free();
            is_ours.then(|| meta.deadline.get())
        })
    }

    /// Whether the loop didn't take the request yet.
    pub(super) fn is_ready(&self) -> bool {
        self.place.slot.look() == Seen::Ready(self.place.turn)
    }
}

impl Drop for Submitted<'_> {
    fn drop(&mut self) {
        let place = self.place;
        let (after, was_sent) = place.slot.with(|meta| {
            // `Caller` is the answer that `poll` just gave out
            if meta.turn.get() != place.turn {
                return (After::default(), false);
            }
            match meta.state.get() {
                State::Ready | State::Done(_) => (meta.free(), false),
                State::Waiting => (meta.free(), true),
                State::Loop { .. } => {
                    meta.state.set(State::Loop { is_abandoned: true });
                    let after = After {
                        wake: meta.waker.take(),
                        is_freed: false,
                    };
                    (after, false)
                }
                State::Free | State::Caller => (After::default(), false),
            }
        });
        // its own task's waker: dropped, not woken
        drop(after.wake);
        if after.is_freed {
            place.wakers.slot_freed();
        }
        if was_sent {
            // its number is held back, and the next request can go out
            place.wakers.driver.wake();
        }
    }
}

/// A slot whose bytes belong to the loop. Dropping it ends the call: the loop itself went away.
pub(super) struct Loaned<'p> {
    place: Place<'p>,
    /// Where the request is in the bytes.
    pub(super) range: Range<usize>,
    /// When the call is over.
    pub(super) deadline: u64,
}

impl Loaned<'_> {
    pub(super) const fn turn(&self) -> u32 {
        self.place.turn
    }

    pub(super) fn bytes(&self) -> &[u8] {
        // SAFETY: this `Loaned` made the slot `State::Loop`, which only `leave` ends, and it takes the `Loaned`:
        // nobody else has a reference. `&self` allows shared ones alone. The pointer is that of a live `UnsafeCell`.
        unsafe { &*self.place.slot.bytes.get() }
    }

    pub(super) fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: as in `bytes`; `&mut self` makes it the only reference.
        unsafe { &mut *self.place.slot.bytes.get() }
    }

    /// The request is sent. `false`: its call was given up meanwhile, and the slot is free.
    pub(super) fn sent(self) -> bool {
        self.leave(|meta| {
            meta.state.set(State::Waiting);
            After::default()
        })
    }

    /// The call is over; an answer is at the first `len` bytes. Its task has until `keep_until` to ask.
    pub(super) fn end(self, ended: Ended, len: usize, keep_until: u64) {
        self.leave(|meta| {
            meta.set_range(&(0..len));
            meta.done(ended, keep_until)
        });
    }

    /// Leaves [State::Loop] by `next`, or frees the slot of a call given up. Says whether it wasn't.
    fn leave(self, next: impl FnOnce(&Meta) -> After) -> bool {
        let place = self.place;
        core::mem::forget(self);
        place.leave(next)
    }
}

impl Place<'_> {
    fn leave(self, next: impl FnOnce(&Meta) -> After) -> bool {
        let (after, is_wanted) = self.slot.with(|meta| match meta.state.get() {
            State::Loop { is_abandoned: true } => (meta.free(), false),
            _ => (next(meta), true),
        });
        after.run(self.wakers);
        is_wanted
    }
}

impl Drop for Loaned<'_> {
    fn drop(&mut self) {
        let deadline = self.deadline;
        self.place
            .leave(|meta| meta.done(Ended::Disconnected(DisconnectCause::Client), deadline));
    }
}

#[cfg(test)]
mod tests;
