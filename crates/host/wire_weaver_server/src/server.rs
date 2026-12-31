//! The server: connections from a listener, each served on its own, within limits, until shutdown.

use std::future::{Future, pending, poll_fn};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use futures_util::stream::{FuturesUnordered, StreamExt};
use wire_weaver::{ConnectionId, DisconnectReason, Peer, ServerTag, WireWeaverAsyncApiBackend};
use ww_device::{Clock, DownReason, Instant, LinkConfig};

use wire_weaver::authorize::Authorize;

use crate::authorize::Authorization;
use crate::backend::Backend;
use crate::connection::{self, Connection, LocalConnection};
use crate::lifecycle::{Lifecycle, ShutdownReason, Stage};
use crate::listener::{Accept, Accepted, Listener};
use crate::mount::MountRoutes;
use crate::pump::{LocalPumps, PumpHandle, Pumps};
use crate::sync::locked;

/// How much a server and each of its connections may hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Connections served at once. At the limit the server stops accepting, so further clients wait in the
    /// listener until one leaves.
    pub connections_max: usize,
    /// Requests that run at once, across all connections. A request that would go over it is answered with
    /// `ErrorKind::Overloaded` and its handler never runs, so the client may send it again later.
    pub requests_max: usize,
    /// Shared requests (`receiver_model`, SRV-65) of one connection that run at once, side by side. Further ones
    /// wait in the connection's queue until one is done. Requests of an open stream or sink that run beside the
    /// calls (SRV-116) don't count: one of them runs at a time.
    pub calls_max: usize,
    /// Requests of one connection read and waiting for their turn. At the limit the connection stops reading, so
    /// the client's transport pushes back.
    pub pending_max: usize,
    /// Events one connection's handlers sent and the connection has not written out yet. At the limit a handler
    /// waits in its send.
    pub events_max: usize,
    /// How long requests in flight get to finish after shutdown was asked for, before every connection left is
    /// disconnected.
    pub shutdown_grace: Duration,
    /// How long a connection the server ends stays open after its disconnect message, for the client to read the
    /// reason and close first. A client that is writing when the connection closes under it sees a transport
    /// error instead of the reason.
    pub disconnect_linger: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            connections_max: 64,
            requests_max: 256,
            calls_max: 16,
            pending_max: 32,
            events_max: 64,
            shutdown_grace: Duration::from_secs(5),
            disconnect_linger: Duration::from_millis(200),
        }
    }
}

/// Makes the backend of each connection, once its link is up.
///
/// A closure `Fn(&Connection) -> B` is one, for backends whose medium is `()`; [Local] wraps a closure
/// `Fn(&LocalConnection) -> B` for backends whose streams are not `Send`. A server with a medium type of its own
/// implements the trait and says which medium a connection is.
pub trait MakeBackend {
    /// The generated server, with the state of one connection.
    type Backend: Backend;

    /// The connection's pump handle: [Pumps] keep the connection `Send`, [LocalPumps] take streams that are not
    /// `Send` and make the connection `!Send` (SRV-73).
    type Pumps: PumpHandle;

    /// The backend of `connection`.
    fn make(&self, connection: &Connection<Self::Pumps>) -> Self::Backend;

    /// What handlers of `connection` see as `cx.medium()`.
    fn medium(
        &self,
        connection: &Connection<Self::Pumps>,
    ) -> <Self::Backend as WireWeaverAsyncApiBackend>::Medium;
}

impl<F, B> MakeBackend for F
where
    F: Fn(&Connection) -> B,
    B: Backend<Medium = ()>,
{
    type Backend = B;
    type Pumps = Pumps;

    fn make(&self, connection: &Connection) -> B {
        self(connection)
    }

    fn medium(&self, _connection: &Connection) {}
}

