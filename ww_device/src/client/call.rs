//! The calls of the async client: a future per call, which waits in a slot of the board's [Peer](super::Peer).

use core::convert::Infallible;
use core::future::poll_fn;
use core::marker::PhantomData;
use core::ops::Range;
use core::task::Poll;

use embassy_futures::select::{Either, select};
use embassy_futures::yield_now;
use wire_weaver::shrink_wrap::{BufReader, DeserializeShrinkWrap};
use ww_client_core::{Span, Time};
use ww_client_server::ResourceIndex;
use ww_client_server::request::{RequestForm, RequestInfo};
use ww_client_server::ww_si::Millis;
use ww_link::WireVersion;

use super::CallError;
use super::answer::{Returned, decode, returned};
#[cfg(feature = "arming")]
use super::arming::ArmingCall;
use super::error::Failure;
use super::pool::{self, LinkState, Pool, Room};
use super::session::{Request, WriteArgs, write_request};
use super::slot::{Claimed, Ended, Submitted};
use crate::fmt::warn;
use crate::server::Clock;
use crate::time::Instant;
#[cfg(feature = "lifecycle")]
use ww_client_server::hold::HoldOp;

/// Bytes a request leaves free in front: its number is written when it is sent, and takes one to three bytes.
pub(super) const SEQ_ROOM: usize = 2;

/// How soon a task looks again when there is no room to remember its waker.
const LOOK_AGAIN: Millis<u32> = Millis::new(1);

/// A wait without an end looks again this often.
const WAIT_MAX: Millis<u32> = Millis::new(3_600_000);

/// Makes calls to one board; copies of it work side by side, in any task.
pub struct Caller<'p, C> {
    pub(super) pool: &'p dyn Pool,
    clock: &'p C,
}

impl<C> Copy for Caller<'_, C> {}

impl<C> Clone for Caller<'_, C> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'p, C> Caller<'p, C> {
    pub(super) fn new(pool: &'p dyn Pool, clock: &'p C) -> Self {
        Self { pool, clock }
    }

    /// Prepares the request `R` to `path`, whose item exists since the wire version `since` of the API. Nothing
    /// happens before the call is awaited.
    ///
    /// The methods of a generated client call this; they know whether the answer borrows (`A`: [Owned] or [InSlot]).
    pub fn request<'a, R: RequestInfo, A, const N: usize>(
        self,
        path: [ResourceIndex; N],
        since: Option<WireVersion>,
        args: R::Args<'a>,
    ) -> Call<'p, 'a, R, C, A, N> {
        Call {
            caller: self,
            path,
            since,
            args,
            timeout: None,
            answer: PhantomData,
        }
    }

    #[cfg(feature = "safe-levels")]
    pub(super) fn clock(&self) -> &'p C {
        self.clock
    }

    /// Whether the link is up.
    pub fn is_connected(&self) -> bool {
        matches!(self.pool.shared().link(), LinkState::Up { .. })
    }

    /// Why a call would fail at once now.
    ///
    /// # Errors
    ///
    /// [CallError::NotConnected] without a link, [CallError::Incompatible] or [CallError::Generation] when the board
    /// is of another version.
    pub fn check(&self) -> Result<(), CallError<'static, Infallible>> {
        pool::check(self.pool)
    }
}

impl<'p, C: Clock> Caller<'p, C> {
    fn now(&self) -> u64 {
        self.clock.now().as_micros()
    }

    /// Waits until the link is up. The loop connects by itself, and again after the link was lost.
    ///
    /// A board of another version never connects: [check](Self::check) says so.
    pub async fn connected(&self) {
        while self
            .wait_for(None, || self.is_connected().then_some(()))
            .await
            .is_none()
        {}
    }

    /// Waits until `look` finds something, `None` at `until`.
    async fn wait_for<T>(&self, until: Option<u64>, look: impl Fn() -> Option<T>) -> Option<T> {
        let wakers = &self.pool.shared().wakers;
        loop {
            if let Some(found) = look() {
                return Some(found);
            }
            let now = self.now();
            if until.is_some_and(|until| until.is_due(now)) {
                return None;
            }
            let is_parked = poll_fn(|cx| Poll::Ready(wakers.park(cx))).await;
            let again = if is_parked { WAIT_MAX } else { LOOK_AGAIN };
            let at = now.after(Span::from_millis(again));
            let at = until.map_or(at, |until| until.min(at));
            // what it waits for can have come before the waker was there
            let found = poll_fn(|cx| match look() {
                Some(found) => Poll::Ready(found),
                None => {
                    wakers.park(cx);
                    Poll::Pending
                }
            });
            if let Either::First(found) =
                select(found, self.clock.wait_until(Instant::from_micros(at))).await
            {
                return Some(found);
            }
        }
    }

