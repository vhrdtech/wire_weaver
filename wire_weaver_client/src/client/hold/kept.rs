//! Taking a level, signing for it and ending it, for a hold (SRV-118) and for the trait `Arming` (SRV-122) alike. What
//! differs, which requests say so, is a [Protocol].

#[cfg(feature = "hub")]
use super::claim::ClaimTarget;
use super::clock;
use super::feeder::Feeder;
use super::state::{HoldRegistry, LevelLost, Loss, Place, Shared, Sign};
use super::{is_refusal, run_on_loop};
use crate::Error;
#[cfg(feature = "hub")]
use crate::client::arming::tell::{TellTarget, Telling};
use crate::connection_event::ConnectionState;
use crate::event_loop::command::Command;
use crate::event_loop::commander::TransportCommander;
use crate::locked::Locked;
use crate::rt::StdInstant;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use ww_client_core::FEEDS_PER_TIME;
use ww_client_server::{PathKindOwned, Priority, RequestKindOwned};
use ww_si::Millis;

/// What to send, and where to.
pub(crate) type Ask = (PathKindOwned, RequestKindOwned);

/// How a program says that it has a level: by hold requests, or by calls of the trait `Arming` in the level.
pub(crate) trait Protocol: Clone + Send + Sync + 'static {
    type Loss: Loss;

    /// Takes `level` for the program named `who`.
    fn take(
        &self,
        level: &PathKindOwned,
        time: Option<Millis<u32>>,
        who: String,
    ) -> Result<Ask, Error>;

    /// The device's answer to it.
    fn taken(answer: &[u8]) -> Result<Terms, Error>;

    /// A sign of life for `level`.
    fn sign(&self, level: &PathKindOwned) -> Result<Ask, Error>;

    /// What the device's answer to it says.
    fn signed(answer: &[u8]) -> Result<Sign<Self::Loss>, Error>;

    /// Whether a sign that failed with this error never reached the device, so that it says nothing about the level.
    fn is_kept_out(_: &Error) -> bool {
        false
    }

    /// The program is gone.
    fn lost(&self, level: &PathKindOwned) -> Result<Ask, Error>;
}

/// What gives the protocol of the program whose levels the registry knows, for the level at a path. An error for a level
/// that it can't name.
pub(crate) trait Speaks<P>:
    FnOnce(&HoldRegistry, &PathKindOwned) -> Result<P, Error>
{
}

impl<P, F: FnOnce(&HoldRegistry, &PathKindOwned) -> Result<P, Error>> Speaks<P> for F {}

/// The terms the device gave the program.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Terms {
    pub(crate) time: Millis<u32>,
    /// The outputs stay on without the program, as a person chose; `false` where the device doesn't say
    pub(crate) keeps_going: bool,
}

/// What ends once it is dropped: the signs of life, a claim.
pub(crate) type Running = Option<oneshot::Sender<()>>;

/// A level a program asks for.
pub(crate) struct Asking {
    pub(crate) transport_cmd_tx: TransportCommander,
    pub(crate) path_kind: Result<PathKindOwned, Error>,
    /// The level's name in the API, for errors
    pub(crate) level: String,
    pub(crate) who: String,
    pub(crate) time: Option<Millis<u32>>,
    /// The client gives the signs of life by itself
    pub(crate) signs_itself: bool,
    /// Where the connection is, for the signs: `None` where nothing reconnects it
    pub(crate) connection: Option<watch::Receiver<ConnectionState>>,
    /// The claim that goes with the level (SRV-34)
    #[cfg(feature = "hub")]
    pub(crate) claim: Option<ClaimTarget>,
    /// The hub has to be told of the level first (SRV-122)
    #[cfg(feature = "hub")]
    pub(crate) tell: Option<TellTarget>,
}

/// What the ww hub does for a level, until this is dropped.
#[derive(Default)]
struct Beside {
    /// The claim that goes with the level
    #[cfg(feature = "hub")]
    #[expect(dead_code, reason = "its drop releases the claim")]
    claim: Running,
    /// The hub knows of the level
    #[cfg(feature = "hub")]
    told: Option<Telling>,
}

impl Beside {
    /// The device gave the level with these terms.
    fn granted(&self, terms: Terms) {
        #[cfg(feature = "hub")]
        if let Some(told) = &self.told {
            // a teller that is gone needs no time
            _ = told.send(Some(terms.time));
        }
        #[cfg(not(feature = "hub"))]
        let _ = terms;
    }
}

/// The level a program has, and how to reach it.
#[derive(Clone)]
pub(crate) struct Level<P> {
    pub(crate) transport_cmd_tx: TransportCommander,
    pub(crate) path_kind: PathKindOwned,
    pub(crate) speaks: P,
}

