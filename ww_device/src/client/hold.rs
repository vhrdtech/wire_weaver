//! A hold this board has on a level of another one (SRV-118): it takes the level, gives signs of life, and the other
//! board brings the level to its safe state when they stop.
//!
//! The generated client of a level with `#[lifecycle(hold = ..)]` has a `hold_path()`. The program makes one [Holder]
//! for the board, gives it and the path to `take_hold`, and keeps the [LevelHold] it gets:
//!
//! ```ignore
//! // async: any task, beside the loop
//! let me = Holder::new(random_u64(), "remote");
//! let mut hold = link.take_hold(me, robot.motor().hold_path(), None).await?;
//! link.feed_while_held(&mut hold).await;
//!
//! // blocking: from the main loop, so a loop that hangs is noticed too
//! let mut hold = link.take_hold(me, path, None)?;
//! loop {
//!     // an error says that the hold is gone and the other board went, or goes, to its safe state
//!     link.feed_hold(&mut hold)?;
//! }
//! ```
//!
//! The hold is not tied to the link: it goes on over a new one, if a sign of life arrives within the hold time. With
//! a hold time near 500 ms, give the link a shorter pause between attempts than its 500 ms
//! ([with_retry_after](super::PeerLink::with_retry_after)). A board that resets gives no more signs.
//!
//! What can keep a sign from going out in time:
//!
//! * a sign waits for its answer only until the next one is due, a quarter of the hold time: choose a hold time of
//!   at least four times the slowest round trip;
//! * async: a sign is sent ahead of calls that wait for their answers, but it needs a free slot, so give the
//!   [Peer](super::Peer) one slot more than the calls that run at once;
//! * blocking: a call that runs gives no signs, so none may take as long as the hold time.
//!
//! The slots of a [Peer](super::Peer) hold the requests and answers, [HOLD_SLOT_LEN] bytes are enough for them.
//! An error with a text is returned without it by the async client, so the name of another holder comes from
//! `describe_hold`.
//!
//! A client that calls nothing of this links nothing of it.

use core::convert::Infallible;

use wire_weaver::shrink_wrap::{RefVec, UNib32};
use ww_client_core::{Feeding, Time};
use ww_client_server::ResourceIndex;
use ww_client_server::hold::{
    HeldWrite, HoldDescription, HoldEnd, HoldEvent, HoldGranted, HoldOp, HoldState, HoldToken,
    ValuesKept, holder_name, write_hold,
};
use ww_client_server::request::hold as request;
use ww_client_server::ww_si::{Bytes, Millis};

use super::answer::decode;
use super::blocking;
use super::error::Failure;
use super::{CallError, Caller, Reply};
use crate::Priority;
use crate::server::Clock;
use crate::time::Instant;

/// Bytes of a slot that holds the requests of a hold on a level a few ids deep and the answers to them, except a long
/// description or a record with failed writes.
pub const HOLD_SLOT_LEN: usize = 64;

/// Who holds, to the other board: one for all holds of this program on one device.
///
/// The device tells programs apart by the token. With one [Holder] a program holds a level and one inside it; a
/// second [Holder] is another program and gets `InUse` for either.
#[derive(Clone, Copy)]
pub struct Holder<'a> {
    token: HoldToken,
    who: &'a str,
}

impl<'a> Holder<'a> {
    /// A holder with a token made of 64 random bits, new ones after each reset. `who` names this board to others.
    pub const fn new(random_bits: u64, who: &'a str) -> Self {
        Holder {
            token: HoldToken::from_random(random_bits),
            who,
        }
    }

    /// The operation that takes a hold; the name is cut to what a device keeps.
    fn take_op(&self, time: Option<Millis<u32>>) -> HoldOp<'a> {
        HoldOp::Take {
            token: self.token,
            time: time.map(|time| Millis::new(UNib32(time.get()))),
            who: holder_name(self.who),
        }
    }
}

