//! Holds on trait levels (SRV-118): a program takes a level, gives signs of life, and the device brings the level to
//! its safe state when they stop. See [Commander::prepare_hold](crate::Commander::prepare_hold).

#[cfg(feature = "hub")]
pub(crate) mod claim;
pub(crate) mod clock;
mod feeder;
pub(crate) mod kept;
pub(crate) mod state;

use crate::connection_event::ConnectionState;
use crate::event_loop::command::Command;
use crate::event_loop::commander::TransportCommander;
use crate::rt::StdInstant;
use crate::{Error, PreparedWrite, Promise};
use kept::{Ask, Asking, Ending, KeptLevel, Level, Protocol, Terms};
use state::{HoldLoss, HoldRegistry, HoldShared, Sign};
use std::fmt::Debug;
use std::marker::PhantomData;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use wire_weaver::prelude::DeserializeShrinkWrapOwned;
use wire_weaver::shrink_wrap::UNib32;
use ww_client_server::hold::{
    HeldWriteOwned, HoldDescriptionOwned, HoldEnd, HoldGranted, HoldOpOwned, HoldStateOwned,
    HoldToken, Millis, ValuesKeptOwned,
};
use ww_client_server::{PathKindOwned, RequestKindOwned};

/// What an answer changes for the hold it is about; gets when the request was sent.
type OnAnswer<T> = Box<dyn FnOnce(&T, StdInstant) + Send + Sync>;

/// Whether a request may still go out, asked as it is sent.
type MaySend = Box<dyn FnOnce() -> Result<(), Error> + Send + Sync>;

/// One [HoldOpOwned] for a level, answered with a `T`.
#[must_use = "PreparedHoldOp does nothing, unless send() or blocking_send() is used"]
pub struct PreparedHoldOp<T> {
    transport_cmd_tx: TransportCommander,
    path_kind: Result<PathKindOwned, Error>,
    op: HoldOpOwned,
    timeout_override: Option<Duration>,
    may_send: Option<MaySend>,
    on_answer: Option<OnAnswer<T>>,
    _phantom: PhantomData<T>,
}

impl<T: DeserializeShrinkWrapOwned + Debug> PreparedHoldOp<T> {
    /// Wait this long for the answer instead of the default timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout_override = Some(timeout);
        self
    }

    fn on_answer(mut self, then: impl FnOnce(&T, StdInstant) + Send + Sync + 'static) -> Self {
        self.on_answer = Some(Box::new(then));
        self
    }

    fn only_if(mut self, may: impl FnOnce() -> Result<(), Error> + Send + Sync + 'static) -> Self {
        self.may_send = Some(Box::new(may));
        self
    }

    /// Send it, await its answer (or timeout).
    ///
    /// # Errors
    ///
    /// The device's refusal, [Error::Common] or [Error::RemoteError], or the link's.
    pub async fn send(self) -> Result<T, Error> {
        if let Some(may_send) = self.may_send {
            may_send()?;
        }
        let kind = RequestKindOwned::from_hold(self.op);
        let sent = clock::now();
        let answer = self
            .transport_cmd_tx
            .send_request(self.path_kind?, kind, self.timeout_override)
            .await?;
        let answer = self.transport_cmd_tx.answer(answer).await??;
        decoded(&answer, self.on_answer, sent)
    }

    /// Send it, block the thread until its answer (or timeout).
    ///
    /// # Errors
    ///
    /// As [send](Self::send).
    pub fn blocking_send(self) -> Result<T, Error> {
        if let Some(may_send) = self.may_send {
            may_send()?;
        }
        let kind = RequestKindOwned::from_hold(self.op);
        let sent = clock::now();
        let answer = self.transport_cmd_tx.send_request_blocking(
            self.path_kind?,
            kind,
            self.timeout_override,
        )?;
        let answer = answer
            .blocking_recv()
            .map_err(|_| Error::RxDispatcherNotRunning)??;
        decoded(&answer, self.on_answer, sent)
    }
}

fn decoded<T: DeserializeShrinkWrapOwned>(
    answer: &[u8],
    on_answer: Option<OnAnswer<T>>,
    sent: StdInstant,
) -> Result<T, Error> {
    let answer = T::from_ww_bytes_owned(answer)?;
    if let Some(on_answer) = on_answer {
        on_answer(&answer, sent);
    }
    Ok(answer)
}

/// Whether the device itself answered with this error, so that the request had no effect.
fn is_refusal(e: &Error) -> bool {
    matches!(e, Error::RemoteError(_) | Error::Common(_))
}

