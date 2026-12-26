//! Holds on trait levels (SRV-118): a program takes a level, gives signs of life, and the device brings the level to
//! its safe state when they stop. See [Commander::prepare_hold](crate::Commander::prepare_hold).

#[cfg(feature = "hub")]
pub(crate) mod claim;
pub(crate) mod clock;
mod feeder;
pub(crate) mod state;

use crate::connection_event::ConnectionState;
use crate::event_loop::command::Command;
use crate::event_loop::commander::TransportCommander;
use crate::locked::Locked;
use crate::rt::StdInstant;
use crate::{Error, PreparedWrite, Promise};
use feeder::Feeder;
use state::{HoldLost, HoldShared, Place};
use std::fmt::Debug;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use wire_weaver::prelude::DeserializeShrinkWrapOwned;
use wire_weaver::shrink_wrap::UNib32;
use ww_client_core::FEEDS_PER_TIME;
use ww_client_server::hold::{
    HeldWriteOwned, HoldDescriptionOwned, HoldEnd, HoldGranted, HoldOpOwned, HoldStateOwned,
    HoldToken, Millis, ValuesKeptOwned,
};
use ww_client_server::{PathKindOwned, Priority, RequestKindOwned};

/// What an answer changes for the hold it is about; gets when the request was sent.
type OnAnswer<T> = Box<dyn FnOnce(&T, StdInstant) + Send + Sync>;

/// One [HoldOpOwned] for a level, answered with a `T`.
#[must_use = "PreparedHoldOp does nothing, unless send() or blocking_send() is used"]
pub struct PreparedHoldOp<T> {
    transport_cmd_tx: TransportCommander,
    path_kind: Result<PathKindOwned, Error>,
    op: HoldOpOwned,
    timeout_override: Option<Duration>,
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