/// Why the async client has no description of a level.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DescribeError {
    /// The description is longer than the slots of the [Peer](super::Peer): give them more bytes.
    AnswerTooLong,
    /// The request failed as a call does.
    Call(CallError<'static, Infallible>),
}

impl From<Failure> for DescribeError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::AnswerTooLong => DescribeError::AnswerTooLong,
            failure => DescribeError::Call(failure.into()),
        }
    }
}

/// Why a hold is over. The other board went, or goes, to the level's safe state, except after its own end with
/// [HoldEnd::Leave].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldLost {
    /// The board says that it ended.
    Ended {
        /// What ended it.
        event: HoldEvent,
        /// Writes of the safe state that failed; `describe_hold` lists them.
        failed: u32,
    },
    /// The board knows no such hold: it restarted since, or another program took the level.
    NotHeld,
    /// No sign of life was answered within the hold time.
    Silent,
}

/// A hold the other board granted.
pub struct Held {
    token: HoldToken,
    time: Millis<u32>,
    feeding: Feeding<u64>,
    lost: Option<HoldLost>,
}

impl Held {
    /// The hold taken with `token` by the request sent at `taken`.
    pub fn new(token: HoldToken, granted: &HoldGranted, taken: Instant) -> Self {
        let time = Millis::new(granted.time.get().0);
        Held {
            token,
            time,
            feeding: Feeding::new(time, taken.as_micros()),
            lost: None,
        }
    }

    /// The hold time in force.
    pub fn time(&self) -> Millis<u32> {
        self.time
    }

    /// When to look again.
    pub fn next(&self) -> Instant {
        Instant::from_micros(self.feeding.next().min(self.feeding.lost_at()))
    }

    /// Why the hold is over, `None` while it is open as far as this board can know.
    pub fn lost(&self, now: Instant) -> Option<HoldLost> {
        let silent = self.feeding.lost_at().is_due(now.as_micros());
        self.lost.or(silent.then_some(HoldLost::Silent))
    }

    /// The sign of life to send now, `None` before it is due and once the hold is lost.
    pub fn feed(&mut self, now: Instant) -> Option<HoldOp<'static>> {
        let at = now.as_micros();
        if !self.is_open(now) || !self.feeding.next().is_due(at) {
            return None;
        }
        self.feeding.sent(at);
        Some(HoldOp::Feed { token: self.token })
    }

    /// What the board answered to a sign of life or an end.
    pub fn answered(&mut self, state: &HoldState<'_>) {
        let lost = match state {
            HoldState::Held => {
                self.feeding.answered();
                return;
            }
            HoldState::Ended { record } => {
                let kept = u32::try_from(record.failed.iter().count()).unwrap_or(u32::MAX);
                HoldLost::Ended {
                    event: record.event,
                    failed: kept.saturating_add(record.more.get().0),
                }
            }
            HoldState::NotHeld | HoldState::Unknown(_) => HoldLost::NotHeld,
        };
        self.lost.get_or_insert(lost);
    }

    /// Whether the level is still held, as far as this board can know.
    pub fn is_open(&self, now: Instant) -> bool {
        self.lost(now).is_none()
    }

    /// How long the sign of life sent at `now` waits for its answer: until the next one is due, so lost ones leave
    /// room for those after them.
    fn answer_timeout(&self, now: Instant) -> Millis<u32> {
        let wait = self.feeding.next().saturating_sub(now.as_micros()) / 1000;
        Millis::new(u32::try_from(wait).unwrap_or(u32::MAX).max(1))
    }

    /// Takes in how a sign of life or an end went. Only the board's word closes the hold: after an error the next
    /// sign may arrive, and without answers the time runs out.
    fn fed<E, D>(&mut self, answer: &Result<HoldState<'_>, CallError<'_, E, D>>) {
        if let Ok(state) = answer {
            self.answered(state);
        }
    }

    /// The loss at `now`, which then stays: a late answer doesn't open the hold again.
    fn check(&mut self, now: Instant) -> Result<(), HoldLost> {
        self.lost = self.lost(now);
        self.lost.map_or(Ok(()), Err)
    }
}

