//! The table that matches answers to requests.

use crate::seq::SeqNumbers;
use crate::store::{SeqMap, Storage};
use crate::time::{Span, Time, earliest};
use ww_client_server::ww_si::Millis;

/// The number of a request nobody waits for anymore stays in use this long after it was sent, or until its own timeout
/// if that is later, so that a late answer isn't taken for the one to a new request.
pub const LATE_ANSWER: Millis<u32> = Millis::new(10_000);

/// A request that waits for its answer.
#[derive(Clone, Debug)]
pub struct Waiting<T: Time, W> {
    /// Who waits.
    pub waiter: W,
    deadline: T,
    /// How long after the deadline a late answer may still come.
    grace: T::Span,
}

impl<T: Time, W> Waiting<T, W> {
    fn new(now: T, timeout: T::Span, waiter: W) -> Self {
        let deadline = now.after(timeout);
        Self {
            waiter,
            deadline,
            grace: late_end(now).since(deadline),
        }
    }

    /// When it times out.
    pub const fn deadline(&self) -> T {
        self.deadline
    }
}

/// Whose answer arrived, from [Requests::answer]. Its number is free again in the first two cases.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer<W> {
    /// Of a request that waits for it.
    For(W),
    /// Of one that timed out or was abandoned: dropped.
    Late,
    /// Of none this table knows: dropped.
    Unknown,
}

/// Whose request the device keeps until its time, from [Requests::queued].
#[derive(Debug, PartialEq, Eq)]
pub enum Queued<'r, W> {
    /// Of a request that waits: its timeout starts when the device runs it.
    For(&'r mut W),
    /// Of one that timed out or was abandoned: its number is held back as much longer.
    Late,
    /// Of none this table knows.
    Unknown,
}

/// A request that timed out, from [Requests::expire].
#[derive(Debug, PartialEq, Eq)]
pub struct Expired<W> {
    /// Its number.
    pub seq: u32,
    /// Who waited.
    pub waiter: W,
    /// The number is free at once: no late answer is expected after a timeout this long.
    pub is_free: bool,
}

/// The requests of one link that wait for an answer, and the numbers held back for late ones.
///
/// `W` is who waits for an answer, a channel's sender on a PC, a waker or a slot's index in firmware: the table keeps it
/// and gives it back with the answer, the timeout or the end of the link. `S` is where the entries live.
pub struct Requests<T: Time, W, S: Storage<T, W>> {
    waiting: S::Waiting,
    late: S::Late,
    /// A number is not held back though it should be, for want of memory, until then.
    forgot_until: Option<T>,
    unwaited: u32,
}

impl<T: Time, W, S: Storage<T, W>> Requests<T, W, S> {
    /// A table over this memory, both empty.
    pub const fn new(waiting: S::Waiting, late: S::Late) -> Self {
        Self {
            waiting,
            late,
            forgot_until: None,
            unwaited: 0,
        }
    }

    /// The number for a request sent at `now`, up to the link's `max`; `None` when all are in use.
    pub fn next_seq(&self, now: T, numbers: &mut SeqNumbers, max: u32) -> Option<u32> {
        let is_used = |seq| self.is_used(seq);
        match self.forgot(now) {
            true => numbers.take_large(max, is_used),
            false => numbers.take(max, is_used),
        }
    }

    /// Whether a number is not held back at `now` though a late answer may name it.
    pub fn forgot(&self, now: T) -> bool {
        self.forgot_until.is_some_and(|until| !until.is_due(now))
    }

    /// Whether `seq` waits for an answer or is held back.
    pub fn is_used(&self, seq: u32) -> bool {
        self.waiting.get(seq).is_some() || self.late.get(seq).is_some()
    }

    /// A request goes out at `now`. Gives back who waited under the same number before.
    ///
    /// # Errors
    /// There is no room for it.
    pub fn insert(
        &mut self,
        now: T,
        seq: u32,
        timeout: T::Span,
        waiter: W,
    ) -> Result<Option<W>, W> {
        match self.waiting.insert(seq, Waiting::new(now, timeout, waiter)) {
            Ok(replaced) => Ok(replaced.map(|old| old.waiter)),
            Err(refused) => Err(refused.waiter),
        }
    }

    /// Who waits for the answer to `seq`.
    pub fn get_mut(&mut self, seq: u32) -> Option<&mut W> {
        Some(&mut self.waiting.get_mut(seq)?.waiter)
    }

