//! One connection: link setup, a backend of its own, requests in order, until the link goes down.

use std::collections::VecDeque;
use std::future::{Future, pending, poll_fn};
use std::ops::Deref;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::Duration;

use futures_util::future::{AbortHandle, AbortRegistration, Abortable, Either, select};
use futures_util::stream::{FuturesUnordered, StreamExt};
use wire_weaver::authorize::{Denied, Verdict};
use wire_weaver::grow::GrowBuffer;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, Error as ShrinkWrapError};
use wire_weaver::ww_version::WireVersion;
use wire_weaver::{CallContext, ConnectionId, EventWriter, Peer, Principal, Priority, ServerTag};
use ww_client_server::forwarded::ForwardedPeer;
use ww_client_server::{ErrorKind, Request, RequestContext, RequestKind, err_seq};
use ww_device::link::{Phase, Received, Transmit};
use ww_device::{
    Clock, DeviceLink, DownReason, Instant, LinkConfig, LinkEvent, MessageRx, MessageTx, PeerMeta,
    PeerVersion, SendError,
};

use crate::authorize::{Admitted, Authorization, OtherApi};
use crate::backend::Backend;
use crate::lifecycle::{Lifecycle, Running, Stage, Watch};
use crate::mount::MountRoutes;
use crate::outbox::{Outbox, OutboxSink};
use crate::pump::{PumpSetOps, Pumps};
use crate::server::{Checks, Limits, MakeBackend};

/// A connection whose link is up, as its backend's factory sees it.
///
/// `P` is its pump handle: [Pumps] for `Send` streams, [LocalPumps](crate::LocalPumps) for streams that are not
/// (SRV-73), as the [MakeBackend] picks.
#[derive(Clone, Debug)]
pub struct Connection<P = Pumps> {
    /// Tells the connections of the process apart, across its servers (SRV-100); never
    /// [ConnectionId::LOCAL].
    pub id: ConnectionId,
    /// Who connected, as the transport saw it.
    pub peer: Peer,
    /// The tag the host gave the server that accepted it ([Server::tag](crate::Server::tag)), [ServerTag::NONE]
    /// without one.
    pub server: ServerTag,
    /// What the client says about itself (program, user, host, version): a label for logs, nothing to decide on.
    pub client: PeerMeta,
    /// The API version the client was built against, to see version skew; `None` if it sent none.
    pub client_version: Option<PeerVersion>,
    /// The longest message either side takes on this connection, agreed in link setup.
    pub message_len_max: usize,
    /// The connection's pumps: a backend keeps a clone, so that its stream open handlers can add theirs.
    pub pumps: P,
}

/// A connection whose streams need not be `Send`, see [Local](crate::Local).
pub type LocalConnection = Connection<crate::LocalPumps>;

impl<P> Connection<P> {
    /// Who asks on this connection, as handlers read it from `cx.call()`: the peer, the connection id and the
    /// server's tag. Each request adds its own `seq` and priority.
    pub fn origin(&self) -> CallContext {
        CallContext::new(0)
            .with_peer(self.peer)
            .with_connection(self.id)
            .with_server(self.server)
    }
}

/// Buffers a connection keeps for its next requests: a request takes two. More are used while more requests run and
/// freed afterwards.
const POOL_BUFFERS_MAX: usize = 4;

/// Bytes a request gets longer by at most when its global path becomes an absolute one: the ids of the deepest path
/// a server answers (16 of at most 6 bytes), their number, the longest `seq` and the tag of the slot's API.
const REROUTE_ADDED_MAX: usize = 128;

/// What a loopback reply has before its data.
const LOOPBACK_HEAD_LEN: usize = 8;

/// What became of a request.
struct Done {
    request: Vec<u8>,
    scratch: GrowBuffer,
    events: GrowBuffer,
    /// Where the reply is in `scratch`; `None` when the dispatcher could not even write an error.
    reply: Option<(usize, usize)>,
}

/// What the work a connection waited on came to.
enum Finished {
    /// A request ran.
    Answer(Done),
    /// A request was dropped before it finished: its deadline ran out or the client cancelled it (SRV-47).
    Dropped(Dropped),
    /// The backend has something to do on its own.
    Woke,
    /// The backend did it; the event buffer comes back.
    Polled(GrowBuffer),
}

/// A request dropped before its handler finished, with what its answer needs.
struct Dropped {
    seq: u32,
    priority: Priority,
    why: Why,
}

/// Why a request is answered without its handler's answer (SRV-12, SRV-47).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Why {
    /// The server's cap on requests across connections.
    Overloaded,
    /// The request's deadline ran out, queued or running.
    Deadline,
    /// The client sent a `Cancel` for it.
    Cancelled,
    /// The server's [Authorize](crate::Authorize) hook denied it (SRV-46), with the reason it gave (SRV-94).
    Denied(Denied),
    /// It goes into a mount slot and was built for another API than the one there (SRV-129).
    OtherApi,
}

impl Why {
    fn error(&self) -> ww_client_server::Error<'_> {
        match self {
            Why::Overloaded => ww_client_server::Error::overloaded(),
            Why::Deadline => {
                ww_client_server::Error::new(err_seq::REQUEST_DEADLINE, ErrorKind::DeadlineExceeded)
            }
            Why::Cancelled => {
                ww_client_server::Error::new(err_seq::REQUEST_CANCELLED, ErrorKind::Cancelled)
            }
            Why::Denied(denied) => ww_client_server::Error::new(
                err_seq::REQUEST_DENIED,
                ErrorKind::Denied {
                    reason: denied.reason(),
                },
            ),
            Why::OtherApi => {
                ww_client_server::Error::new(err_seq::mount::CHANGED, ErrorKind::MountChanged)
            }
        }
    }
}

/// A request read and not started yet, with the terms its context sets (SRV-47).
struct Queued {
    request: Vec<u8>,
    /// 0 when the client expects no answer, or the request is unreadable (the dispatcher answers it).
    seq: u32,
    /// When the request's deadline runs out on this server's clock.
    deadline: Option<Instant>,
    /// The caller's trace, for the handler's `CallContext`.
    trace: Option<wire_weaver::TraceContext>,
    /// Who a trusted mount forwarder sent the request on for (SRV-79).
    forwarded: Option<Peer>,
    /// Who a trusted mount forwarder's hook ran the request for (SRV-95).
    principal: Option<Principal>,
    /// How it runs, as its backend says.
    turn: Turn,
}