/// A [Held] with the level it is on, `N` ids from the root.
#[must_use = "dropping it sends no end: the other board holds the level until the hold time is over"]
pub struct LevelHold<const N: usize> {
    path: [ResourceIndex; N],
    held: Held,
}

impl<const N: usize> LevelHold<N> {
    /// The hold time in force.
    pub fn time(&self) -> Millis<u32> {
        self.held.time()
    }

    /// When the next sign of life is due.
    pub fn next(&self) -> Instant {
        self.held.next()
    }

    /// Whether the level is still held, as far as this board can know.
    pub fn is_open(&self, now: Instant) -> bool {
        self.held.is_open(now)
    }
}

/// Writes the request of a hold operation into `buf` and gives its length, at most `max`.
pub(super) fn write_request(
    buf: &mut [u8],
    seq: u32,
    path: &[ResourceIndex],
    op: &HoldOp<'_>,
    max: u32,
) -> Result<usize, Failure> {
    let max_len = Bytes::new(max);
    // a sign of life and an end don't wait for the link's accumulation window
    let priority = match op {
        HoldOp::Feed { .. } | HoldOp::End { .. } => Priority::URGENT,
        _ => Priority::NORMAL,
    };
    let len = write_hold(buf, seq, priority, path, op)
        .map_err(|_| Failure::TooLong {
            len: None,
            max: max_len,
        })?
        .len();
    match u32::try_from(len) {
        Ok(long) if long > max => Err(Failure::TooLong {
            len: Some(Bytes::new(long)),
            max: max_len,
        }),
        _ => Ok(len),
    }
}