    /// Send it, await its answer (or timeout).
    ///
    /// # Errors
    ///
    /// The device's refusal, [Error::Common] or [Error::RemoteError], or the link's.
    pub async fn send(self) -> Result<T, Error> {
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
fn run_on_loop<F>(task: impl FnOnce() -> F + Send + 'static) -> Command
where
    F: Future<Output = ()> + Send + 'static,
{
    Command::Run(Box::new(move || {
        crate::rt::spawn(task());
    }))
}

/// A command that runs `task` on the page's event loop.
#[cfg(target_arch = "wasm32")]
fn run_on_loop<F>(task: impl FnOnce() -> F + Send + 'static) -> Command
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

/// What ends once it is dropped: a feeder, a claim.
type Running = Option<oneshot::Sender<()>>;

/// The level a hold is on, and how to reach it.
#[derive(Clone)]
struct Level {
    transport_cmd_tx: TransportCommander,
    path_kind: PathKindOwned,
}

impl Level {
    fn op<T>(&self, op: HoldOpOwned) -> PreparedHoldOp<T> {
        PreparedHoldOp {
            transport_cmd_tx: self.transport_cmd_tx.clone(),
            path_kind: Ok(self.path_kind.clone()),
            op,
            timeout_override: None,
            on_answer: None,
            _phantom: PhantomData,
        }
    }

    /// A sign of life, whose answer `shared` learns from.
    fn feed(&self, token: HoldToken, shared: &Arc<HoldShared>) -> PreparedHoldOp<HoldStateOwned> {
        let shared = shared.clone();
        self.op(HoldOpOwned::Feed { token })
            .on_answer(move |state, sent| shared.fed(sent, state))
    }

    /// A sign of life that passes what waits to be sent.
    fn urgent_feed(
        &self,
        token: HoldToken,
        shared: &Arc<HoldShared>,
    ) -> PreparedHoldOp<HoldStateOwned> {
        let mut feed = self.feed(token, shared);
        feed.transport_cmd_tx.priority = Priority::URGENT;
        feed
    }
}

/// Tells the device that the program is gone, unless the hold ended before.
struct EndOnDrop {
    level: Level,
    token: HoldToken,
    /// The hold, once the device gave it
    shared: Option<Arc<HoldShared>>,
    armed: bool,
}

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        let over = self.shared.as_ref().is_some_and(|hold| hold.is_over());
        if !self.armed || over {
            return;
        }
        let kind = RequestKindOwned::from_hold(HoldOpOwned::End {
            token: self.token,
            how: HoldEnd::Lost,
        });
        // it can't wait here; where it doesn't go out, the device takes the program for lost once the time is over
        let path_kind = self.level.path_kind.clone();
        let sent = self.level.transport_cmd_tx.try_send_forget(path_kind, kind);
        if let Err(e) = sent {
            tracing::debug!("the end of a hold is not sent, its time runs out: {e}");
        }
    }
}

/// A Take under way: dropped before its answer, it ends the hold the device may have given.
struct Taking {
    // dropped in this order: the level is free for another hold once the end of this one is on its way
    ends: EndOnDrop,
    place: Place,
    name: String,
    auto_feed: bool,
    connection: Option<watch::Receiver<ConnectionState>>,
    claim: Running,
}

impl Taking {
    /// The hold the device gave for the Take sent at `sent`, and what starts its feeder.
    fn granted(mut self, granted: HoldGranted, sent: StdInstant) -> (Hold, Option<Command>) {
        let time = Millis::new(granted.time.get().0);
        let path = self.ends.level.path_kind.clone();
        let shared = Arc::new(HoldShared::new(path, self.name, time, sent));
        self.place.taken(shared.clone());
        self.ends.shared = Some(shared.clone());
        let hold = Hold {
            ends: self.ends,
            shared,
            place: self.place,
            feeder: Mutex::new(None),
            claim: self.claim,
        };
        if !self.auto_feed {
            return (hold, None);
        }
        let (stop, stopped) = oneshot::channel();
        *hold.feeder.locked() = Some(stop);
        let feeder = Feeder {
            transport: hold.ends.level.transport_cmd_tx.downgrade(),
            path_kind: hold.ends.level.path_kind.clone(),
            token: hold.ends.token,
            shared: hold.shared.clone(),
            connection: self.connection,
        };
        let start = run_on_loop(move || feeder.run(sent, stopped));
        (hold, Some(start))
    }

    /// The Take failed: refused, there is nothing to end.
    fn failed(mut self, e: Error) -> Error {
        if is_refusal(&e) {
            self.ends.armed = false;
        }
        e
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
            on_answer: None,
            _phantom: PhantomData,
        }
    }

    /// A place for the hold among the ones of this program.
    fn place(&mut self) -> Result<Place, Error> {
        let path_kind = std::mem::replace(&mut self.path_kind, Err(Error::Disconnected))?;
        self.path_kind = Ok(path_kind.clone());
        self.transport_cmd_tx.holds.take(path_kind, &self.level)
    }

    /// The hold under way, with its `place` and `claim`, and the request that takes it.
    fn request(
        self,
        place: Place,
        claim: Running,
    ) -> Result<(Taking, PreparedHoldOp<HoldGranted>), Error> {
        let token = self.transport_cmd_tx.holds.token();
        let level = Level {
            transport_cmd_tx: self.transport_cmd_tx,
            path_kind: self.path_kind?,
        };
        let take = level.op(HoldOpOwned::Take {
            token,
            time: self.time.map(|time| Millis::new(UNib32(time.get()))),
            who: self.who,
        });
        let taking = Taking {
            ends: EndOnDrop {
                level,
                token,
                shared: None,
                armed: true,
            },
            place,
            name: self.level,
            auto_feed: self.auto_feed,
            connection: self.connection,
            claim,
        };
        Ok((taking, take))
    }

    /// Takes the level's claim, where it has one and the ww hub gives claims out.
    #[cfg(feature = "hub")]
    async fn claim(&mut self) -> Result<Running, Error> {
        let Some(target) = self.claim.take() else {
            return Ok(None);
        };
        let claiming = target.take(self.who.clone());
        self.transport_cmd_tx.send_command(claiming.start).await?;
        let taken = claiming.taken.await;
        taken.map_err(|_| Error::EventLoopNotRunning)??;
        Ok(Some(claiming.held))
    }

    /// Blocking variant of [Self::claim].
    #[cfg(feature = "hub")]
    fn blocking_claim(&mut self) -> Result<Running, Error> {
        let Some(target) = self.claim.take() else {
            return Ok(None);
        };
        let claiming = target.take(self.who.clone());
        self.transport_cmd_tx
            .send_command_blocking(claiming.start)?;
        let taken = claiming.taken.blocking_recv();
        taken.map_err(|_| Error::EventLoopNotRunning)??;
        Ok(Some(claiming.held))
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
    pub async fn take(mut self) -> Result<Hold, Error> {
        let place = self.place()?;
        #[cfg(feature = "hub")]
        let claim = self.claim().await?;
        #[cfg(not(feature = "hub"))]
        let claim = None;
        let (taking, take) = self.request(place, claim)?;
        let sent = clock::now();
        let granted = match take.send().await {
            Ok(granted) => granted,
            Err(e) => return Err(taking.failed(e)),
        };
        let (hold, feeder) = taking.granted(granted, sent);
        if let Some(feeder) = feeder {
            hold.ends
                .level
                .transport_cmd_tx
                .send_command(feeder)
                .await?;
        }
        Ok(hold)
    }

    /// Take the hold, block the thread until the answer.
    ///
    /// # Errors
    ///
    /// As [take](Self::take).
    pub fn blocking_take(mut self) -> Result<Hold, Error> {
        let place = self.place()?;
        #[cfg(feature = "hub")]
        let claim = self.blocking_claim()?;
        #[cfg(not(feature = "hub"))]
        let claim = None;
        let (taking, take) = self.request(place, claim)?;
        let sent = clock::now();
        let granted = match take.blocking_send() {
            Ok(granted) => granted,
            Err(e) => return Err(taking.failed(e)),
        };
        let (hold, feeder) = taking.granted(granted, sent);
        if let Some(feeder) = feeder {
            hold.ends
                .level
                .transport_cmd_tx
                .send_command_blocking(feeder)?;
        }
        Ok(hold)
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
    // dropped in this order: the end goes out before the claim is released
    ends: EndOnDrop,
    place: Place,
    shared: Arc<HoldShared>,
    feeder: Mutex<Running>,
    claim: Running,
}

/// The level and the time, never the token.
impl Debug for Hold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hold")
            .field("level", &self.shared.level())
            .field("time", &self.time())
            .finish_non_exhaustive()
    }
}

impl Hold {
    /// The hold time in force.
    pub fn time(&self) -> Millis<u32> {
        self.shared.time()
    }