/// How a request runs among the others of its connection.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Turn {
    /// Alone, once everything before it is done; it holds everything after it (D4).
    Alone,
    /// A shared call or read: side by side with the others (SRV-65).
    Shared,
    /// A word about an open stream or credit sink: beside the shared ones, one at a time (SRV-116).
    Beside,
}

impl Turn {
    /// How `B` runs `request`.
    fn of<B: Backend>(request: &[u8]) -> Turn {
        if B::is_shared(request) {
            Turn::Shared
        } else if B::runs_beside(request) {
            Turn::Beside
        } else {
            Turn::Alone
        }
    }
}

/// Where in `pending` the request to start next is, by the turns of the queued ones in the order they came, `None`
/// while there is none. A shared request without `room` is passed over by the ones that run beside it; one that
/// runs alone holds all that came after it.
fn next_to_start(turns: impl Iterator<Item = Turn>, room: bool) -> Option<usize> {
    turns
        .take_while(|turn| *turn != Turn::Alone)
        .position(|turn| room || turn == Turn::Beside)
}

impl Queued {
    /// Read the head and the context of `request`; one that can't be read is queued as it is, for the dispatcher
    /// to answer. `forwarder`: the connection is a mount forwarder this server trusts, whose word on who sent the
    /// request on is taken (SRV-79).
    fn read(request: &[u8], now: Instant, forwarder: bool) -> Result<Queued, u32> {
        let mut queued = Queued {
            request: request.to_vec(),
            seq: 0,
            deadline: None,
            trace: None,
            forwarded: None,
            principal: None,
            turn: Turn::Alone,
        };
        let Ok(head) = Request::from_ww_bytes(request) else {
            return Ok(queued);
        };
        if let RequestKind::Cancel { seq } = head.kind {
            return Err(seq.0);
        }
        queued.seq = head.seq.0;
        let Some(context) = head.context else {
            return Ok(queued);
        };
        let context = context.read();
        if let Ok(context) = &context {
            queued.trace = context.trace;
            queued.deadline = context
                .deadline
                .map(|left| now + Duration::from_millis(left.get().0.into()));
        }
        queued.forwarded = forwarded_for(context.as_ref().ok(), forwarder);
        queued.principal = forwarded_principal(context.as_ref().ok(), forwarder);
        Ok(queued)
    }

    /// The handler's `CallContext`: the connection's `origin` with the request's trace and what is left of its
    /// deadline at `now`. The generated entry adds `seq` and the priority.
    fn call(&self, origin: &CallContext, now: Instant) -> CallContext {
        let mut call = *origin;
        if let Some(peer) = self.forwarded {
            call = call.forwarded_for(peer);
        }
        call.principal = self.principal;
        call.trace = self.trace;
        call.deadline = self.deadline.map(|at| {
            let left = at.saturating_duration_since(now).as_millis();
            ww_client_server::ww_si::Millis::new(u32::try_from(left).unwrap_or(u32::MAX))
        });
        call
    }
}

/// Who a request with a context is from, when not the connection's own peer (SRV-79): the client a trusted
/// forwarder names; `context` is `None` when it doesn't read. A connection that isn't a trusted forwarder speaks
/// for itself, whatever it says.
fn forwarded_for(context: Option<&RequestContext>, forwarder: bool) -> Option<Peer> {
    if !forwarder {
        return None;
    }
    match context {
        Some(context) => context.forwarded_for.map(ForwardedPeer::to_peer),
        // a forwarder's request whose context doesn't read may be anyone's: never the forwarder's own
        None => Some(Peer::Unknown),
    }
}

/// Where in `scratch` the error answer to `seq` for `why` is, as `client_model` reads it, at most `len_max` bytes. A
/// refusal whose reason makes it longer goes without the reason (SRV-94): the client still learns it was denied.
fn error_reply(
    scratch: &mut [u8],
    seq: u32,
    why: &Why,
    client_model: Option<WireVersion>,
    len_max: usize,
) -> Option<std::ops::Range<usize>> {
    let encode = |scratch: &mut [u8], why: &Why| {
        let mut error = why.error();
        error.kind = error.kind.for_client(client_model);
        let reply = ww_client_server::util::ser_err_event(scratch, seq, error).ok()?;
        let (at, len) = (reply.as_ptr().addr(), reply.len());
        let start = at - scratch.as_ptr().addr();
        (len <= len_max).then_some(start..start + len)
    };
    encode(scratch, why).or_else(|| match why {
        Why::Denied(denied) if denied.reason().is_some() => {
            encode(scratch, &Why::Denied(Denied::new()))
        }
        _ => None,
    })
}

/// Who a trusted forwarder's hook ran a request for (SRV-95); `None` from any other connection, whatever it says,
/// and for a context that doesn't read.
fn forwarded_principal(context: Option<&RequestContext>, forwarder: bool) -> Option<Principal> {
    if !forwarder {
        return None;
    }
    context?.principal.map(Principal::from)
}

enum Step {
    Done(Finished),
    /// A queued request's deadline ran out.
    Expired,
    Events,
    /// A message came; false when reading failed.
    Message(bool),
    Timeout,
    /// A pump's open batch got old enough to send: the next wait polls the pumps at the new time.
    PumpDue,
    Stage(Stage),
}

/// What the connection's loop does after a step.
#[derive(PartialEq, Eq)]
enum Flow {
    Continue,
    /// Link setup finished.
    Up,
    /// The work the step was given is done.
    Finished,
    /// The connection is over.
    End,
}

struct Conn<'a, Tx, Rx, C, S> {
    link: DeviceLink<'a>,
    tx: Tx,
    rx: Rx,
    clock: C,
    /// Link messages are built here.
    link_scratch: GrowBuffer,
    /// Requests read and not started yet, oldest first.
    pending: VecDeque<Queued>,
    /// How the connection's backend runs a request.
    turn_of: fn(&[u8]) -> Turn,
    /// The requests that run, by seq, to cancel them (SRV-47); those without a seq can't be named.
    running: Vec<(u32, AbortHandle)>,
    /// The `ww_client_server` wire version of the client, from link setup: which error kinds it reads.
    client_model: Option<WireVersion>,
    outbox: &'a Outbox,
    pumps: &'a S,
    /// Pump items are serialized here.
    pump_buffer: GrowBuffer,
    /// Replies and events are built in these; a request takes two, its answer gives them back, at most
    /// [POOL_BUFFERS_MAX] of them.
    buffers: Vec<GrowBuffer>,
    /// The longest each of `buffers` gets: the medium's message limit.
    buffer_len_max: usize,
    limits: Limits,
    life: &'a Lifecycle,
    /// Wakes this connection when the server's stage changes.
    watch: Watch<'a>,
    /// The server's stage as this connection last saw it.
    stage: Stage,
    /// The server's hook, global paths into mount slots (SRV-78) and trusted forwarders.
    checks: Checks,
    /// The connection's peer is a mount forwarder this server trusts (SRV-79).
    forwarder: bool,
    /// A request rerouted into a mount slot is written here.
    rerouted: GrowBuffer,
    /// Cancels of requests the connection doesn't hold (answered, or sent on by the backend), for the backend's
    /// next turn ([Backend::cancel]).
    cancels: Vec<u32>,
    /// [MessageRx::received] when it was last looked at.
    received: u64,
    /// Why the link went down.
    down: Option<DownReason>,
}