impl<'p, C: Clock> Caller<'p, C> {
    /// Takes the hold on the level at `path` for `holder`. `time`: ask for this hold time instead of the author's.
    ///
    /// # Errors
    ///
    /// `InUse` while another program has it, and while the level is on its way to its safe state, also after an own
    /// hold. [CallError::Refused] from a level without a hold and from a board that knows none.
    ///
    /// When the answer is lost, or this future is dropped after the request went out, the board may hold the level
    /// with nobody feeding it: it goes to its safe state after the hold time. Taking it again with the same [Holder]
    /// gets the hold back before that.
    pub async fn take_hold<const N: usize>(
        self,
        holder: Holder<'_>,
        path: [ResourceIndex; N],
        time: Option<Millis<u32>>,
    ) -> Result<LevelHold<N>, CallError<'static, Infallible>> {
        let taken = self.clock().now();
        let op = holder.take_op(time);
        let reply = self
            .hold_exchange::<request::Take>(&path, &op, None)
            .await?;
        let granted = reply.get().map_err(CallError::into_static)?;
        let held = Held::new(holder.token, &granted, taken);
        Ok(LevelHold { path, held })
    }

    /// Sends a sign of life when one is due, and waits for its answer. A sign without one is no error while the hold
    /// may still be open.
    ///
    /// # Errors
    ///
    /// [HoldLost] once the hold is over, from then on for every call.
    pub async fn feed_hold<const N: usize>(self, hold: &mut LevelHold<N>) -> Result<(), HoldLost> {
        let now = self.clock().now();
        hold.held.check(now)?;
        let Some(op) = hold.held.feed(now) else {
            return Ok(());
        };
        let timeout = Some(hold.held.answer_timeout(now));
        let answer = self
            .hold_exchange::<request::State>(&hold.path, &op, timeout)
            .await;
        if let Ok(reply) = answer {
            hold.held.fed(&reply.get());
        }
        hold.held.check(self.clock().now())
    }

    /// Feeds `hold` until it is over, and says why. Drop the future to stop feeding, the board then ends the hold
    /// after its time.
    pub async fn feed_while_held<const N: usize>(self, hold: &mut LevelHold<N>) -> HoldLost {
        loop {
            if let Err(lost) = self.feed_hold(hold).await {
                return lost;
            }
            let next = hold.next();
            if next > self.clock().now() {
                self.clock().wait_until(next).await;
            }
        }
    }

    /// Ends the hold. [HoldEnd::Leave] is refused where the level needs a hold, which then stays open.
    ///
    /// # Errors
    ///
    /// Why there is no answer. A refusal is in [Reply::get].
    pub async fn end_hold<const N: usize>(
        self,
        hold: &mut LevelHold<N>,
        how: HoldEnd,
    ) -> Result<Reply<'p, request::State>, CallError<'static, Infallible>> {
        let token = hold.held.token;
        let op = HoldOp::End { token, how };
        let reply = self
            .hold_exchange::<request::State>(&hold.path, &op, None)
            .await?;
        hold.held.fed(&reply.get());
        Ok(reply)
    }

    /// Replaces the values the board writes when this one is lost, before the declared ones.
    ///
    /// # Errors
    ///
    /// Why there is no answer. A refusal is in [Reply::get].
    pub async fn keep_hold_values<const N: usize>(
        self,
        hold: &LevelHold<N>,
        writes: &[HeldWrite<'_>],
    ) -> Result<Reply<'p, request::Values>, CallError<'static, Infallible>> {
        let op = HoldOp::Values {
            token: hold.held.token,
            writes: RefVec::Slice { slice: writes },
        };
        Ok(self
            .hold_exchange::<request::Values>(&hold.path, &op, None)
            .await?)
    }

    /// What the level at `path` does at each event, and who holds it. Takes nothing.
    ///
    /// # Errors
    ///
    /// [DescribeError::AnswerTooLong] when it doesn't fit a slot, or why there is no answer. A refusal is in
    /// [Reply::get].
    pub async fn describe_hold(
        self,
        path: &[ResourceIndex],
    ) -> Result<Reply<'p, request::Describe>, DescribeError> {
        Ok(self
            .hold_exchange::<request::Describe>(path, &HoldOp::Describe, None)
            .await?)
    }
}