    /// When a call that starts now is over.
    fn deadline(&self, timeout: Option<Millis<u32>>) -> u64 {
        let timeout = timeout.unwrap_or(match self.pool.shared().link() {
            LinkState::Up { call_timeout, .. } => call_timeout,
            // such a call fails at once
            LinkState::Never | LinkState::Down(_) => Millis::new(0),
        });
        self.now().after(Span::from_millis(timeout))
    }

    /// Waits for a free slot. A task that just freed one leaves it to those that waited for it.
    async fn claim(&self, since: Option<WireVersion>, deadline: u64) -> Result<Room<'p>, Failure> {
        if self.pool.shared().wakers.has_woken() {
            yield_now().await;
        }
        self.wait_for(Some(deadline), || pool::claim(self.pool, since).transpose())
            .await
            .unwrap_or(Err(Failure::Timeout))
    }

    /// Waits for a slot, sends the request and waits for its answer.
    ///
    /// Every method of every API shares this future: one more method is a few hundred bytes smaller for it. It keeps a
    /// reference to the arguments, hence their `Sync`: the future can be awaited in any task.
    async fn exchange(
        &self,
        form: RequestForm,
        path: &[ResourceIndex],
        since: Option<WireVersion>,
        args: &(dyn WriteArgs + Sync),
        timeout: Option<Millis<u32>>,
    ) -> Result<Answer<'p>, Failure> {
        let deadline = self.deadline(timeout);
        let room = self.claim(since, deadline).await?;
        // no variable: the future would keep it, and it is not `Send`
        let call = submit(
            room,
            &Request {
                form,
                path,
                since,
                args,
            },
            deadline,
        )?;
        self.answer(call).await
    }

    /// Waits for a slot, sends a hold operation and waits for its answer. Apart from [Self::exchange]: a client that
    /// takes no hold links none of it.
    #[cfg(feature = "lifecycle")]
    pub(super) async fn hold_exchange<R: RequestInfo>(
        &self,
        path: &[ResourceIndex],
        op: &HoldOp<'_>,
        timeout: Option<Millis<u32>>,
    ) -> Result<Reply<'p, R>, Failure> {
        let deadline = self.deadline(timeout);
        let room = self.claim(None, deadline).await?;
        let call = submit_ahead(room, deadline, |buf, max| {
            super::hold::write_request(buf, 1, path, op, max)
        })?;
        self.answer(call).await.map(Reply::new)
    }

    /// Waits for a slot, sends a call of the trait `Arming` and waits for its answer. Apart from [Self::exchange]: a
    /// client that arms nothing links none of it.
    #[cfg(feature = "arming")]
    pub(super) async fn arming_exchange(
        &self,
        request: ArmingCall<'_>,
        timeout: Option<Millis<u32>>,
    ) -> Result<Answer<'p>, Failure> {
        let deadline = self.deadline(timeout);
        let room = self.claim(None, deadline).await?;
        let call = submit_ahead(room, deadline, |buf, max| request.write(buf, 1, max))?;
        self.answer(call).await
    }

    /// Waits for the end of a call.
    async fn answer(&self, call: Submitted<'p>) -> Result<Answer<'p>, Failure> {
        loop {
            // a call that is over is found so by its first poll
            let deadline = call.deadline().unwrap_or(0);
            let at = Instant::from_micros(deadline);
            match select(poll_fn(|cx| call.poll(cx)), self.clock.wait_until(at)).await {
                Either::First(ended) => {
                    return ended.map(|(slot, ended)| Answer { slot, ended });
                }
                Either::Second(()) => {
                    // the board can have said meanwhile that it runs the request later
                    let now = self.now();
                    if call.deadline().is_none_or(|deadline| deadline.is_due(now)) {
                        if call.is_ready() && self.is_connected() && !pool::is_any_sent(self.pool) {
                            warn!(
                                "a call timed out before the loop sent it: a handler can't await a call, answer later"
                            );
                        }
                        return Err(Failure::Timeout);
                    }
                }
            }
        }
    }
}

