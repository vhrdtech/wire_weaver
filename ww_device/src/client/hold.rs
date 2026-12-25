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
//!     link.feed_hold(&mut hold)?;
//! }
//! ```
//!
//! The hold is not tied to the link: it goes on over a new one, if a sign of life arrives within the hold time. A
//! board that resets gives no more signs.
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
    HeldWrite, HoldDescription, HoldEnd, HoldGranted, HoldOp, HoldState, HoldToken, ValuesKept,
    holder_name, write_hold,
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

/// A hold the other board granted.
pub struct Held {
    token: HoldToken,
    time: Millis<u32>,
    feeding: Feeding<u64>,
    is_open: bool,
}

impl Held {
    /// The hold taken with `token` by the request sent at `taken`.
    pub fn new(token: HoldToken, granted: &HoldGranted, taken: Instant) -> Self {
        let time = Millis::new(granted.time.get().0);
        Held {
            token,
            time,
            feeding: Feeding::new(time, taken.as_micros()),
            is_open: true,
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

    /// The sign of life to send now, `None` before it is due and once the hold is lost.
    pub fn feed(&mut self, now: Instant) -> Option<HoldOp<'static>> {
        let at = now.as_micros();
        if !self.is_open(now) || !self.feeding.next().is_due(at) {
            return None;
        }
        self.feeding.sent(at);
        Some(HoldOp::Feed { token: self.token })
    }

    /// What the board answered to a sign of life.
    pub fn answered(&mut self, state: &HoldState<'_>) {
        match state {
            HoldState::Held => self.feeding.answered(),
            HoldState::Ended { .. } | HoldState::NotHeld | HoldState::Unknown(_) => {
                self.is_open = false;
            }
        }
    }

    /// Whether the level is still held, as far as this board can know.
    pub fn is_open(&self, now: Instant) -> bool {
        self.is_open && !self.feeding.lost_at().is_due(now.as_micros())
    }

    /// How long a sign of life waits for its answer: the next one is due then.
    fn answer_timeout(&self) -> Millis<u32> {
        Millis::new((self.time.get() / 3).max(1))
    }

    /// Takes in how a sign of life ended. One without an answer changes nothing, for the next one may arrive.
    fn fed<E, D>(&mut self, answer: &Result<HoldState<'_>, CallError<'_, E, D>>) {
        match answer {
            Ok(state) => self.answered(state),
            Err(
                CallError::Timeout
                | CallError::NoFreeSlot
                | CallError::Disconnected(_)
                | CallError::NotConnected,
            ) => {}
            Err(_) => self.is_open = false,
        }
    }

    /// Takes in the answer to an end: a refused one leaves the hold open.
    fn ended<E, D>(&mut self, answer: &Result<HoldState<'_>, CallError<'_, E, D>>) {
        if matches!(answer, Ok(HoldState::Ended { .. } | HoldState::NotHeld)) {
            self.is_open = false;
        }
    }
}

/// A [Held] with the level it is on, `N` ids from the root.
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
    let len = write_hold(buf, seq, Priority::NORMAL, path, op)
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
    /// `InUse` while another program has it, [CallError::Refused] from a level without a hold and from a board that
    /// knows none.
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

    /// Sends a sign of life when one is due, `None` when none is. The answer says whether the hold is open, and
    /// `hold` has taken it in.
    ///
    /// # Errors
    ///
    /// Why there is no answer.
    pub async fn feed_hold<const N: usize>(
        self,
        hold: &mut LevelHold<N>,
    ) -> Result<Option<Reply<'p, request::State>>, CallError<'static, Infallible>> {
        let Some(op) = hold.held.feed(self.clock().now()) else {
            return Ok(None);
        };
        let timeout = Some(hold.held.answer_timeout());
        let answer = self
            .hold_exchange::<request::State>(&hold.path, &op, timeout)
            .await;
        match answer {
            Ok(reply) => {
                hold.held.fed(&reply.get());
                Ok(Some(reply))
            }
            Err(failure) => {
                let error = CallError::from(failure);
                hold.held.fed(&Err::<HoldState<'_>, _>(error.clone()));
                Err(error)
            }
        }
    }

    /// Feeds `hold` until it is over: ended by the board, or without an answer for its time. Drop the future to stop
    /// feeding, the board then ends the hold after its time.
    pub async fn feed_while_held<const N: usize>(self, hold: &mut LevelHold<N>) {
        loop {
            let now = self.clock().now();
            if !hold.is_open(now) {
                return;
            }
            let next = hold.next();
            if next > now {
                self.clock().wait_until(next).await;
                continue;
            }
            // an error is in `hold` already
            _ = self.feed_hold(hold).await;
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
        hold.held.ended(&reply.get());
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
    /// `InUse` with the holder's name while another program has it, [CallError::Refused] from a level without a hold
    /// and from a board that knows none.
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

    /// Sends a sign of life when one is due, `None` when none is; `hold` takes the answer in. Call it from the main
    /// loop, more often than every third of the hold time.
    ///
    /// # Errors
    ///
    /// Why there is no answer.
    pub fn feed_hold<const N: usize>(
        &mut self,
        hold: &mut LevelHold<N>,
    ) -> Result<Option<HoldState<'_>>, CallError<'_, Infallible>> {
        let Some(op) = hold.held.feed(self.time()) else {
            return Ok(None);
        };
        let timeout = Some(hold.held.answer_timeout());
        let state = match self.hold_exchange(&hold.path, &op, timeout) {
            Ok(answer) => decode::<HoldState<'_>, Infallible, Infallible>(answer, false),
            Err(failure) => Err(failure.into()),
        };
        hold.held.fed(&state);
        state.map(Some)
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
        hold.held.ended(&state);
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
        assert!(!held.is_open(at(1)));
    }

    #[test]
    fn a_sign_without_an_answer_leaves_the_hold_open() {
        type Failed = Result<HoldState<'static>, CallError<'static, Infallible>>;
        let mut held = held();
        held.fed(&Failed::Err(CallError::Timeout));
        held.fed(&Failed::Err(CallError::NotConnected));
        assert!(held.is_open(at(1)), "it can be fed over a new link");
        held.fed(&Failed::Err(CallError::Malformed));
        assert!(!held.is_open(at(1)));
    }
}