/// No request runs.
const IDLE: Option<Pin<&mut std::future::Pending<Finished>>> = None;

impl<Tx: MessageTx, Rx: MessageRx, C: Clock, S: PumpSetOps> Conn<'_, Tx, Rx, C, S> {
    /// Wait for the next thing to do and do it. `work` is the request that runs, if one does.
    async fn step<W: Future<Output = Finished>>(&mut self, work: Option<Pin<&mut W>>) -> Flow {
        let step = self.wait(work).await;
        self.handle(step).await
    }

    async fn wait<W: Future<Output = Finished>>(&mut self, mut work: Option<Pin<&mut W>>) -> Step {
        let deadline = self.link.poll_timeout();
        let clock = &self.clock;
        // a server that shuts down takes no new requests; a full queue pushes back on the client
        let read = self.stage == Stage::Run && self.pending.len() < self.limits.pending_max;
        let mut message = pin!(self.rx.wait_message());
        let mut timer = pin!(async {
            match deadline {
                Some(at) => clock.wait_until(at).await,
                None => pending().await,
            }
        });
        let expires = self
            .pending
            .iter()
            .filter_map(|queued| queued.deadline)
            .min();
        let mut expiry = pin!(async {
            match expires {
                Some(at) => clock.wait_until(at).await,
                None => pending().await,
            }
        });
        let (outbox, known, pumps) = (self.outbox, self.stage, self.pumps);
        let watch = &mut self.watch;
        let pump_buffer = &mut self.pump_buffer;
        // when a pump's open batch is due without another item, and the timer of that time
        let mut pump_wake = None;
        let mut pump_timer = pin!(None);
        poll_fn(|cx| {
            let stage = watch.stage(cx);
            if stage > known {
                return Poll::Ready(Step::Stage(stage));
            }
            if let Some(work) = work.as_mut()
                && let Poll::Ready(done) = work.as_mut().poll(cx)
            {
                return Poll::Ready(Step::Done(done));
            }
            let pumped = pumps.poll_into(cx, outbox, pump_buffer, clock.now());
            if pumped.queued || !outbox.is_empty() {
                return Poll::Ready(Step::Events);
            }
            if pumped.wake != pump_wake {
                pump_wake = pumped.wake;
                pump_timer.set(pumped.wake.map(|at| clock.wait_until(at)));
            }
            if let Some(due) = pump_timer.as_mut().as_pin_mut()
                && due.poll(cx).is_ready()
            {
                return Poll::Ready(Step::PumpDue);
            }
            if read && let Poll::Ready(r) = message.as_mut().poll(cx) {
                return Poll::Ready(Step::Message(r.is_ok()));
            }
            if timer.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Step::Timeout);
            }
            if expiry.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Step::Expired);
            }
            Poll::Pending
        })
        .await
    }

    async fn handle(&mut self, step: Step) -> Flow {
        let now = self.clock.now();
        // a part of a long message is a sign of life too (SRV-120), noted at the latest with the next ping
        let received = self.rx.received();
        if received != self.received {
            self.received = received;
            self.link.on_bytes(now);
        }
        let mut flow = Flow::Continue;
        match step {
            Step::Done(finished) => {
                match finished {
                    Finished::Answer(done) => {
                        self.forget(Request::peek_seq(&done.request).unwrap_or(0));
                        self.answer(done).await;
                    }
                    Finished::Dropped(dropped) => {
                        self.forget(dropped.seq);
                        self.answer_error(dropped.seq, dropped.priority, &dropped.why)
                            .await;
                    }
                    Finished::Woke => {}
                    Finished::Polled(events) => {
                        self.send_events().await;
                        self.give_back(events);
                    }
                }
                // what the request or the backend's turn added starts after its answer
                self.pumps.start_added();
                flow = Flow::Finished;
            }
            Step::Events => self.send_events().await,
            Step::Expired => self.expire(now).await,
            Step::Message(false) => self.link.on_transport_down(),
            Step::Message(true) => self.on_message(now).await,
            Step::Timeout => self.link.handle_timeout(now),
            Step::PumpDue => {}
            Step::Stage(stage) => {
                self.stage = stage;
                if stage == Stage::Abort {
                    self.disconnect().await;
                    return Flow::End;
                }
            }
        }
        self.drain_transmit().await;
        match self.link.poll_event() {
            Some(LinkEvent::Up) => Flow::Up,
            Some(LinkEvent::Down(why)) => {
                self.down = Some(why);
                Flow::End
            }
            None if self.link.phase() == Phase::Down => Flow::End,
            None => flow,
        }
    }

    /// Take in the message the medium has: a request joins the queue, a link message is acted on.
    async fn on_message(&mut self, now: ww_device::Instant) {
        let (mut loopback, mut cancel) = (None, None);
        if let Some((_, kind, message)) = self.rx.message() {
            match self.link.handle_message(now, kind, message) {
                Some(Received::Data(request)) => match Queued::read(
                    reroute(self.checks.routes.as_ref(), request, &mut self.rerouted),
                    now,
                    self.forwarder,
                ) {
                    Ok(mut queued) => {
                        queued.turn = (self.turn_of)(&queued.request);
                        self.pending.push_back(queued);
                    }
                    Err(seq) => cancel = Some(seq),
                },
                Some(Received::Loopback { repeat, seq, data }) => {
                    loopback = Some((repeat, seq, data.to_vec()));
                }
                None => {}
            }
        }
        self.rx.consume();
        // pings come on a quiet link too, so what a long message left is given back there
        self.idle_buffers();
        if let Some((repeat, seq, data)) = loopback {
            self.loopback(repeat, seq, &data).await;
        }
        if let Some(seq) = cancel {
            self.cancel(seq).await;
        }
    }

    /// The client's `Cancel` of request `seq` (SRV-47): a queued one is answered `Cancelled` here, a running one
    /// is dropped and answered when its future ends. One that finished already, or that never was, is not
    /// answered again.
    async fn cancel(&mut self, seq: u32) {
        if seq == 0 {
            return;
        }
        if let Some(at) = self.pending.iter().position(|queued| queued.seq == seq) {
            let queued = self.pending.remove(at).expect("found above");
            let priority = Request::peek_priority(&queued.request).unwrap_or_default();
            self.answer_error(seq, priority, &Why::Cancelled).await;
        } else if let Some((_, handle)) = self.running.iter().find(|(s, _)| *s == seq) {
            handle.abort();
        } else if self.cancels.len() < self.limits.pending_max {
            // the backend may hold it: a mount forwarder sent it on (SRV-78)
            self.cancels.push(seq);
        }
    }

    /// Answer the queued requests whose deadline ran out by `now` with `DeadlineExceeded`; their handlers never ran.
    async fn expire(&mut self, now: Instant) {
        while let Some(at) = self
            .pending
            .iter()
            .position(|queued| queued.deadline.is_some_and(|deadline| deadline <= now))
        {
            let queued = self.pending.remove(at).expect("found above");
            let priority = Request::peek_priority(&queued.request).unwrap_or_default();
            self.answer_error(queued.seq, priority, &Why::Deadline)
                .await;
        }
    }

    /// Register a request that starts as running, so a `Cancel` can drop it; `None` for one without a seq.
    fn track(&mut self, seq: u32) -> Option<AbortRegistration> {
        if seq == 0 {
            return None;
        }
        let (handle, registration) = AbortHandle::new_pair();
        self.running.push((seq, handle));
        Some(registration)
    }

    /// A request that ran is no longer cancelled by its seq.
    fn forget(&mut self, seq: u32) {
        if seq != 0
            && let Some(at) = self.running.iter().position(|(s, _)| *s == seq)
        {
            self.running.swap_remove(at);
        }
    }

    /// Send a data message of `priority`; an error is left to the caller, a failed write takes the link down.
    async fn send(&mut self, priority: Priority, message: &[u8]) -> Result<(), SendError> {
        self.link.check_send(message.len())?;
        if self
            .tx
            .write_message(DeviceLink::data_kind(), priority, message)
            .await
            .is_err()
        {
            self.link.on_transport_down();
            return Err(SendError::Transport);
        }
        self.link.on_data_written(self.clock.now());
        Ok(())
    }

    async fn send_events(&mut self) {
        while let Some(event) = self.outbox.pop() {
            // an event the link refuses now (it went down) is dropped, as a device's sink drops it
            if self.send(event.priority, &event.event).await.is_ok() && event.priority.is_urgent() {
                self.link.flush_now();
            }
        }
    }

    /// Send the answer of a request: the events its handler sent first, then the reply.
    async fn answer(&mut self, mut done: Done) {
        self.send_events().await;
        let priority = Request::peek_priority(&done.request).unwrap_or_default();
        let sent = match done.reply {
            Some((start, len)) if len > 0 => {
                self.send(priority, &done.scratch.bytes()[start..start + len])
                    .await
            }
            Some(_) => Ok(()),
            None => {
                if let Some(error) =
                    ww_device::generic_error_reply(&done.request, done.scratch.room(0))
                {
                    let _ = self.send(priority, error).await;
                }
                Ok(())
            }
        };
        if sent == Err(SendError::TooBig)
            && let Some(error) = ww_device::over_limit_reply(&done.request, done.scratch.room(0))
        {
            let _ = self.send(priority, error).await;
        }
        // the reply to an urgent request goes out at once, the rest within the accumulation window
        if priority.is_urgent() {
            self.link.flush_now();
        }
        // the next request takes them in the order it needs them, the reply's first
        self.give_back(done.events);
        self.give_back(done.scratch);
    }

    /// A buffer for a reply or events, back with the answer.
    fn take_buffer(&mut self) -> GrowBuffer {
        self.buffers
            .pop()
            .unwrap_or_else(|| GrowBuffer::new(self.buffer_len_max))
    }

    /// Keep `buffer` for the next [take_buffer](Self::take_buffer), or free it when there are enough.
    fn give_back(&mut self, buffer: GrowBuffer) {
        if self.buffers.len() < POOL_BUFFERS_MAX {
            self.buffers.push(buffer);
        }
    }

    /// Count a turn of every buffer nothing is in, so those that were needed for a long message shrink.
    fn idle_buffers(&mut self) {
        for buffer in &mut self.buffers {
            buffer.idle();
        }
        self.link_scratch.idle();
        self.pump_buffer.idle();
        self.rerouted.idle();
    }

    /// Whether `queued` may run, as the server's hook says: `None` when it was denied, answered `Denied` here;
    /// `Some` with the verdict to run it by, pending or allowed ([approved]). A request into a mount slot built for
    /// another API than the hook would judge it by is answered `MountChanged`, and the hook isn't asked; the slot
    /// checks again when the request runs, since an approval can take long. One into a slot inside a mounted API waits
    /// first until that slot's API is known, if it isn't, as part of the request ([Admitted::Later]).
    async fn admit<'a>(
        &mut self,
        queued: &Queued,
        origin: &CallContext,
        authorization: Option<&'a Authorization>,
    ) -> Option<Admitted<'a>> {
        let Some(authorization) = authorization else {
            return Some(Admitted::Asked(Verdict::Allow));
        };
        let priority = Request::peek_priority(&queued.request).unwrap_or_default();
        let mut call = queued.call(origin, self.clock.now());
        call.seq = queued.seq;
        call.priority = priority;
        match authorization.admits(&call, &queued.request, self.checks.routes.as_ref()) {
            Admitted::OtherApi => {
                self.answer_error(queued.seq, priority, &Why::OtherApi)
                    .await;
                None
            }
            Admitted::Asked(Verdict::Deny(denied)) => {
                self.answer_error(queued.seq, priority, &Why::Denied(denied))
                    .await;
                None
            }
            admitted => Some(admitted),
        }
    }

    /// Answer a request with `Overloaded`, its handler never ran.
    async fn refuse(&mut self, queued: Queued) {
        let priority = Request::peek_priority(&queued.request).unwrap_or_default();
        self.answer_error(queued.seq, priority, &Why::Overloaded)
            .await;
    }

    /// Answer request `seq` with the error of `why`, as this client reads it ([ErrorKind::for_client]); a request
    /// without a seq expects no answer.
    async fn answer_error(&mut self, seq: u32, priority: Priority, why: &Why) {
        if seq == 0 {
            return;
        }
        let mut scratch = self.take_buffer();
        let len_max = self.link.agreed_max_message_len();
        if let Some(reply) = error_reply(scratch.room(0), seq, why, self.client_model, len_max) {
            let _ = self.send(priority, &scratch.bytes()[reply]).await;
            if priority.is_urgent() {
                self.link.flush_now();
            }
        }
        self.give_back(scratch);
    }

    async fn loopback(&mut self, repeat: u32, seq: u32, data: &[u8]) {
        for seq in ww_device::loopback_seqs(repeat, seq) {
            let scratch = self.link_scratch.room(LOOPBACK_HEAD_LEN + data.len());
            let Some((kind, bytes)) = ww_device::loopback_reply(seq, data, scratch) else {
                return;
            };
            if self
                .tx
                .write_message(kind, Priority::NORMAL, bytes)
                .await
                .is_err()
            {
                self.link.on_transport_down();
                return;
            }
            self.link.on_data_written(self.clock.now());
        }
    }

    /// Write out everything the link core wants to send.
    async fn drain_transmit(&mut self) {
        loop {
            let now = self.clock.now();
            let Some(transmit) = self.link.poll_transmit(now, self.link_scratch.room(0)) else {
                break;
            };
            let written = match transmit {
                Transmit::NewSession => {
                    self.tx.new_session();
                    Ok(())
                }
                Transmit::Message { kind, bytes } => {
                    self.tx
                        .write_message(kind, ww_device::ww_link::CONTROL_PRIORITY, bytes)
                        .await
                }
                Transmit::Hello(hello) => self.tx.write_hello(&hello).await,
                Transmit::Flush => self.tx.flush().await,
            };
            if written.is_err() {
                self.link.on_transport_down();
                break;
            }
        }
    }

    /// Why the link of this connection, which ended, is down.
    fn why_down(&mut self) -> DownReason {
        let last = match self.link.poll_event() {
            Some(LinkEvent::Down(why)) => Some(why),
            _ => None,
        };
        self.down.or(last).unwrap_or(DownReason::Transport)
    }

    /// Tell the client that the server goes away, send it now, and give the client the linger time to close
    /// first: closing under a client that is writing would show it a transport error, not the reason. Stream items
    /// ready by then go out before it, so a client hears the news that came with the shutdown (the hub's
    /// `Event::Handover`).
    async fn disconnect(&mut self) {
        let (pumps, outbox, buf) = (self.pumps, self.outbox, &mut self.pump_buffer);
        let now = self.clock.now();
        poll_fn(|cx| {
            pumps.poll_into(cx, outbox, buf, now);
            Poll::Ready(())
        })
        .await;
        self.send_events().await;
        self.link.disconnect(self.life.reason());
        self.drain_transmit().await;
        let _ = self.tx.flush().await;
        let until = self.clock.now() + self.limits.disconnect_linger;
        loop {
            let read = {
                let message = pin!(self.rx.wait_message());
                let linger = pin!(self.clock.wait_until(until));
                match select(message, linger).await {
                    Either::Left((read, _)) => read.is_ok(),
                    Either::Right(_) => false,
                }
            };
            if !read {
                return;
            }
            // what the client still sends is not served any more
            self.rx.consume();
        }
    }
}