impl<P: Protocol> Level<P> {
    /// One sign of life that passes what waits to be sent; `shared` learns from its answer, which it waits `wait` for.
    ///
    /// Once the program knows of the loss, the end goes out in its place: the device may have the level on still, and
    /// a sign would keep it on. The answer has the device's record of a level that was over before.
    pub(crate) async fn sign(&self, wait: Duration, shared: &Shared<P::Loss>) -> Result<(), Error> {
        // the program may have asked for the level anew since: this end would reach the new one
        if !shared.wants_signs() {
            return Ok(());
        }
        let mut transport = self.transport_cmd_tx.clone();
        transport.priority = Priority::URGENT;
        let (path, kind) = if shared.is_known_lost() {
            self.speaks.lost(&self.path_kind)?
        } else {
            self.speaks.sign(&self.path_kind)?
        };
        let sent = clock::now();
        let answered = async {
            let answer = transport.send_request(path, kind, Some(wait)).await?;
            transport.answer(answer).await?
        };
        // the request's own timeout starts when it is sent, and it isn't while the link is set up
        let answer = crate::rt::timeout(wait, answered)
            .await
            .unwrap_or(Err(Error::Timeout))?;
        shared.signed(sent, P::signed(&answer)?);
        Ok(())
    }

    /// [sign](Self::sign), waited for until the `next` one is due, so that two may be lost. An answer that takes longer
    /// still counts, for as long as it can keep the level: on a slow link all of them do.
    async fn sign_until(self, next: Duration, shared: Arc<Shared<P::Loss>>) -> Result<(), Error> {
        let (done, answer) = oneshot::channel();
        crate::rt::spawn(async move {
            let time = Duration::from_millis(shared.time().get().into());
            // the program may have gone on without it
            _ = done.send(self.sign(time, &shared).await);
        });
        match crate::rt::timeout(next, answer).await {
            Ok(answer) => answer.unwrap_or(Err(Error::Disconnected)),
            Err(_) => Err(Error::Timeout),
        }
    }
}

/// Tells the device that the program is gone, unless it ended the level before.
struct EndOnDrop<P: Protocol> {
    level: Level<P>,
    /// The level, once the device gave it
    shared: Option<Arc<Shared<P::Loss>>>,
    armed: bool,
}

impl<P: Protocol> Drop for EndOnDrop<P> {
    fn drop(&mut self) {
        let over = self.shared.as_ref().is_some_and(|level| level.is_over());
        if !self.armed || over {
            return;
        }
        let transport = &self.level.transport_cmd_tx;
        let end = self.level.speaks.lost(&self.level.path_kind);
        // it can't wait here; where it doesn't go out, the device takes the program for lost once the time is over
        let sent = end.and_then(|(path_kind, kind)| transport.try_send_forget(path_kind, kind));
        if let Err(e) = sent {
            tracing::debug!("the end of a level is not sent, its time runs out: {e}");
        }
    }
}

/// A level being taken: dropped before the answer, it ends what the device may have given.
struct Taking<P: Protocol> {
    // dropped in this order: the level is free for another one once the end of this one is on its way
    ends: EndOnDrop<P>,
    place: Place<P::Loss>,
    name: String,
    signs_itself: bool,
    connection: Option<watch::Receiver<ConnectionState>>,
    beside: Beside,
}

impl<P: Protocol> Taking<P> {
    /// The level the device gave for the request sent at `sent`, and what starts its signs of life.
    fn granted(mut self, terms: Terms, sent: StdInstant) -> (KeptLevel<P>, Option<Command>) {
        let path = self.ends.level.path_kind.clone();
        let shared = Arc::new(Shared::new(path, self.name, terms.time, sent));
        self.place.taken(shared.clone());
        self.beside.granted(terms);
        self.ends.shared = Some(shared.clone());
        let kept = KeptLevel {
            ends: self.ends,
            shared,
            terms,
            place: self.place,
            signs: Mutex::new(None),
            beside: self.beside,
        };
        if !self.signs_itself {
            return (kept, None);
        }
        let (stop, stopped) = oneshot::channel();
        *kept.signs.locked() = Some(stop);
        let level = &kept.ends.level;
        let feeder = Feeder {
            transport: level.transport_cmd_tx.downgrade(),
            path_kind: level.path_kind.clone(),
            speaks: level.speaks.clone(),
            shared: kept.shared.clone(),
            connection: self.connection,
        };
        let start = run_on_loop(move || feeder.run(sent, stopped));
        (kept, Some(start))
    }

    /// The request failed: refused, there is nothing to end.
    fn failed(mut self, e: Error) -> Error {
        if is_refusal(&e) {
            self.ends.armed = false;
        }
        e
    }
}