/// The answer in its slot, which it keeps.
pub(super) struct Answer<'p> {
    slot: Claimed<'p>,
    ended: Ended,
}

impl Answer<'_> {
    pub(super) fn returned(&self) -> Result<Returned<'_>, Failure> {
        let answer = self.slot.bytes().get(self.slot.range()).unwrap_or(&[]);
        match self.ended {
            Ended::Cut => Ok(Returned::Common(BufReader::new(answer))),
            _ => returned(answer),
        }
    }
}

/// Writes a request into its slot and gives it to the loop.
#[inline(never)]
fn submit<'p>(
    mut room: Room<'p>,
    request: &Request<'_>,
    deadline: u64,
) -> Result<Submitted<'p>, Failure> {
    let buf = room
        .slot
        .bytes_mut()
        .get_mut(SEQ_ROOM..)
        .unwrap_or_default();
    let max = room
        .message_len_max
        .min(u32::try_from(buf.len()).unwrap_or(u32::MAX));
    let len = write_request(buf, 1, request, max)?;
    let range: Range<usize> = SEQ_ROOM..SEQ_ROOM + len;
    Ok(room.slot.submit(&range, deadline))
}

/// [submit] for a request of a hold or an arming, which `write` puts into the slot, at most as long as it is told.
#[cfg(feature = "safe-levels")]
fn submit_ahead<'p>(
    mut room: Room<'p>,
    deadline: u64,
    write: impl FnOnce(&mut [u8], u32) -> Result<usize, Failure>,
) -> Result<Submitted<'p>, Failure> {
    let buf = room
        .slot
        .bytes_mut()
        .get_mut(SEQ_ROOM..)
        .unwrap_or_default();
    let max = room
        .message_len_max
        .min(u32::try_from(buf.len()).unwrap_or(u32::MAX));
    let len = write(buf, max)?;
    let range: Range<usize> = SEQ_ROOM..SEQ_ROOM + len;
    // a slow call must not hold back a sign of life
    room.slot.jump_queue();
    Ok(room.slot.submit(&range, deadline))
}

/// Of a [Call]: the answer borrows nothing and is returned by value; the slot is free again.
#[derive(Copy, Clone, Debug)]
pub enum Owned {}

/// Of a [Call]: the answer borrows from its slot, which a [Reply] keeps.
#[derive(Copy, Clone, Debug)]
pub enum InSlot {}

/// A call, prepared: `call().await` sends it and returns its answer.
///
/// Up to as many calls run side by side as the [Peer](super::Peer) has slots; one more waits for a free slot.
///
/// # Time
///
/// A call takes as long as the link's call timeout at most, unless [with_timeout](Self::with_timeout) says otherwise:
/// waiting for a slot, sending and the answer included. A board that queues the request says how long it waits, which
/// is added. The call itself looks at the clock, so it ends in time even when the loop is stuck.
///
/// # Cancellation
///
/// The future can be dropped at any time, e.g. by a `select`:
///
/// - Before the request was sent: it never is.
/// - After that, or while it is being sent: the other board runs the call, and its answer is dropped.
///
/// The slot is free for the next call at once, or as soon as the message is out.
///
/// # In a handler
///
/// The loop that serves a request also sends the calls: a handler that awaits one waits for itself, until the timeout.
/// Make the method `deferred`, hand the work to a task and let it answer.
#[must_use = "nothing is sent before `call().await`"]
pub struct Call<'p, 'a, R: RequestInfo, C, A, const N: usize> {
    caller: Caller<'p, C>,
    path: [ResourceIndex; N],
    since: Option<WireVersion>,
    args: R::Args<'a>,
    timeout: Option<Millis<u32>>,
    answer: PhantomData<fn() -> A>,
}

impl<'p, R: RequestInfo, C: Clock, A, const N: usize> Call<'p, '_, R, C, A, N> {
    /// Takes this long at most, in place of the link's call timeout.
    pub fn with_timeout(mut self, timeout: Millis<u32>) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Sends the request when a slot is free.
    fn try_submit(&self) -> Result<Submitted<'p>, Failure> {
        let deadline = self.caller.deadline(self.timeout);
        let room = pool::claim(self.caller.pool, self.since)?.ok_or(Failure::NoFreeSlot)?;
        let request = Request {
            form: R::FORM,
            path: &self.path,
            since: self.since,
            args: &self.args,
        };
        submit(room, &request, deadline)
    }
}