impl<L: blocking::Line, C: blocking::Clock> blocking::Client<'_, L, C> {
    /// Takes the hold on the level at `path` for `holder`. `time`: ask for this hold time instead of the author's.
    ///
    /// # Errors
    ///
    /// `InUse` with the holder's name while another program has it, and while the level is on its way to its safe
    /// state, also after an own hold. [CallError::Refused] from a level without a hold and from a board that knows
    /// none.
    ///
    /// When the answer is lost, the board may hold the level with nobody feeding it: it goes to its safe state after
    /// the hold time. Taking it again with the same [Holder] gets the hold back before that.
    pub fn take_hold<const N: usize>(
        &mut self,
        holder: Holder<'_>,
        path: [ResourceIndex; N],
        time: Option<Millis<u32>>,
    ) -> Result<LevelHold<N>, CallError<'_, Infallible>> {
        let taken = self.time();
        let answer = self.hold_exchange(&path, &holder.take_op(time), None)?;
        let granted = decode::<HoldGranted, Infallible, Infallible>(answer, false)?;
        let held = Held::new(holder.token, &granted, taken);
        Ok(LevelHold { path, held })
    }

    /// Sends a sign of life when one is due, and waits for its answer. A sign without one is no error while the hold
    /// may still be open. Call it from the main loop, more often than every quarter of the hold time.
    ///
    /// # Errors
    ///
    /// [HoldLost] once the hold is over, from then on for every call.
    pub fn feed_hold<const N: usize>(&mut self, hold: &mut LevelHold<N>) -> Result<(), HoldLost> {
        let now = self.time();
        hold.held.check(now)?;
        let Some(op) = hold.held.feed(now) else {
            return Ok(());
        };
        let timeout = Some(hold.held.answer_timeout(now));
        if let Ok(answer) = self.hold_exchange(&hold.path, &op, timeout) {
            hold.held
                .fed(&decode::<HoldState<'_>, Infallible, Infallible>(
                    answer, false,
                ));
        }
        hold.held.check(self.time())
    }

    /// Ends the hold. [HoldEnd::Leave] is refused where the level needs a hold, which then stays open.
    ///
    /// # Errors
    ///
    /// See [CallError].
    pub fn end_hold<const N: usize>(
        &mut self,
        hold: &mut LevelHold<N>,
        how: HoldEnd,
    ) -> Result<HoldState<'_>, CallError<'_, Infallible>> {
        let token = hold.held.token;
        let answer = self.hold_exchange(&hold.path, &HoldOp::End { token, how }, None)?;
        let state = decode::<HoldState<'_>, Infallible, Infallible>(answer, false);
        hold.held.fed(&state);
        state
    }

    /// Replaces the values the board writes when this one is lost, before the declared ones.
    ///
    /// # Errors
    ///
    /// See [CallError].
    pub fn keep_hold_values<const N: usize>(
        &mut self,
        hold: &LevelHold<N>,
        writes: &[HeldWrite<'_>],
    ) -> Result<ValuesKept<'_>, CallError<'_, Infallible>> {
        let op = HoldOp::Values {
            token: hold.held.token,
            writes: RefVec::Slice { slice: writes },
        };
        let answer = self.hold_exchange(&hold.path, &op, None)?;
        decode(answer, false)
    }

    /// What the level at `path` does at each event, and who holds it. Takes nothing.
    ///
    /// # Errors
    ///
    /// See [CallError].
    pub fn describe_hold(
        &mut self,
        path: &[ResourceIndex],
    ) -> Result<HoldDescription<'_>, CallError<'_, Infallible>> {
        let answer = self.hold_exchange(path, &HoldOp::Describe, None)?;
        decode(answer, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Instant {
        Instant::from_micros(ms * 1000)
    }

    fn held() -> Held {
        let granted = HoldGranted {
            time: Millis::new(UNib32(300)),
        };
        Held::new(HoldToken::from_random(7), &granted, at(0))
    }

    #[test]
    fn a_hold_is_lost_without_answers() {
        let mut held = held();
        assert!(held.feed(at(50)).is_none());
        assert!(matches!(held.feed(at(100)), Some(HoldOp::Feed { .. })));
        assert!(held.feed(at(100)).is_none(), "one at a time");
        held.answered(&HoldState::Held);
        assert!(held.feed(at(200)).is_some());
        assert!(held.is_open(at(399)));
        assert!(!held.is_open(at(400)), "the last answered one was at 100");
        assert!(held.feed(at(400)).is_none());

        let mut held = self::held();
        held.answered(&HoldState::NotHeld);
        assert_eq!(held.lost(at(1)), Some(HoldLost::NotHeld));
    }

    #[test]
    fn only_the_board_and_the_time_close_a_hold() {
        type Failed = Result<HoldState<'static>, CallError<'static, Infallible>>;
        let mut held = held();
        held.fed(&Failed::Err(CallError::Timeout));
        held.fed(&Failed::Err(CallError::NotConnected));
        held.fed(&Failed::Err(CallError::Malformed));
        assert!(held.is_open(at(299)));
        assert_eq!(held.check(at(300)), Err(HoldLost::Silent));
        held.answered(&HoldState::Held);
        assert_eq!(held.check(at(301)), Err(HoldLost::Silent), "it stays lost");
    }

    #[test]
    fn an_answer_is_waited_for_until_the_next_sign() {
        let mut held = held();
        assert!(held.feed(at(75)).is_some(), "a quarter of the time");
        assert_eq!(held.answer_timeout(at(75)), Millis::new(75));
    }
}