    /// How often a program that feeds the hold itself gives a sign of life, with [alive](Self::alive): often enough that
    /// two in a row may be lost.
    pub fn feed_every(&self) -> Duration {
        Duration::from_millis(self.time().get().into()) / FEEDS_PER_TIME
    }

    /// Whether the hold is open, as far as this program knows. Sends nothing.
    ///
    /// # Errors
    ///
    /// [Error::HoldLost] with when and why.
    pub fn check(&self) -> Result<(), Error> {
        let checked = self.shared.tell(clock::now());
        checked.map_err(|e: HoldLost| Error::HoldLost(Box::new(e)))
    }

    /// A sign of life, for the program's own loop: call it every [feed_every](Self::feed_every). It waits as
    /// long at most, and a lost message or link is no error while the hold may still be open.
    ///
    /// # Errors
    ///
    /// [Error::HoldLost] once the hold is lost, or the device's refusal.
    pub async fn alive(&self) -> Result<(), Error> {
        if !self.shared.wants_signs() {
            return self.check();
        }
        let answer = sign(&self.ends.level, self.ends.token, &self.shared).await;
        self.after_sign(answer)
    }

    /// [alive](Self::alive), blocking the thread.
    ///
    /// # Errors
    ///
    /// As [alive](Self::alive).
    pub fn blocking_alive(&self) -> Result<(), Error> {
        if !self.shared.wants_signs() {
            return self.check();
        }
        let (done, answer) = oneshot::channel();
        let (level, token) = (self.ends.level.clone(), self.ends.token);
        let shared = self.shared.clone();
        // on the event loop's runtime, whose timer ends the wait
        let command = run_on_loop(move || async move {
            _ = done.send(sign(&level, token, &shared).await);
        });
        self.ends
            .level
            .transport_cmd_tx
            .send_command_blocking(command)?;
        self.after_sign(answer.blocking_recv().unwrap_or(Err(Error::Disconnected)))
    }