/// A request and the two buffers it runs with: its reply and its events are built there.
struct Work {
    request: Vec<u8>,
    scratch: GrowBuffer,
    events: GrowBuffer,
    /// The handler's `CallContext`.
    call: CallContext,
}

/// What ends a request before its handler finishes (SRV-47): its deadline, and a `Cancel` through its
/// registration.
struct Bounds<C> {
    seq: u32,
    priority: Priority,
    deadline: Option<Instant>,
    cancel: Option<AbortRegistration>,
    clock: C,
}

/// Run `work` until it finishes, its deadline runs out or the client cancels it. Dropping it drops the handler's
/// future, wherever it waits.
async fn bounded<C: Clock>(work: impl Future<Output = Finished>, bounds: Bounds<C>) -> Finished {
    let Bounds {
        seq,
        priority,
        deadline,
        cancel,
        clock,
    } = bounds;
    let timed = async {
        let timer = async {
            match deadline {
                Some(at) => clock.wait_until(at).await,
                None => pending().await,
            }
        };
        match select(pin!(work), pin!(timer)).await {
            Either::Left((finished, _)) => finished,
            Either::Right(_) => Finished::Dropped(Dropped {
                seq,
                priority,
                why: Why::Deadline,
            }),
        }
    };
    let Some(cancel) = cancel else {
        return timed.await;
    };
    match Abortable::new(timed, cancel).await {
        Ok(finished) => finished,
        Err(_) => Finished::Dropped(Dropped {
            seq,
            priority,
            why: Why::Cancelled,
        }),
    }
}