/// A closure `Fn(&LocalConnection) -> B` as the [MakeBackend] of connections with [LocalPumps]: for backends whose
/// stream items come from streams that are not `Send`, such as a local trait made with `local_trait_send = false`
/// (SRV-73). The connections' futures are not `Send`: run them in [Server::serve] on a single-threaded executor, or
/// spawn the ones [Server::accepting] hands out as local tasks.
///
/// ```ignore
/// server.serve(link, listener, Local(|c: &LocalConnection| CounterServer::new(counter.clone(), c)), shutdown)
/// ```
pub struct Local<F>(pub F);

impl<F, B> MakeBackend for Local<F>
where
    F: Fn(&LocalConnection) -> B,
    B: Backend<Medium = ()>,
{
    type Backend = B;
    type Pumps = LocalPumps;

    fn make(&self, connection: &LocalConnection) -> B {
        (self.0)(connection)
    }

    fn medium(&self, _connection: &LocalConnection) {}
}

/// Whether a connection's peer is a mount forwarder whose word on who sent a request on is taken (SRV-79).
type TrustForwarder = dyn Fn(&Peer) -> bool + Send + Sync;

/// Told that a connection ended and why.
type OnEnd = dyn Fn(ConnectionId, DownReason) + Send + Sync;

/// What a server's connections check and tag their requests with: the [Authorize] hook, global paths into mount
/// slots, the forwarders it trusts, the server's tag.
#[derive(Clone, Default)]
pub(crate) struct Checks {
    pub authorization: Option<Arc<Authorization>>,
    pub routes: Option<MountRoutes>,
    forwarders: Option<Arc<TrustForwarder>>,
    on_end: Option<Arc<OnEnd>>,
    /// The host's tag of the server, on every request's context (SRV-100).
    pub server: ServerTag,
}

impl Checks {
    /// Whether this server takes `peer`'s word on who it sent a request on for.
    pub fn trusts_forwarder(&self, peer: &Peer) -> bool {
        self.forwarders.as_ref().is_some_and(|trust| trust(peer))
    }

    /// Connection `id` ended for `why`.
    pub fn ended(&self, id: ConnectionId, why: DownReason) {
        if let Some(tell) = &self.on_end {
            tell(id, why);
        }
    }
}

/// A host server: see the [crate docs](crate).
pub struct Server<C> {
    clock: C,
    limits: Limits,
    checks: Checks,
}

impl<C: Clock + Clone> Server<C> {
    /// A server with the default [Limits], its timers on `clock`.
    pub fn new(clock: C) -> Self {
        Server {
            clock,
            limits: Limits::default(),
            checks: Checks::default(),
        }
    }

    /// The same server asking `hook` before every request (SRV-46): a request it denies is answered
    /// `ErrorKind::Denied` and no handler runs. `api` is the served API's model (`ww_self`, e.g. decoded from the
    /// generated `WW_SELF_BYTES`): with it the hook sees where a global path leads and the metadata of the items on
    /// the way ([Resource](crate::Resource)), and reads what a request carries when the model is prepared
    /// (`Resource::payload_text`). Without a hook every request runs.
    #[must_use]
    pub fn authorize(
        mut self,
        hook: impl Authorize + Send + Sync + 'static,
        api: Option<Arc<ww_self::ApiBundleOwned>>,
    ) -> Self {
        self.checks.authorization = Some(Arc::new(Authorization::new(hook, api)));
        self
    }

    /// The same server with mount slots (SRV-78): a request whose global trait path reaches into a mounted API goes
    /// on with the front's absolute path into its slot, before the [authorize](Self::authorize) hook sees it, and
    /// the generated dispatch routes it to the slot's handler.
    #[must_use]
    pub fn mounts(mut self, routes: MountRoutes) -> Self {
        self.checks.routes = Some(routes);
        self
    }