/// A command that runs `task` on the event loop's runtime: a feeder there goes on while the program's own threads are
/// busy, and works for a program that has no runtime of its own.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn run_on_loop<F>(task: impl FnOnce() -> F + Send + 'static) -> Command
where
    F: Future<Output = ()> + Send + 'static,
{
    Command::Run(Box::new(move || {
        crate::rt::spawn(task());
    }))
}

/// A command that runs `task` on the page's event loop.
#[cfg(target_arch = "wasm32")]
pub(crate) fn run_on_loop<F>(task: impl FnOnce() -> F + Send + 'static) -> Command
where
    F: Future<Output = ()> + 'static,
{
    Command::Run(Box::new(move || {
        crate::rt::spawn(task());
    }))
}

/// A hold to take, see [Commander::prepare_hold](crate::Commander::prepare_hold).
#[must_use = "PreparedHold does nothing, unless take() or blocking_take() is used"]
pub struct PreparedHold {
    pub(crate) transport_cmd_tx: TransportCommander,
    pub(crate) path_kind: Result<PathKindOwned, Error>,
    /// The level's name in the API, for errors
    pub(crate) level: String,
    pub(crate) who: String,
    pub(crate) time: Option<Millis<u32>>,
    pub(crate) auto_feed: bool,
    /// Where the connection is, for the feeder: `None` where nothing reconnects it
    pub(crate) connection: Option<watch::Receiver<ConnectionState>>,
    /// The claim that goes with the hold (SRV-34)
    #[cfg(feature = "hub")]
    pub(crate) claim: Option<claim::ClaimTarget>,
}

impl From<Asking> for PreparedHold {
    fn from(asking: Asking) -> Self {
        PreparedHold {
            transport_cmd_tx: asking.transport_cmd_tx,
            path_kind: asking.path_kind,
            level: asking.level,
            who: asking.who,
            time: asking.time,
            auto_feed: asking.signs_itself,
            connection: asking.connection,
            #[cfg(feature = "hub")]
            claim: asking.claim,
        }
    }
}

/// Hold requests of a program.
#[derive(Clone)]
pub(crate) struct HoldRequests {
    token: HoldToken,
}

impl HoldRequests {
    fn of(registry: &HoldRegistry, _level: &PathKindOwned) -> Result<Self, Error> {
        let token = registry.token();
        Ok(HoldRequests { token })
    }
}

impl Protocol for HoldRequests {
    type Loss = HoldLoss;

    fn take(
        &self,
        level: &PathKindOwned,
        time: Option<Millis<u32>>,
        who: String,
    ) -> Result<Ask, Error> {
        let take = HoldOpOwned::Take {
            token: self.token,
            time: time.map(|time| Millis::new(UNib32(time.get()))),
            who,
        };
        Ok((level.clone(), RequestKindOwned::from_hold(take)))
    }

    fn taken(answer: &[u8]) -> Result<Terms, Error> {
        let granted = HoldGranted::from_ww_bytes_owned(answer)?;
        Ok(Terms {
            time: Millis::new(granted.time.get().0),
            // a hold's description says it
            keeps_going: false,
        })
    }

    fn sign(&self, level: &PathKindOwned) -> Result<Ask, Error> {
        let feed = HoldOpOwned::Feed { token: self.token };
        Ok((level.clone(), RequestKindOwned::from_hold(feed)))
    }

    fn signed(answer: &[u8]) -> Result<Sign<HoldLoss>, Error> {
        Ok(Sign::from(&HoldStateOwned::from_ww_bytes_owned(answer)?))
    }

    fn lost(&self, level: &PathKindOwned) -> Result<Ask, Error> {
        let end = HoldOpOwned::End {
            token: self.token,
            how: HoldEnd::Lost,
        };
        Ok((level.clone(), RequestKindOwned::from_hold(end)))
    }
}

impl Level<HoldRequests> {
    fn op<T>(&self, op: HoldOpOwned) -> PreparedHoldOp<T> {
        PreparedHoldOp {
            transport_cmd_tx: self.transport_cmd_tx.clone(),
            path_kind: Ok(self.path_kind.clone()),
            op,
            timeout_override: None,
            may_send: None,
            on_answer: None,
            _phantom: PhantomData,
        }
    }

    /// A sign of life, whose answer `shared` learns from.
    fn feed(&self, shared: &Arc<HoldShared>) -> PreparedHoldOp<HoldStateOwned> {
        let shared = shared.clone();
        let token = self.speaks.token;
        self.op(HoldOpOwned::Feed { token })
            .on_answer(move |state, sent| shared.fed(sent, state))
    }
}

impl PreparedHold {
    /// Ask for this hold time instead of the author's. The device cuts a longer one to what the level allows,
    /// [Hold::time] is the one in force.
    pub fn time(mut self, time: Millis<u32>) -> Self {
        self.time = Some(time);
        self
    }

    /// Let the client give the signs of life, from its event loop, for as long as the [Hold] lives. That says that the
    /// process runs and the link works, not that the program still does its work: a program whose loop may hang gives
    /// them itself, with [Hold::alive].
    pub fn auto_feed(mut self) -> Self {
        self.auto_feed = true;
        self
    }

    /// Take the hold alone, without the claim of a level with `#[claim]`: for a program that holds the level while
    /// another one works there, whose calls a claim would refuse.
    pub fn without_claim(self) -> Self {
        PreparedHold {
            #[cfg(feature = "hub")]
            claim: None,
            ..self
        }
    }

    /// What the level does at each event, and who holds it. Takes nothing.
    pub fn describe(self) -> PreparedHoldOp<HoldDescriptionOwned> {
        PreparedHoldOp {
            transport_cmd_tx: self.transport_cmd_tx,
            path_kind: self.path_kind,
            op: HoldOpOwned::Describe,
            timeout_override: None,
            may_send: None,
            on_answer: None,
            _phantom: PhantomData,
        }
    }

    fn asking(self) -> Asking {
        Asking {
            transport_cmd_tx: self.transport_cmd_tx,
            path_kind: self.path_kind,
            level: self.level,
            who: self.who,
            time: self.time,
            signs_itself: self.auto_feed,
            connection: self.connection,
            #[cfg(feature = "hub")]
            claim: self.claim,
            #[cfg(feature = "hub")]
            tell: None,
        }
    }

    /// Take the hold. On a level with `#[claim]` the claim is taken first, when the connection goes through the ww
    /// hub, and released when the hold ends.
    ///
    /// Dropping the future ends a hold the device already gave.
    ///
    /// # Errors
    ///
    /// `InUse` with the holder's name while another program has it, its claim, or a level above or under it,
    /// `OperationNotSupported` from a level without a hold and from a device that knows none, [Error::User] while this
    /// program has a hold on the same level already.
    pub async fn take(self) -> Result<Hold, Error> {
        let kept = self.asking().take(HoldRequests::of).await?;
        Ok(Hold { kept })
    }

    /// Take the hold, block the thread until the answer.
    ///
    /// # Errors
    ///
    /// As [take](Self::take).
    pub fn blocking_take(self) -> Result<Hold, Error> {
        let kept = self.asking().blocking_take(HoldRequests::of)?;
        Ok(Hold { kept })
    }

    /// [take](Self::take) as a promise named `name`, for an immediate mode UI. Such a program usually asks for
    /// [auto_feed](Self::auto_feed) too, as it may not draw for longer than the hold time.
    #[must_use = "dropping a Promise cancels its take"]
    pub fn take_promise(self, name: &'static str) -> Promise<Hold> {
        match self.transport_cmd_tx.promises.get() {
            // sent once: trying again is the program's decision
            Ok(runtime) => Promise::spawn(&runtime, name, self.take()),
            Err(e) => Promise::error(e, name),
        }
    }
}

/// A hold this program has on a level.
///
/// It needs a sign of life every quarter of [time](Self::time): from the client with
/// [auto_feed](PreparedHold::auto_feed), else from the program, with [alive](Self::alive). It goes on over a new
/// connection that comes within the time.
///
/// Once it is lost, [alive](Self::alive), [check](Self::check) and every call and write at or under the level through
/// this connection fail with [Error::HoldLost]; reads go on. Taking the level again opens it. A level under it that this
/// program holds too stays open for as long as that hold stands.
/// Requests that wait to be sent then fail too. One that names its place by a global trait the client couldn't find in
/// the device's API isn't refused, nor is any request after the loss of a hold taken by such a name.
///
/// A program may hold a level and others above or under it: they are one program's to the device.
///
/// Dropping it tells the device that the program is lost: the level goes to the safe state of a loss. Only
/// [end](Self::end) says that the program is done.
pub struct Hold {
    kept: KeptLevel<HoldRequests>,
}

/// The level and the time, never the token.
impl Debug for Hold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hold")
            .field("level", &self.kept.name())
            .field("time", &self.time())
            .finish_non_exhaustive()
    }
}