/// Run `work` with `run` once the hook's `verdict` allows it (SRV-72), for the principal the hook named (SRV-95); a
/// request it denies is answered `Denied` and never runs. A pending verdict's wait is part of the request: its
/// deadline and a cancel end it, and drop the question.
async fn approved<F: Future<Output = Finished>>(
    admitted: Admitted<'_>,
    mut work: Work,
    run: impl FnOnce(Work) -> F,
    bounds: (u32, Priority),
) -> Finished {
    let verdict = match admitted {
        Admitted::Asked(verdict) => Ok(verdict),
        Admitted::OtherApi => Err(OtherApi),
        Admitted::Later(asked) => asked.await,
    };
    let why = match verdict {
        Ok(verdict) => match verdict.resolve().await {
            Ok(principal) => {
                if principal.is_some() {
                    work.call.principal = principal;
                }
                return run(work).await;
            }
            Err(denied) => Why::Denied(denied),
        },
        Err(OtherApi) => Why::OtherApi,
    };
    Finished::Dropped(Dropped {
        seq: bounds.0,
        priority: bounds.1,
        why,
    })
}

/// Run one request alone, through the backend's `&mut self` entry.
async fn exclusive<B: Backend>(
    backend: &mut B,
    medium: B::Medium,
    outbox: &Outbox,
    mut work: Work,
) -> Finished {
    let room = B::reply_room(&work.request, work.scratch.len_max());
    let scratch = work.scratch.room(room);
    let (base, size) = (scratch.as_ptr().addr(), scratch.len());
    let mut out = EventWriter::growing(OutboxSink(outbox), &mut work.events);
    let reply = backend
        .process_exclusive_bytes(&work.call, &mut out, medium, &work.request, scratch)
        .await;
    let reply = reply_range(base, size, reply);
    work.done(reply)
}