    /// The same server taking the word of the peers `trust` admits on who a request is from (SRV-79): a mount
    /// forwarder (`mount::Forwarder` of another server) names the client it sends each request on for, and the
    /// handlers and the [authorize](Self::authorize) hook see that client as `cx.call().peer`, with
    /// `forwarded` set. `trust` is asked once per connection, with the peer its transport saw. Without it, or for a
    /// peer it refuses, the name is ignored: the request is the connection's own.
    ///
    /// Trust only a peer that is the forwarder: a peer trusted here may say any request is anyone's. On a local
    /// socket, the forwarder's user (`Peer::Unix { uid, .. }`) is the usual choice.
    #[must_use]
    pub fn trust_forwarders(
        mut self,
        trust: impl Fn(&Peer) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.checks.forwarders = Some(Arc::new(trust));
        self
    }

    /// The same server tagging every call it serves with `tag` (SRV-100): handlers and the
    /// [authorize](Self::authorize) hook read it as `cx.call().server`, and a [MakeBackend] as
    /// [Connection::server]. A host that serves one API on several listeners, each by a server of its own, tells
    /// them apart by it: a person's socket and an agent's, for one. The tag is the host's word, never the client's.
    #[must_use]
    pub fn tag(mut self, tag: ServerTag) -> Self {
        self.checks.server = tag;
        self
    }

    /// The same server telling `tell` why each connection ended (SRV-120), for the host's log: the client went or
    /// disconnected, was silent for too long, or this side shut down. Called once per connection, also for one that
    /// never got through link setup; not for one whose future was dropped.
    #[must_use]
    pub fn on_end(
        mut self,
        tell: impl Fn(ConnectionId, DownReason) + Send + Sync + 'static,
    ) -> Self {
        self.checks.on_end = Some(Arc::new(tell));
        self
    }

    /// The same server with other limits.
    #[must_use]
    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Serve the connections of `listener` until `shutdown` completes, or the listener ends, and the connections are
    /// done.
    ///
    /// Every connection goes through link setup as `link` describes the API, then `make` gives it a backend. The
    /// connections run inside this future, so it needs no spawner and takes backends that are not `Send`; it is
    /// `Send` itself when its parts are.
    ///
    /// When `shutdown` completes the server stops accepting; each connection answers the requests it has and
    /// disconnects, and what is left after [Limits::shutdown_grace] is disconnected as it is. Clients are told the
    /// reason `shutdown` completes with ([ShutdownReason]): `()` is `DisconnectReason::Shutdown`.
    ///
    /// # Errors
    ///
    /// The listener's error, when accepting fails: the connections are dropped with the future.
    pub async fn serve<L: Listener, M: MakeBackend>(
        &self,
        link: LinkConfig<'_>,
        listener: L,
        make: M,
        shutdown: impl Future<Output: ShutdownReason>,
    ) -> Result<(), L::Error> {
        let life = Lifecycle::new();
        let mut gate = Gate::new(self.clock.clone(), self.limits, listener, shutdown);
        let mut running = FuturesUnordered::new();
        while let Some((accepted, id)) = gate.next(&life, &mut running).await? {
            running.push(connection::run(
                link.clone(),
                accepted.tx,
                accepted.rx,
                self.clock.clone(),
                id,
                accepted.peer,
                &make,
                self.limits,
                &life,
                self.checks.clone(),
            ));
        }
        Ok(())
    }

    /// The same server with its connections handed out one by one, for the program to run as tasks of its own:
    /// on a multi-threaded runtime they then run on all its threads.
    ///
    /// ```ignore
    /// let mut accepting = server.accepting(link, listener, make, shutdown);
    /// while let Some(connection) = accepting.next().await? {
    ///     tokio::spawn(connection);
    /// }
    /// ```
    ///
    /// Limits and shutdown work as in [serve](Self::serve): [Accepting::next] gives no connection while
    /// [Limits::connections_max] of them run, and returns `None` once shutdown was asked for and every connection
    /// ended.
    pub fn accepting<L: Listener, M: MakeBackend, S: Future<Output: ShutdownReason>>(
        &self,
        link: LinkConfig<'static>,
        listener: L,
        make: M,
        shutdown: S,
    ) -> Accepting<C, L, M, S> {
        Accepting {
            link,
            gate: Gate::new(self.clock.clone(), self.limits, listener, shutdown),
            make: Arc::new(make),
            life: Arc::new(Lifecycle::new()),
            running: Arc::new(Running::default()),
            checks: self.checks.clone(),
        }
    }
}