impl Hold {
    /// The hold time in force.
    pub fn time(&self) -> Millis<u32> {
        self.kept.terms().time
    }

    /// How often a program that feeds the hold itself gives a sign of life, with [alive](Self::alive): often enough that
    /// two in a row may be lost.
    pub fn feed_every(&self) -> Duration {
        self.kept.sign_every()
    }

    /// Whether the hold is open, as far as this program knows. Sends nothing.
    ///
    /// # Errors
    ///
    /// [Error::HoldLost] with when and why.
    pub fn check(&self) -> Result<(), Error> {
        self.kept.check()
    }

    /// A sign of life, for the program's own loop: call it every [feed_every](Self::feed_every). It waits as
    /// long at most, and a lost message or link is no error while the hold may still be open. An answer that takes longer
    /// than that still counts.
    ///
    /// Once the program knows that the hold is lost, this feeds no more: it ends what the device may hold still.
    ///
    /// # Errors
    ///
    /// [Error::HoldLost] once the hold is lost, or the device's refusal.
    pub async fn alive(&self) -> Result<(), Error> {
        self.kept.alive().await
    }

    /// [alive](Self::alive), blocking the thread.
    ///
    /// # Errors
    ///
    /// As [alive](Self::alive).
    pub fn blocking_alive(&self) -> Result<(), Error> {
        self.kept.blocking_alive()
    }