/// Run one shared request through the backend's `&self` entry, beside others. `_running` counts it as running
/// until it is done.
async fn shared<B: Backend>(
    backend: &B,
    medium: B::Medium,
    outbox: &Outbox,
    mut work: Work,
    _running: Running<'_>,
) -> Finished {
    let room = B::reply_room(&work.request, work.scratch.len_max());
    let scratch = work.scratch.room(room);
    let (base, size) = (scratch.as_ptr().addr(), scratch.len());
    let mut out = EventWriter::growing(OutboxSink(outbox), &mut work.events);
    let reply = backend
        .process_shared_bytes(&work.call, &mut out, medium, &work.request, scratch)
        .await;
    let reply = reply_range(base, size, reply);
    work.done(reply)
}

/// Where the dispatcher's reply is in its scratch buffer, which starts at `base` and is `size` long: kept as a
/// range, so the buffer can move with it. `None` when the dispatcher could not even write an error.
fn reply_range(
    base: usize,
    size: usize,
    reply: Result<&[u8], ShrinkWrapError>,
) -> Option<(usize, usize)> {
    match reply {
        Ok([]) => Some((0, 0)),
        Ok(reply) => {
            let start = reply.as_ptr().addr().wrapping_sub(base);
            let len = reply.len();
            assert!(
                start.checked_add(len).is_some_and(|end| end <= size),
                "the dispatcher's reply is not inside its scratch buffer"
            );
            Some((start, len))
        }
        Err(_) => None,
    }
}

impl Work {
    fn done(self, reply: Option<(usize, usize)>) -> Finished {
        Finished::Answer(Done {
            request: self.request,
            scratch: self.scratch,
            events: self.events,
            reply,
        })
    }
}

/// The next shared request that finished; never completes while none runs.
async fn next_finished<F: Future<Output = Finished>>(
    running: &mut FuturesUnordered<F>,
) -> Finished {
    poll_fn(|cx| match running.poll_next_unpin(cx) {
        Poll::Ready(Some(finished)) => Poll::Ready(finished),
        Poll::Ready(None) | Poll::Pending => Poll::Pending,
    })
    .await
}

/// `request`, or the same request with the absolute path into the mount slot its global path reaches, written into
/// `buf` (SRV-78).
fn reroute<'a>(
    routes: Option<&MountRoutes>,
    request: &'a [u8],
    buf: &'a mut GrowBuffer,
) -> &'a [u8] {
    match routes {
        Some(routes) if Request::peek_is_global(request).unwrap_or(false) => routes
            .request_into_mount(request, buf.room(request.len() + REROUTE_ADDED_MAX))
            .unwrap_or(request),
        _ => request,
    }
}

/// Let the backend send what is due, after the cancels it may hold.
async fn poll<B: Backend>(
    backend: &mut B,
    medium: B::Medium,
    outbox: &Outbox,
    now: ww_device::Instant,
    mut events: GrowBuffer,
    cancels: Vec<u32>,
) -> Finished {
    for seq in cancels {
        backend.cancel(seq);
    }
    let mut out = EventWriter::growing(OutboxSink(outbox), &mut events);
    backend.poll(&mut out, medium, now).await;
    Finished::Polled(events)
}

/// Serve one accepted connection until its link goes down or the server stops.
#[expect(
    clippy::too_many_arguments,
    reason = "two call sites, Server::serve and Accepting::next"
)]
pub(crate) async fn run<M: MakeBackend>(
    mut config: LinkConfig<'_>,
    tx: impl MessageTx,
    mut rx: impl MessageRx,
    clock: impl Clock + Clone,
    id: ConnectionId,
    peer: Peer,
    make: impl Deref<Target = M>,
    limits: Limits,
    life: impl Deref<Target = Lifecycle>,
    checks: Checks,
) {
    let (make, life) = (&*make, &*life);
    let forwarder = checks.trusts_forwarder(&peer);
    // deadlines and cancels are acted on here (SRV-47), so clients may send them
    config.request_context = true;
    rx.wait_connected().await;
    let outbox = Outbox::new(limits.events_max);
    // the medium's limit: every buffer starts small and gets this long when a message needs it
    let buffer_len_max = rx.max_message_len();
    let (pumps, handle) = <M::Pumps as crate::pump::Kind>::new_set();
    let mut conn = Conn {
        link: DeviceLink::new(config, rx.max_message_len()),
        tx,
        rx,
        clock,
        link_scratch: GrowBuffer::new(buffer_len_max),
        pending: VecDeque::new(),
        turn_of: Turn::of::<M::Backend>,
        running: Vec::new(),
        client_model: None,
        outbox: &outbox,
        pumps: &pumps,
        pump_buffer: GrowBuffer::new(buffer_len_max),
        buffers: vec![],
        buffer_len_max,
        limits,
        life,
        watch: life.watch(),
        stage: Stage::Run,
        checks: checks.clone(),
        forwarder,
        rerouted: GrowBuffer::new(buffer_len_max),
        cancels: Vec::new(),
        received: 0,
        down: None,
    };
    conn.rx.reset();
    conn.tx.reset();
    conn.link.on_transport_up(conn.clock.now());
    conn.drain_transmit().await;
    if !conn.set_up().await {
        checks.ended(id, conn.why_down());
        return;
    }
    let message_len_max = conn.link.agreed_max_message_len();
    outbox.set_message_len_max(message_len_max);
    // a pump's event over the client's limit fails as it is serialized: a batch is split, an item told as lost
    conn.pump_buffer = GrowBuffer::new(buffer_len_max.min(message_len_max));
    conn.client_model = conn
        .link
        .peer_version()
        .and_then(|version| version.model_wire);
    let info = Connection {
        id,
        peer,
        server: checks.server,
        client: conn.link.peer_meta().cloned().unwrap_or_default(),
        client_version: conn.link.peer_version().cloned(),
        message_len_max,
        pumps: handle,
    };
    let origin = info.origin();
    let mut backend = make.make(&info);
    let medium = make.medium(&info);
    let authorization = checks.authorization.as_deref();
    serve(&mut conn, &mut backend, medium, &origin, authorization).await;
    checks.ended(id, conn.why_down());
    // the link is gone and no request runs: the backend lets go of what the client held (SRV-74)
    let until = conn.clock.now() + limits.shutdown_grace;
    select(pin!(backend.end()), pin!(conn.clock.wait_until(until))).await;
}