impl<'a, R: RequestInfo, C: Clock, const N: usize> Call<'_, 'a, R, C, Owned, N>
where
    R::Detail: for<'i> DeserializeShrinkWrap<'i>,
{
    /// Sends the request, once a slot is free, and waits for its answer. The text of a common error is left out.
    ///
    /// # Errors
    ///
    /// See [CallError].
    pub async fn call<T, E>(self) -> Result<T, CallError<'static, E, R::Detail>>
    where
        R: for<'i> RequestInfo<Output<'i> = T, Error<'i> = E>,
        T: for<'i> DeserializeShrinkWrap<'i>,
        E: for<'i> DeserializeShrinkWrap<'i>,
        R::Args<'a>: Sync,
    {
        let answer = self
            .caller
            .exchange(R::FORM, &self.path, self.since, &self.args, self.timeout)
            .await?;
        by_value::<R, T, E>(&answer)
    }

    /// [call](Self::call), but fails with [CallError::NoFreeSlot] at once when every slot is taken.
    ///
    /// # Errors
    ///
    /// See [CallError].
    pub async fn try_call<T, E>(self) -> Result<T, CallError<'static, E, R::Detail>>
    where
        R: for<'i> RequestInfo<Output<'i> = T, Error<'i> = E>,
        T: for<'i> DeserializeShrinkWrap<'i>,
        E: for<'i> DeserializeShrinkWrap<'i>,
    {
        let answer = self.caller.answer(self.try_submit()?).await?;
        by_value::<R, T, E>(&answer)
    }
}

/// Decodes an answer that borrows nothing.
fn by_value<R, T, E>(answer: &Answer<'_>) -> Result<T, CallError<'static, E, R::Detail>>
where
    R: for<'i> RequestInfo<Output<'i> = T, Error<'i> = E>,
    T: for<'i> DeserializeShrinkWrap<'i>,
    E: for<'i> DeserializeShrinkWrap<'i>,
    R::Detail: for<'i> DeserializeShrinkWrap<'i>,
{
    decode(answer.returned()?, R::VALUE_IS_RESULT).map_err(CallError::into_static)
}

impl<'p, 'a, R: RequestInfo, C: Clock, const N: usize> Call<'p, 'a, R, C, InSlot, N> {
    /// Sends the request, once a slot is free, and waits for its answer, which stays in the slot: see [Reply].
    ///
    /// # Errors
    ///
    /// Why there is no answer. What the board answered, an error of its own included, is in [Reply::get].
    pub async fn call(self) -> Result<Reply<'p, R>, CallError<'static, Infallible>>
    where
        R::Args<'a>: Sync,
    {
        let answer = self
            .caller
            .exchange(R::FORM, &self.path, self.since, &self.args, self.timeout)
            .await?;
        Ok(Reply::new(answer))
    }

    /// [call](Self::call), but fails with [CallError::NoFreeSlot] at once when every slot is taken.
    ///
    /// # Errors
    ///
    /// See [call](Self::call).
    pub async fn try_call(self) -> Result<Reply<'p, R>, CallError<'static, Infallible>> {
        let answer = self.caller.answer(self.try_submit()?).await?;
        Ok(Reply::new(answer))
    }
}

/// An answer that borrows: a text, a list. It keeps its slot until it is dropped, so drop it before a long wait.
///
/// One that is leaked (`mem::forget`) keeps its slot for good.
#[must_use = "`get` has the answer"]
pub struct Reply<'p, R> {
    answer: Answer<'p>,
    request: PhantomData<fn() -> R>,
}

impl<'p, R: RequestInfo> Reply<'p, R> {
    fn new(answer: Answer<'p>) -> Self {
        Self {
            answer,
            request: PhantomData,
        }
    }

    /// What the board answered.
    ///
    /// # Errors
    ///
    /// Its own error, a common one, or an answer that can't be decoded.
    pub fn get<'s>(&'s self) -> Result<R::Output<'s>, CallError<'s, R::Error<'s>, R::Detail>>
    where
        R::Detail: DeserializeShrinkWrap<'s>,
    {
        decode(self.answer.returned()?, R::VALUE_IS_RESULT)
    }
}