    /// One sign of life as it is on the wire, with the device's answer whether the hold is still open.
    /// [alive](Self::alive) is the form for a loop.
    pub fn feed(&self) -> PreparedHoldOp<HoldStateOwned> {
        self.kept.level().feed(self.kept.shared())
    }

    /// Replace this program's own values for its loss: the device writes them, in this order, when it takes the program
    /// for lost. An empty list takes them back. The values the API declares are written after them and win.
    ///
    /// The answer lists the writes the device doesn't keep.
    pub fn values(&self, writes: Vec<HeldWriteOwned>) -> PreparedHoldOp<ValuesKeptOwned> {
        let level = self.kept.level();
        let token = level.speaks.token;
        level.op(HoldOpOwned::Values { token, writes })
    }

    /// `write` as one for [values](Self::values), instead of sending it now:
    /// `hold.held_write(device.channel(0).write_voltage(zero))?`.
    ///
    /// # Errors
    ///
    /// The write's own, and [Error::User] for one that isn't a plain write under this level.
    pub fn held_write<E>(&self, write: PreparedWrite<E>) -> Result<HeldWriteOwned, Error> {
        write.postpone_err?;
        let RequestKindOwned::Write { data } = write.kind else {
            return Err(Error::User("only a property write can be held".into()));
        };
        let PathKindOwned::Absolute { path } = &write.path_kind else {
            return Err(Error::User("a held write needs an absolute path".into()));
        };
        let level = self.kept.shared().path();
        let Some(path) = level.and_then(|level| path.strip_prefix(level)) else {
            return Err(Error::User(format!(
                "a held write must be under the held level, {}",
                self.kept.name()
            )));
        };
        Ok(HeldWriteOwned {
            path: path.to_vec(),
            value: data.0,
        })
    }

    /// Stop the signs of life the client gives with [auto_feed](PreparedHold::auto_feed). The hold runs out, unless the
    /// program feeds or ends it: for an owner that is done while another thread still uses the hold.
    pub fn stop_feeding(&self) {
        self.kept.stop_signs();
    }

    /// End the hold: [HoldEnd::Closed] when the program is done, [HoldEnd::Leave] to keep the outputs as they are.
    ///
    /// Dropped before it is sent, or not answered, or refused (a level that must not run without a host refuses
    /// [HoldEnd::Leave]), the hold ends as a dropped one does: lost.
    ///
    /// One that is over already sends nothing and fails with [Error::HoldLost]: this program may have taken the level
    /// again since.
    pub fn end(self, how: HoldEnd) -> PreparedHoldOp<HoldStateOwned> {
        let ending: Ending<_> = self.kept.ending();
        let token = ending.level().speaks.token;
        let shared = ending.shared.clone();
        let end = ending.level().op(HoldOpOwned::End { token, how });
        let end = end.only_if(move || shared.may_end());
        end.on_answer(move |state: &HoldStateOwned, _| {
            ending.answered(matches!(
                state,
                HoldStateOwned::Ended { .. } | HoldStateOwned::NotHeld
            ));
        })
    }
}