/// Serve the requests of a connection whose link is up, and the backend's own turns, until the connection ends.
async fn serve<Tx: MessageTx, Rx: MessageRx, C: Clock + Clone, S: PumpSetOps, B: Backend>(
    conn: &mut Conn<'_, Tx, Rx, C, S>,
    backend: &mut B,
    medium: B::Medium,
    origin: &CallContext,
    authorization: Option<&Authorization>,
) {
    let (outbox, life, limits) = (conn.outbox, conn.life, conn.limits);
    loop {
        if conn
            .pending
            .front()
            .is_some_and(|queued| queued.turn != Turn::Alone)
        {
            if !conn
                .run_shared(backend, medium, origin, authorization)
                .await
            {
                return;
            }
        } else if let Some(queued) = conn.pending.pop_front() {
            let Some(verdict) = conn.admit(&queued, origin, authorization).await else {
                // nothing ran: no turn for the backend either
                continue;
            };
            let Some(_running) = life.start_request(limits.requests_max) else {
                // nothing ran: no turn for the backend either
                conn.refuse(queued).await;
                continue;
            };
            let (work, bounds) = conn.work(queued, origin);
            let run = approved(
                verdict,
                work,
                |work| exclusive(backend, medium, outbox, work),
                (bounds.seq, bounds.priority),
            );
            let work = pin!(bounded(run, bounds));
            if !conn.finish(work).await {
                return;
            }
        } else {
            match conn.idle(backend).await {
                Idle::Woke => {}
                // the request first: the backend's turn comes after it
                Idle::Request => continue,
                Idle::End => return,
            }
        }
        // the backend's own turn, to its end
        let (events, now) = (conn.take_buffer(), conn.clock.now());
        let cancels = std::mem::take(&mut conn.cancels);
        let work = pin!(poll(backend, medium, outbox, now, events, cancels));
        if !conn.finish(work).await {
            return;
        }
    }
}

/// How a wait without a request ended.
enum Idle {
    /// The backend has work of its own.
    Woke,
    /// A request came.
    Request,
    /// The connection is over.
    End,
}