    /// Every request that waits.
    pub fn iter<'s>(&'s self) -> impl Iterator<Item = (u32, &'s W)>
    where
        W: 's,
        T: 's,
    {
        self.waiting.iter().map(|(seq, r)| (seq, &r.waiter))
    }

    /// Who waits, each with when its time is over.
    pub fn deadlines<'s>(&'s self) -> impl Iterator<Item = (T, &'s W)>
    where
        W: 's,
        T: 's,
    {
        self.waiting.iter().map(|(_, r)| (r.deadline, &r.waiter))
    }

    /// The answer to `seq` arrived.
    pub fn answer(&mut self, seq: u32) -> Answer<W> {
        if let Some(request) = self.waiting.remove(seq) {
            return Answer::For(request.waiter);
        }
        self.unwaited = self.unwaited.saturating_add(1);
        match self.late.remove(seq) {
            Some(_) => Answer::Late,
            None => Answer::Unknown,
        }
    }

    /// The device runs the request `seq` after `wait`: its timeout runs from then.
    pub fn queued(&mut self, seq: u32, wait: T::Span) -> Queued<'_, W> {
        if let Some(request) = self.waiting.get_mut(seq) {
            request.deadline = request.deadline.after(wait);
            return Queued::For(&mut request.waiter);
        }
        match self.late.get_mut(seq) {
            Some(free_at) => {
                *free_at = free_at.after(wait);
                Queued::Late
            }
            None => Queued::Unknown,
        }
    }

    /// Nobody waits for the answer to `seq` anymore: its number is held back as after a timeout.
    pub fn abandon(&mut self, now: T, seq: u32) -> Option<Waiting<T, W>> {
        let request = self.waiting.remove(seq)?;
        self.hold_back(seq, request.deadline.max(late_end(now)));
        Some(request)
    }

    /// `seq` isn't used again before `free_at`, unless its answer comes first.
    pub fn hold_back(&mut self, seq: u32, free_at: T) {
        if self.late.insert(seq, free_at).is_err() {
            self.forgot_until = self.forgot_until.max(Some(free_at));
        }
    }

    /// One request that timed out by `now`; call it until `None`.
    pub fn expire(&mut self, now: T) -> Option<Expired<W>> {
        let due = now.latest_due();
        let (seq, _) = self.waiting.iter().find(|(_, r)| r.deadline <= due)?;
        let request = self.waiting.remove(seq)?;
        let free_at = request.deadline.after(request.grace);
        let is_free = free_at <= due;
        if !is_free {
            self.hold_back(seq, free_at);
        }
        Some(Expired {
            seq,
            waiter: request.waiter,
            is_free,
        })
    }

    /// One number whose late answer is not expected anymore by `now`, free again; call it until `None`.
    pub fn release(&mut self, now: T) -> Option<u32> {
        let due = now.latest_due();
        let (seq, _) = self.late.iter().find(|(_, free_at)| **free_at <= due)?;
        self.late.remove(seq)?;
        Some(seq)
    }

    /// When to call [Self::expire] and [Self::release] at the latest.
    pub fn poll_timeout(&self) -> Option<T> {
        let mut due = None;
        for (_, request) in self.waiting.iter() {
            due = earliest(due, Some(request.deadline));
        }
        for (_, free_at) in self.late.iter() {
            due = earliest(due, Some(*free_at));
        }
        due
    }

    /// Takes one request out; until `None` at the end of the link, whose requests get no answer.
    pub fn pop(&mut self) -> Option<(u32, Waiting<T, W>)> {
        let (seq, _) = self.waiting.iter().next()?;
        Some((seq, self.waiting.remove(seq)?))
    }

    /// Takes one number out that is held back, with the time it is free again; until `None` at the end of the link.
    pub fn pop_late(&mut self) -> Option<(u32, T)> {
        let (seq, _) = self.late.iter().next()?;
        Some((seq, self.late.remove(seq)?))
    }

    /// Puts a request from [Self::pop] back under `seq`.
    ///
    /// # Errors
    /// There is no room for it.
    pub fn put_back(
        &mut self,
        seq: u32,
        request: Waiting<T, W>,
    ) -> Result<Option<Waiting<T, W>>, Waiting<T, W>> {
        self.waiting.insert(seq, request)
    }

    /// Answers so far that nobody waited for.
    pub const fn unwaited(&self) -> u32 {
        self.unwaited
    }
}

impl<T: Time, W, S: Storage<T, W, Waiting: Default, Late: Default>> Default for Requests<T, W, S> {
    fn default() -> Self {
        Self::new(S::Waiting::default(), S::Late::default())
    }
}

/// When no answer to a request sent at `now` is expected anymore.
fn late_end<T: Time>(now: T) -> T {
    now.after(T::Span::from_millis(LATE_ANSWER))
}