impl Asking {
    /// A place for the level among the ones of this program.
    fn place<W: Loss>(&mut self) -> Result<Place<W>, Error> {
        let path_kind = std::mem::replace(&mut self.path_kind, Err(Error::Disconnected))?;
        self.path_kind = Ok(path_kind.clone());
        self.transport_cmd_tx.holds.place(path_kind, &self.level)
    }

    /// The level under way, with its `place` and what is `beside` it, and the request that takes it.
    fn request<P: Protocol>(
        self,
        place: Place<P::Loss>,
        beside: Beside,
        speaks: impl Speaks<P>,
    ) -> Result<(Taking<P>, Ask), Error> {
        let path_kind = self.path_kind?;
        let speaks = speaks(&self.transport_cmd_tx.holds, &path_kind)?;
        let take = speaks.take(&path_kind, self.time, self.who)?;
        let taking = Taking {
            ends: EndOnDrop {
                level: Level {
                    transport_cmd_tx: self.transport_cmd_tx,
                    path_kind,
                    speaks,
                },
                shared: None,
                armed: true,
            },
            place,
            name: self.level,
            signs_itself: self.signs_itself,
            connection: self.connection,
            beside,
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

    /// Tells the hub of the level, where it has to know. Only a connection that is gone is an error.
    #[cfg(feature = "hub")]
    async fn tell(&mut self) -> Result<Option<Telling>, Error> {
        let Some(target) = self.tell.take() else {
            return Ok(None);
        };
        let starting = target.start();
        self.transport_cmd_tx.send_command(starting.start).await?;
        // the level is armed without the hub's help too
        _ = starting.told.await;
        Ok(Some(starting.telling))
    }

    /// Blocking variant of [Self::tell].
    #[cfg(feature = "hub")]
    fn blocking_tell(&mut self) -> Result<Option<Telling>, Error> {
        let Some(target) = self.tell.take() else {
            return Ok(None);
        };
        let starting = target.start();
        self.transport_cmd_tx
            .send_command_blocking(starting.start)?;
        _ = starting.told.blocking_recv();
        Ok(Some(starting.telling))
    }

    /// Takes the level's claim, then the level. Dropping the future ends a level the device already gave.
    pub(crate) async fn take<P: Protocol>(
        mut self,
        speaks: impl Speaks<P>,
    ) -> Result<KeptLevel<P>, Error> {
        let place = self.place()?;
        #[cfg(feature = "hub")]
        let beside = Beside {
            claim: self.claim().await?,
            told: self.tell().await?,
        };
        #[cfg(not(feature = "hub"))]
        let beside = Beside::default();
        let (taking, (path_kind, kind)) = self.request(place, beside, speaks)?;
        let transport = taking.ends.level.transport_cmd_tx.clone();
        let sent = clock::now();
        let answered = async {
            let answer = transport.send_request(path_kind, kind, None).await?;
            P::taken(&transport.answer(answer).await??)
        };
        let terms = match answered.await {
            Ok(terms) => terms,
            Err(e) => return Err(taking.failed(e)),
        };
        let (kept, signs) = taking.granted(terms, sent);
        if let Some(signs) = signs {
            transport.send_command(signs).await?;
        }
        Ok(kept)
    }

    /// Blocking variant of [Self::take].
    pub(crate) fn blocking_take<P: Protocol>(
        mut self,
        speaks: impl Speaks<P>,
    ) -> Result<KeptLevel<P>, Error> {
        let place = self.place()?;
        #[cfg(feature = "hub")]
        let beside = Beside {
            claim: self.blocking_claim()?,
            told: self.blocking_tell()?,
        };
        #[cfg(not(feature = "hub"))]
        let beside = Beside::default();
        let (taking, (path_kind, kind)) = self.request(place, beside, speaks)?;
        let transport = taking.ends.level.transport_cmd_tx.clone();
        let sent = clock::now();
        let answered = || {
            let answer = transport.send_request_blocking(path_kind, kind, None)?;
            let answer = answer.blocking_recv();
            P::taken(&answer.map_err(|_| Error::RxDispatcherNotRunning)??)
        };
        let terms = match answered() {
            Ok(terms) => terms,
            Err(e) => return Err(taking.failed(e)),
        };
        let (kept, signs) = taking.granted(terms, sent);
        if let Some(signs) = signs {
            transport.send_command_blocking(signs)?;
        }
        Ok(kept)
    }
}

/// A level this program has. Dropped, it tells the device that the program is lost.
pub(crate) struct KeptLevel<P: Protocol> {
    // dropped in this order: the end goes out before the claim is released
    ends: EndOnDrop<P>,
    place: Place<P::Loss>,
    shared: Arc<Shared<P::Loss>>,
    terms: Terms,
    signs: Mutex<Running>,
    beside: Beside,
}

impl<P: Protocol> KeptLevel<P> {
    pub(crate) fn level(&self) -> &Level<P> {
        &self.ends.level
    }

    pub(crate) fn shared(&self) -> &Arc<Shared<P::Loss>> {
        &self.shared
    }

    /// Its level for people.
    pub(crate) fn name(&self) -> &str {
        self.shared.level()
    }

    pub(crate) fn terms(&self) -> Terms {
        self.terms
    }

    /// How often the program gives a sign of life.
    pub(crate) fn sign_every(&self) -> Duration {
        sign_every(self.terms.time)
    }

    /// Whether the program has the level, as far as it knows. Sends nothing.
    pub(crate) fn check(&self) -> Result<(), Error> {
        let checked = self.shared.tell(clock::now());
        checked.map_err(|lost: LevelLost<_>| P::Loss::into_error(lost))
    }

    /// A sign of life, and what is known after it.
    pub(crate) async fn alive(&self) -> Result<(), Error> {
        if !self.shared.wants_signs() {
            return self.check();
        }
        let (level, shared) = (self.level().clone(), self.shared.clone());
        self.after_sign(level.sign_until(self.sign_every(), shared).await)
    }

    /// Blocking variant of [Self::alive].
    pub(crate) fn blocking_alive(&self) -> Result<(), Error> {
        if !self.shared.wants_signs() {
            return self.check();
        }
        let (done, answer) = oneshot::channel();
        let (level, shared, next) = (self.level().clone(), self.shared.clone(), self.sign_every());
        // on the event loop's runtime, whose timer ends the wait
        let command = run_on_loop(move || async move {
            _ = done.send(level.sign_until(next, shared).await);
        });
        self.level()
            .transport_cmd_tx
            .send_command_blocking(command)?;
        self.after_sign(answer.blocking_recv().unwrap_or(Err(Error::Disconnected)))
    }

    fn after_sign(&self, answer: Result<(), Error>) -> Result<(), Error> {
        // no answer is no loss yet: what is known decides
        self.check()?;
        match answer {
            Err(e) if P::is_kept_out(&e) => {
                tracing::debug!("a sign of life did not reach the device: {e}");
                Ok(())
            }
            Err(e) if is_refusal(&e) => Err(e),
            _ => Ok(()),
        }
    }

    /// Stops the signs of life the client gives by itself.
    pub(crate) fn stop_signs(&self) {
        *self.signs.locked() = None;
    }

    /// The program is about to end it: no sign of life goes out any more, for it would only be answered that the level
    /// is over.
    pub(crate) fn ending(self) -> Ending<P> {
        let KeptLevel {
            ends,
            place,
            shared,
            signs,
            beside,
            ..
        } = self;
        drop(signs);
        Ending {
            ends,
            place,
            shared,
            beside,
        }
    }
}

/// A level its program ends. Dropped before the device said that it is over, it ends as a dropped one does: lost.
pub(crate) struct Ending<P: Protocol> {
    // dropped in this order: the end goes out before the claim is released
    ends: EndOnDrop<P>,
    #[expect(dead_code, reason = "its drop frees the level for another one")]
    place: Place<P::Loss>,
    pub(crate) shared: Arc<Shared<P::Loss>>,
    #[expect(dead_code, reason = "its drop ends what the hub does for the level")]
    beside: Beside,
}

impl<P: Protocol> Ending<P> {
    pub(crate) fn level(&self) -> &Level<P> {
        &self.ends.level
    }

    /// The device answered the end with `answer`, as it answers a sign of life.
    ///
    /// # Errors
    ///
    /// When the level was over before, with why.
    pub(crate) fn ended(self, answer: &[u8]) -> Result<(), Error> {
        let sign = P::signed(answer)?;
        let was_over = matches!(sign, Sign::Over { .. });
        let is_known = !matches!(sign, Sign::Unclear);
        self.shared.signed(clock::now(), sign);
        let told = if was_over {
            self.shared.tell(clock::now()).map_err(P::Loss::into_error)
        } else {
            Ok(())
        };
        self.answered(is_known);
        told
    }

    /// The device answered the end: whether the level is over.
    pub(crate) fn answered(mut self, is_over: bool) {
        self.ends.armed = !is_over;
    }
}

/// How often a program with this time gives a sign of life: often enough that two in a row may be lost.
fn sign_every(time: Millis<u32>) -> Duration {
    Duration::from_millis(time.get().into()) / FEEDS_PER_TIME
}

#[cfg(test)]
mod tests;