impl<Tx: MessageTx, Rx: MessageRx, C: Clock + Clone, S: PumpSetOps> Conn<'_, Tx, Rx, C, S> {
    /// Link setup. False when the connection ended first; a server that shuts down meanwhile drops it.
    async fn set_up(&mut self) -> bool {
        loop {
            match self.step(IDLE).await {
                Flow::Up => return true,
                Flow::End => return false,
                Flow::Continue | Flow::Finished => {
                    if self.stage != Stage::Run {
                        return false;
                    }
                }
            }
        }
    }

    /// Run the shared requests first in line side by side, and each one that comes while they run, until none
    /// runs. A request that runs alone waits for the shared ones before it and holds those after it (D4), since it
    /// is started only once this returns. False when the connection ended first.
    ///
    /// What the client says about an open stream or credit sink goes on beside them, one request at a time
    /// (SRV-116): it holds what came after it, like a request that runs alone, and waits for no call. So a client
    /// has at most one more request served at once than `calls_max`, whatever the hook takes to answer.
    async fn run_shared<B: Backend>(
        &mut self,
        backend: &B,
        medium: B::Medium,
        origin: &CallContext,
        authorization: Option<&Authorization>,
    ) -> bool {
        let (outbox, life) = (self.outbox, self.life);
        // another request that runs beside the calls waits for it
        let beside = AtomicBool::new(false);
        let mut running = FuturesUnordered::new();
        loop {
            while !beside.load(Ordering::Relaxed)
                && let Some(at) = next_to_start(
                    self.pending.iter().map(|queued| queued.turn),
                    running.len() < self.limits.calls_max,
                )
            {
                let queued = self.pending.remove(at).expect("found above");
                let turn = queued.turn;
                let Some(verdict) = self.admit(&queued, origin, authorization).await else {
                    continue;
                };
                let Some(counted) = life.start_request(self.limits.requests_max) else {
                    self.refuse(queued).await;
                    continue;
                };
                let (work, bounds) = self.work(queued, origin);
                let run = approved(
                    verdict,
                    work,
                    move |work| shared(backend, medium, outbox, work, counted),
                    (bounds.seq, bounds.priority),
                );
                let run = bounded(run, bounds);
                beside.store(turn == Turn::Beside, Ordering::Relaxed);
                let beside = &beside;
                running.push(async move {
                    let finished = run.await;
                    if turn == Turn::Beside {
                        beside.store(false, Ordering::Relaxed);
                    }
                    finished
                });
            }
            if running.is_empty() {
                return true;
            }
            // a request that runs alone waits for the shared ones before it until each one finishes, runs out of
            // its deadline or is cancelled (SRV-47)
            let next = pin!(next_finished(&mut running));
            if self.step(Some(next)).await == Flow::End {
                return false;
            }
        }
    }

    /// A request with the buffers and the `CallContext` it runs with, and what ends it early.
    fn work(&mut self, queued: Queued, origin: &CallContext) -> (Work, Bounds<C>) {
        let now = self.clock.now();
        let bounds = Bounds {
            seq: queued.seq,
            priority: Request::peek_priority(&queued.request).unwrap_or_default(),
            deadline: queued.deadline,
            cancel: self.track(queued.seq),
            clock: self.clock.clone(),
        };
        let work = Work {
            call: queued.call(origin, now),
            request: queued.request,
            scratch: self.take_buffer(),
            events: self.take_buffer(),
        };
        (work, bounds)
    }

    /// Run `work` to its end. False when the connection ended first.
    async fn finish<W: Future<Output = Finished>>(&mut self, mut work: Pin<&mut W>) -> bool {
        loop {
            match self.step(Some(work.as_mut())).await {
                Flow::Finished => return true,
                Flow::End => return false,
                Flow::Continue | Flow::Up => {}
            }
        }
    }

    /// Nothing to answer: wait for a request, or for the backend's own work.
    async fn idle<B: Backend>(&mut self, backend: &mut B) -> Idle {
        if self.stage != Stage::Run {
            // shutting down and nothing left to answer
            self.disconnect().await;
            return Idle::End;
        }
        let wake = backend.next_wake(self.clock.now());
        let clock = self.clock.clone();
        let mut woke = pin!(async {
            let timer = async {
                match wake {
                    Some(at) => clock.wait_until(at).await,
                    None => pending().await,
                }
            };
            select(pin!(backend.wait()), pin!(timer)).await;
            Finished::Woke
        });
        loop {
            match self.step(Some(woke.as_mut())).await {
                Flow::Finished => return Idle::Woke,
                Flow::End => return Idle::End,
                Flow::Continue | Flow::Up => {
                    if !self.pending.is_empty() || self.stage != Stage::Run {
                        return Idle::Request;
                    }
                    if !self.cancels.is_empty() {
                        return Idle::Woke;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire_weaver::authorize::DENY_REASON_BYTES_MAX;
    use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
    use wire_weaver::shrink_wrap::{RefBox, SerializeShrinkWrap, UVlq32Backfill};
    use wire_weaver::{Gid, Uid};
    use ww_client_server::PathKind;
    use ww_client_server::forwarded::ForwardedPrincipal;

    fn request(forwarded_for: Option<ForwardedPeer>) -> Vec<u8> {
        request_for(forwarded_for, None)
    }

    fn request_for(
        forwarded_for: Option<ForwardedPeer>,
        principal: Option<ForwardedPrincipal>,
    ) -> Vec<u8> {
        let context = RequestContext {
            trace: None,
            deadline: None,
            forwarded_for,
            principal,
        };
        let request = Request {
            seq: UVlq32Backfill(5),
            priority: Priority::NORMAL.to_wire(),
            context: Some(RefBox::new(&context)),
            path_kind: PathKind::absolute(&[]),
            kind: RequestKind::Read,
        };
        let mut buf = [0u8; 64];
        request.to_ww_bytes(&mut buf).expect("fits").to_vec()
    }

    fn peer_of(request: &[u8], forwarder: bool) -> (Peer, bool) {
        let now = Instant::from_millis(0);
        let queued = Queued::read(request, now, forwarder).expect("not a cancel");
        let origin = CallContext::new(0).with_peer(Peer::Unix {
            uid: Uid(1000),
            gid: Gid(1000),
            pid: None,
        });
        let call = queued.call(&origin, now);
        (call.peer, call.forwarded)
    }

    const PHONE: ForwardedPeer = ForwardedPeer::Addr {
        ip: ww_client_server::forwarded::IpBytes::V4([192, 168, 1, 20]),
        port: ww_client_server::forwarded::Port(5555),
    };

    #[test]
    fn a_request_beside_the_calls_passes_calls_without_room_but_none_that_runs_alone() {
        use Turn::{Alone, Beside, Shared};
        let next = |turns: &[Turn], room| next_to_start(turns.iter().copied(), room);
        assert_eq!(next(&[Shared, Beside], true), Some(0));
        assert_eq!(next(&[Shared, Shared, Beside], false), Some(2));
        assert_eq!(next(&[Shared, Alone, Beside], false), None);
        assert_eq!(next(&[Alone, Shared], true), None);
        assert_eq!(next(&[Shared], false), None);
        assert_eq!(next(&[], true), None);
    }

    #[test]
    fn a_trusted_forwarder_names_the_client() {
        assert_eq!(
            peer_of(&request(Some(PHONE)), true),
            (PHONE.to_peer(), true)
        );
        assert_eq!(
            peer_of(&request(Some(ForwardedPeer::Unknown)), true),
            (Peer::Unknown, true)
        );
        // a kind of a newer forwarder is a client, never the forwarder
        assert_eq!(
            peer_of(&request(Some(ForwardedPeer::Newer(9))), true),
            (Peer::Unknown, true)
        );
    }

    #[test]
    fn any_other_peer_speaks_for_itself() {
        let (peer, forwarded) = peer_of(&request(Some(PHONE)), false);
        assert!(matches!(peer, Peer::Unix { .. }) && !forwarded);
    }

    #[test]
    fn a_forwarders_own_request_is_its_own() {
        let (peer, forwarded) = peer_of(&request(None), true);
        assert!(matches!(peer, Peer::Unix { .. }) && !forwarded);
    }

    fn principal_of(request: &[u8], forwarder: bool) -> Option<Principal> {
        let now = Instant::from_millis(0);
        let queued = Queued::read(request, now, forwarder).expect("not a cancel");
        queued.call(&CallContext::new(0), now).principal
    }

    #[test]
    fn a_reason_too_long_for_the_client_is_left_out() {
        let why = Why::Denied(Denied::because("r".repeat(DENY_REASON_BYTES_MAX)));
        let client = Some(ww_client_server::WIRE_VERSION);
        let mut scratch = vec![0; 1024];
        let whole = error_reply(&mut scratch, 3, &why, client, 1024).expect("fits");
        assert!(whole.len() > DENY_REASON_BYTES_MAX, "{whole:?}");
        let short = error_reply(&mut scratch, 3, &why, client, 64).expect("fits without it");
        let event = ww_client_server::Event::from_ww_bytes(&scratch[short]).expect("an event");
        match event.result {
            Err(error) => assert!(
                matches!(error.kind, ErrorKind::Denied { reason: None }),
                "{error:?}"
            ),
            Ok(kind) => panic!("expected an error, got {kind:?}"),
        }
        // any other answer that doesn't fit is not sent
        assert_eq!(
            error_reply(&mut scratch, 3, &Why::Overloaded, client, 2),
            None
        );
    }

    #[test]
    fn only_a_trusted_forwarder_names_a_principal() {
        let approver = Some(ForwardedPrincipal(7));
        let forwarded = request_for(Some(PHONE), approver);
        assert_eq!(principal_of(&forwarded, true), Some(Principal(7)));
        // a client that names a principal speaks for nobody but itself
        assert_eq!(principal_of(&forwarded, false), None);
        assert_eq!(principal_of(&request_for(None, approver), false), None);
        assert_eq!(forwarded_principal(None, true), None);
    }

    #[test]
    fn a_forwarders_unreadable_context_is_nobodys() {
        assert_eq!(forwarded_for(None, true), Some(Peer::Unknown));
        assert_eq!(forwarded_for(None, false), None);
    }
}