/// A server whose connections the program runs itself, see [Server::accepting].
pub struct Accepting<C, L, M, S> {
    link: LinkConfig<'static>,
    gate: Gate<C, L, S>,
    make: Arc<M>,
    life: Arc<Lifecycle>,
    running: Arc<Running>,
    checks: Checks,
}

impl<C, L, M, S> Accepting<C, L, M, S>
where
    C: Clock + Clone + 'static,
    L: Listener<Tx: 'static, Rx: 'static>,
    M: MakeBackend + 'static,
    S: Future<Output: ShutdownReason>,
{
    /// The next connection, to be run to its end: spawn it, or poll it with the others. `None` after shutdown or
    /// the listener's end, once every connection handed out has ended or was dropped.
    ///
    /// The connection is `Send` when the clock, the listener's message halves and the backend are.
    ///
    /// # Errors
    ///
    /// The listener's error, when accepting fails. Connections already handed out go on.
    pub async fn next(
        &mut self,
    ) -> Result<Option<impl Future<Output = ()> + 'static + use<C, L, M, S>>, L::Error> {
        let Some((accepted, id)) = self.gate.next(&self.life, &mut self.running).await? else {
            return Ok(None);
        };
        self.running.count.fetch_add(1, Ordering::AcqRel);
        // counted down when the connection ends, also when it is dropped unfinished
        let ended = Ended(self.running.clone());
        let connection = connection::run(
            self.link.clone(),
            accepted.tx,
            accepted.rx,
            self.gate.clock.clone(),
            id,
            accepted.peer,
            self.make.clone(),
            self.gate.limits,
            self.life.clone(),
            self.checks.clone(),
        );
        Ok(Some(async move {
            connection.await;
            drop(ended);
        }))
    }
}

/// What both ways of running connections share: when to accept, shutdown and its grace time.
struct Gate<C, L, S> {
    clock: C,
    limits: Limits,
    listener: L,
    shutdown: Pin<Box<S>>,
    /// Set once shutdown was asked for.
    grace_until: Option<Instant>,
    /// The listener said no more connections come.
    listener_ended: bool,
}

/// The id of the next connection any server of this process accepts (SRV-100): one counter, so that two servers of
/// a host never give the same id, whose per-connection state (a client's sessions, its label) is then kept by it
/// without asking which server it came through. Ids start at 1: [ConnectionId::LOCAL] is the calls in the process.
static NEXT_CONNECTION: AtomicU32 = AtomicU32::new(1);

/// A new connection's id: unique in the process until the counter wraps after 2^32 connections, never
/// [ConnectionId::LOCAL].
fn next_connection_id() -> ConnectionId {
    loop {
        let id = NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed);
        if id != ConnectionId::LOCAL.0 {
            return ConnectionId(id);
        }
    }
}

/// The connections that run, as the gate sees them.
trait Connections {
    /// How many run now.
    fn len(&self) -> usize;

    /// Ready when one ended since the last call; the task is woken for the next.
    fn poll_closed(&mut self, cx: &mut Context<'_>) -> Poll<()>;
}

impl<C: Clock, L: Listener, S: Future<Output: ShutdownReason>> Gate<C, L, S> {
    fn new(clock: C, limits: Limits, listener: L, shutdown: S) -> Self {
        Gate {
            clock,
            limits,
            listener,
            shutdown: Box::pin(shutdown),
            grace_until: None,
            listener_ended: false,
        }
    }