    fn after_sign(&self, answer: Result<HoldStateOwned, Error>) -> Result<(), Error> {
        // no answer is no loss yet: what is known decides
        self.check()?;
        match answer {
            Err(e) if is_refusal(&e) => Err(e),
            _ => Ok(()),
        }
    }

    /// One sign of life as it is on the wire, with the device's answer whether the hold is still open.
    /// [alive](Self::alive) is the form for a loop.
    pub fn feed(&self) -> PreparedHoldOp<HoldStateOwned> {
        self.ends.level.feed(self.ends.token, &self.shared)
    }

    /// Replace this program's own values for its loss: the device writes them, in this order, when it takes the program
    /// for lost. An empty list takes them back. The values the API declares are written after them and win.
    ///
    /// The answer lists the writes the device doesn't keep.
    pub fn values(&self, writes: Vec<HeldWriteOwned>) -> PreparedHoldOp<ValuesKeptOwned> {
        self.ends.level.op(HoldOpOwned::Values {
            token: self.ends.token,
            writes,
        })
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
        let level = self.shared.path();
        let Some(path) = level.and_then(|level| path.strip_prefix(level)) else {
            return Err(Error::User(format!(
                "a held write must be under the held level, {}",
                self.shared.level()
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
        *self.feeder.locked() = None;
    }

    /// End the hold: [HoldEnd::Closed] when the program is done, [HoldEnd::Leave] to keep the outputs as they are.
    ///
    /// Dropped before it is sent, or not answered, or refused (a level that must not run without a host refuses
    /// [HoldEnd::Leave]), the hold ends as a dropped one does: lost.
    pub fn end(self, how: HoldEnd) -> PreparedHoldOp<HoldStateOwned> {
        let Hold {
            mut ends,
            place,
            feeder,
            claim,
            ..
        } = self;
        // a sign of life after the end would only be answered that it is over
        drop(feeder);
        let end = ends.level.op(HoldOpOwned::End {
            token: ends.token,
            how,
        });
        end.on_answer(move |state: &HoldStateOwned, _| {
            let over = matches!(
                state,
                HoldStateOwned::Ended { .. } | HoldStateOwned::NotHeld
            );
            ends.armed = !over;
            drop((ends, place, claim));
        })
    }
}

/// One sign of life and its answer. It waits until the next one is due, so that two may be lost.
async fn sign(
    level: &Level,
    token: HoldToken,
    shared: &Arc<HoldShared>,
) -> Result<HoldStateOwned, Error> {
    let wait = Duration::from_millis(shared.time().get().into()) / FEEDS_PER_TIME;
    let feed = level.urgent_feed(token, shared).with_timeout(wait);
    // the request's own timeout starts when it is sent, and it isn't while the link is set up
    crate::rt::timeout(wait, feed.send())
        .await
        .unwrap_or(Err(Error::Timeout))
}