    /// The next accepted connection with its id; `None` once shutdown was asked for or the listener ended, and no
    /// connection runs.
    async fn next(
        &mut self,
        life: &Lifecycle,
        connections: &mut impl Connections,
    ) -> Result<Option<(Accepted<L::Tx, L::Rx>, ConnectionId)>, L::Error> {
        loop {
            if (self.grace_until.is_some() || self.listener_ended) && connections.len() == 0 {
                return Ok(None);
            }
            match self.wait(life.stage() == Stage::Drain, connections).await {
                Next::Accepted(accepted) => {
                    let Some(accepted) = accepted? else {
                        self.listener_ended = true;
                        continue;
                    };
                    return Ok(Some((accepted, next_connection_id())));
                }
                Next::Closed => {}
                Next::Shutdown(reason) => {
                    self.grace_until = Some(self.clock.now() + self.limits.shutdown_grace);
                    life.shut_down(reason);
                }
                Next::GraceOver => life.set(Stage::Abort),
            }
        }
    }

    /// Wait for what the gate acts on next. `grace_runs`: shutdown was asked for and the grace time is not over.
    async fn wait(
        &mut self,
        grace_runs: bool,
        connections: &mut impl Connections,
    ) -> Next<Accept<L::Tx, L::Rx, L::Error>> {
        let accepting = self.grace_until.is_none()
            && !self.listener_ended
            && connections.len() < self.limits.connections_max;
        let grace_until = self.grace_until;
        let mut accept = pin!(self.listener.accept());
        let clock = &self.clock;
        let shutdown = &mut self.shutdown;
        let mut grace = pin!(async {
            match grace_until {
                Some(at) => clock.wait_until(at).await,
                None => pending().await,
            }
        });
        poll_fn(|cx| {
            if grace_until.is_none()
                && let Poll::Ready(reason) = shutdown.as_mut().poll(cx)
            {
                return Poll::Ready(Next::Shutdown(reason.disconnect_reason()));
            }
            if connections.poll_closed(cx).is_ready() {
                return Poll::Ready(Next::Closed);
            }
            if accepting && let Poll::Ready(accepted) = accept.as_mut().poll(cx) {
                return Poll::Ready(Next::Accepted(accepted));
            }
            if grace_runs && grace.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Next::GraceOver);
            }
            Poll::Pending
        })
        .await
    }
}

/// What a [Gate] acts on next.
enum Next<A> {
    Accepted(A),
    /// A connection ended.
    Closed,
    /// Shutdown was asked for, with what clients are told.
    Shutdown(DisconnectReason),
    /// The grace time after shutdown is over.
    GraceOver,
}

/// Connections polled inside the server's future.
impl<F: Future<Output = ()>> Connections for FuturesUnordered<F> {
    fn len(&self) -> usize {
        FuturesUnordered::len(self)
    }

    fn poll_closed(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        match self.poll_next_unpin(cx) {
            Poll::Ready(Some(())) => Poll::Ready(()),
            // none runs, or none ended
            Poll::Ready(None) | Poll::Pending => Poll::Pending,
        }
    }
}

/// How many connections handed out by [Accepting] run, and who to wake when one ends.
#[derive(Default)]
struct Running {
    count: AtomicUsize,
    /// Ended and not yet reported by `poll_closed`.
    ended: AtomicUsize,
    server: Mutex<Option<Waker>>,
}

/// Counts a handed-out connection down when dropped.
struct Ended(Arc<Running>);

impl Drop for Ended {
    fn drop(&mut self) {
        self.0.count.fetch_sub(1, Ordering::AcqRel);
        self.0.ended.fetch_add(1, Ordering::AcqRel);
        let waker = locked(&self.0.server).take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl Connections for Arc<Running> {
    fn len(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }

    fn poll_closed(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        // the waker first: a connection that ends after the check below finds it
        *locked(&self.server) = Some(cx.waker().clone());
        if self.ended.swap(0, Ordering::AcqRel) > 0 {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}
