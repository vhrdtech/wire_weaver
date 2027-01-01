use crate::client::mount_tags::{MountBinding, Refusal};
use crate::client::observe::{LevelRoute, ObserveRouteHook};
use crate::client::positioned::Shared;
use crate::client::prepared_stream_open::decode_opened;
use crate::client::sink::SinkLink;
use crate::detail::{CommonReply, DetailRenderer};
use crate::event_loop::command::{ForwardSink, Forwarded, StreamOpenHook};
use crate::event_loop::core::FullRetry;
use crate::event_loop::event_queue::{EventReceiver, EventSender, SendError};
use crate::global_paths::AbsoluteRetry;
use crate::rt::StdInstant as Instant;
use crate::{Error, Overrun, RawStreamEvent, SeqTy};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::oneshot;
use tracing::{debug, trace, warn};
use wire_weaver::Priority;
use wire_weaver::prelude::UVlq32Backfill;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, SerializeShrinkWrapOwned};
use ww_client_core::{Answer, LATE_ANSWER, Maps, Queued, Requests, Time};
use ww_client_server::ResourceIndex;
use ww_client_server::mount::ApiTag;
use ww_client_server::stream::StreamCodec;
use ww_client_server::{ErrorKind, EventKind, PathKindOwned, RequestKindOwned};

pub(crate) type ResponseReceiver = oneshot::Receiver<Result<Vec<u8>, Error>>;

/// Who waits for a request's answer, made `from` the oneshot sender of it.
// `pub` as `Command`'s fields are, not exported: `.into()` makes one
#[derive(Debug)]
pub struct ResponseSender {
    done: oneshot::Sender<Result<Vec<u8>, Error>>,
    /// What few requests have, in one box: every `Command` in the queue has room for a sender
    rare: Option<Box<Rare>>,
}

#[derive(Debug, Default)]
struct Rare {
    /// Told when the device keeps a timed request until its time (API-66), dropped with the answer otherwise.
    queued: Option<oneshot::Sender<()>>,
    /// The request went into a mount slot (SRV-129): reads the slot's refusal.
    refusal: Option<Refusal>,
}

impl ResponseSender {
    /// The answer goes to the first receiver, that the request waits for its time to the second.
    pub(crate) fn with_queued() -> (Self, ResponseReceiver, oneshot::Receiver<()>) {
        let (done, done_rx) = oneshot::channel();
        let (queued, queued_rx) = oneshot::channel();
        let sender = ResponseSender {
            done,
            rare: Some(Box::new(Rare {
                queued: Some(queued),
                refusal: None,
            })),
        };
        (sender, done_rx, queued_rx)
    }

    /// The answer passes `refusal` first, also when nobody waits for it anymore.
    pub(crate) fn watched_by(mut self, refusal: Refusal) -> Self {
        self.rare.get_or_insert_default().refusal = Some(refusal);
        self
    }

    pub(crate) fn send(
        mut self,
        answer: Result<Vec<u8>, Error>,
    ) -> Result<(), Result<Vec<u8>, Error>> {
        let refusal = self.rare.as_mut().and_then(|rare| rare.refusal.take());
        self.done.send(match refusal {
            Some(refusal) => refusal.read(answer),
            None => answer,
        })
    }

    /// Whether the request may still go out, see [Refusal::may_go].
    pub(crate) fn may_go(&self) -> Result<(), Error> {
        let refusal = self.rare.as_ref().and_then(|rare| rare.refusal.as_ref());
        refusal.map_or(Ok(()), Refusal::may_go)
    }

    /// Nobody waits for the answer anymore.
    pub(crate) fn is_closed(&self) -> bool {
        self.done.is_closed()
    }

    fn queued(&mut self) {
        if let Some(queued) = self.rare.as_mut().and_then(|rare| rare.queued.take()) {
            // nobody asked whether the request waits
            _ = queued.send(());
        }
    }
}

impl From<oneshot::Sender<Result<Vec<u8>, Error>>> for ResponseSender {
    fn from(done: oneshot::Sender<Result<Vec<u8>, Error>>) -> Self {
        ResponseSender { done, rare: None }
    }
}

pub(crate) type StreamUpdateSender = EventSender;
pub(crate) type StreamUpdateReceiver = EventReceiver;

/// How often reliable streams' receivers are polled for `Ack` / `Resend` (they decide when to send).
const STREAM_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// The seq of a timed out request stays in use until a reply to it arrives or this long after it was sent
/// (or until its own timeout, if longer), so that a late reply is not taken for the answer to a new request
/// with the same seq.
pub(crate) const LATE_REPLY_WINDOW: Duration = Duration::from_millis(LATE_ANSWER.get() as u64);

/// How long a forwarded request takes its room at the device (TR-37) when no answer comes. Who forwards names a timeout
/// longer than any caller's, and a request lost on the way would keep the others back for all of it.
const FORWARD_ROOM: Duration = Duration::from_secs(2);

pub(crate) enum DispatcherMessage<'i> {
    Connected,
    MessageBytes(&'i [u8]),
    Disconnected,
}

#[derive(Debug)]
pub(crate) enum DispatcherCommand {
    OnReturn {
        seq: SeqTy,
        done_tx: ResponseSender,
        timeout: Duration,
        /// The request's own
        priority: Priority,
        /// The request opens a counted or reliable stream
        hook: Option<Box<StreamOpenHook>>,
        /// The request has a `GlobalCompact` path: sent again with this one on `TraitNotFound` (API-20)
        retry: Option<Box<FullRetry>>,
        /// Renders a typed detail of a common error the request is answered with (API-80)
        detail: Option<DetailRenderer>,
    },
    OnStreamEvent {
        path_kind: PathKindOwned,
        stream_event_tx: StreamUpdateSender,
        registered_tx: oneshot::Sender<()>,
        sink: Option<Arc<SinkLink>>,
        mount: MountBinding,
    },
    ObserveRoute {
        hook: Box<ObserveRouteHook>,
    },
}

/// Who gets the events of a stream.
struct Listener {
    events: StreamUpdateSender,
    /// What the stream's requests are built for, shared with its handle: a resume moves both (SRV-129)
    mount: MountBinding,
}

/// Who waits for the answer to a request.
enum Waiter {
    Call(Box<Call>),
    /// A request of `Command::Forward` with this tag: its answers go to the forward sink.
    Forward(u64),
}

/// A request of this program.
struct Call {
    done_tx: ResponseSender,
    timeout: Duration,
    /// Its `Cancel` goes out with the same one: sorted by priority on the way, it never overtakes the request
    priority: Priority,
    /// It opens a counted or reliable stream
    hook: Option<Box<StreamOpenHook>>,
    /// It has a `GlobalCompact` path: the same request with a `GlobalFull` path
    retry: Option<Box<FullRetry>>,
    /// Renders the typed details of its common errors (API-80): the API's it was sent to
    detail: Option<DetailRenderer>,
}

impl Call {
    fn finish(self, answer: Result<Vec<u8>, Error>) {
        if self.done_tx.send(answer).is_err() {
            debug!("nobody is waiting for the reply");
        }
    }
}

#[derive(Default)]
pub(crate) struct RxDispatcher {
    is_connected: bool,
    /// The device reads request contexts and `Cancel` (SRV-47): a request that times out or whose caller went away
    /// is cancelled on it, [Self::take_cancels].
    pub(crate) request_context: bool,
    /// Requests to cancel on the device: seq and priority.
    cancels: Vec<(SeqTy, Priority)>,
    /// Requests that wait for an answer, and seqs that a late reply may still name.
    requests: Requests<Instant, Waiter, Maps>,
    /// Until when a request takes its room at the device (TR-37), when that ends before the request does: one whose
    /// caller went away until its timeout, a forwarded one for [FORWARD_ROOM]. A reply ends it at once.
    rooms: HashMap<SeqTy, Instant>,
    /// Requests the device answered `TraitNotFound` to with a compact path, to be sent again by tx with
    /// [Self::take_retries]
    retries: Vec<Retry>,
    /// Streams the device opened with a codec this host doesn't know (API-55): their close, then the open again
    /// with `raw`, [Self::take_reopens]
    reopens: Vec<(Vec<u8>, Retry)>,
    /// Requests the device answered `TraitNotFound` to with a `GlobalFull` path, to be sent again with an absolute
    /// one, [Self::take_absolute_retries] (SRV-53)
    absolute_retries: Vec<AbsoluteRetry>,
    /// Open counted and reliable streams, by path
    positioned: HashMap<Vec<ResourceIndex>, Arc<Shared>>,
    /// Time base of the streams' receivers, and when they were polled last
    epoch: Option<Instant>,
    last_stream_poll: Option<Instant>,
    /// Disconnecting with `keep_streams`: counted and reliable streams wait for a resume on the next connection
    pub(crate) keep_streams: bool,
    stream_handlers: HashMap<Vec<ResourceIndex>, Vec<Listener>>,
    /// Sinks registered on this connection, told when it goes and whether they are kept
    sinks: Vec<Weak<SinkLink>>,
    /// Observed trait levels, by path (CLT-28)
    observe_routes: HashMap<Vec<ResourceIndex>, Arc<dyn LevelRoute>>,
    /// `Command::ForwardSink`: answers to forwarded requests and events with seq 0 go here, raw
    pub(crate) forward_sink: Option<Box<dyn ForwardSink>>,
    /// Seq numbers whose requests completed, were cancelled or timed out and passed [LATE_REPLY_WINDOW] since the
    /// last [Self::take_freed].
    /// The tx side allocates seq numbers and needs to know when they can be reused.
    freed: Vec<SeqTy>,
    /// Requests that take no room at the device anymore while their seq stays in use, since the last
    /// [Self::take_received]: it keeps them until their time, or they timed out.
    received: Vec<SeqTy>,
    /// Seqs in use that tx was told of with [Self::take_received]: a device may repeat `Queued` (CLT-126)
    told_received: HashSet<SeqTy>,
    /// The device went past a bound with the last message: its link is to end
    pub(crate) overrun: Option<Overrun>,
    /// Both sides' limits of the current link, from link setup: a reply the device refused for its length is
    /// answered with [Error::MessageTooBig] naming them
    pub(crate) message_limit: Option<crate::MessageLimit>,
}

/// The wait of an [EventKind::Queued].
fn wait_of(wait: ww_si::Millis<wire_weaver::shrink_wrap::UVlq32>) -> Duration {
    Duration::from_millis(wait.get().0.into())
}

/// A request to send again (with a `GlobalFull` path, or a stream's open with `raw`): the request, its response
/// sender, timeout and stream hook.
pub(crate) type Retry = (
    Box<FullRetry>,
    ResponseSender,
    Duration,
    Option<Box<StreamOpenHook>>,
);

impl RxDispatcher {
    pub fn handle_cmd(&mut self, now: Instant, cmd: DispatcherCommand) {
        trace!("cmd: {:?}", cmd);
        match cmd {
            DispatcherCommand::OnReturn {
                seq,
                done_tx,
                timeout,
                priority,
                hook,
                retry,
                detail,
            } => self.expect_answer(
                now,
                seq,
                Call {
                    done_tx,
                    timeout,
                    priority,
                    hook,
                    retry,
                    detail,
                },
            ),
            DispatcherCommand::OnStreamEvent {
                path_kind,
                stream_event_tx,
                registered_tx,
                sink,
                mount,
            } => {
                if let Some(sink) = sink {
                    self.sinks.retain(|s| s.strong_count() > 0);
                    self.sinks.push(Arc::downgrade(&sink));
                }
                if let PathKindOwned::Absolute { path } = path_kind {
                    // a listener also gets the connection state as its first event
                    _ = stream_event_tx.send(self.is_connected_as_stream_event());
                    let listeners = self.stream_handlers.entry(path).or_default();
                    listeners.push(Listener {
                        events: stream_event_tx,
                        mount,
                    });
                }
                _ = registered_tx.send(());
            }
            DispatcherCommand::ObserveRoute { hook } => {
                self.observe_routes.insert(hook.path, hook.route);
            }
        }
    }

    /// A forwarded request with this seq was sent, its answers go to the forward sink.
    pub fn expect_forward(&mut self, now: Instant, seq: SeqTy, tag: u64, timeout: Duration) {
        if !self.is_connected {
            self.forward_failed(tag, Error::Disconnected);
            self.freed.push(seq);
            return;
        }
        self.wait_for(now, seq, timeout, Waiter::Forward(tag));
        self.rooms.insert(seq, now + timeout.min(FORWARD_ROOM));
        if let Some(sink) = &mut self.forward_sink {
            sink.sent(tag, seq);
        }
    }

    /// Tell the forward sink that the request with `tag` won't be answered.
    pub fn forward_failed(&mut self, tag: u64, error: Error) {
        if let Some(sink) = &mut self.forward_sink {
            // the device sent nothing: no bound of its
            _ = sink.forward(Forwarded::Failed { tag, error });
        }
    }

    /// An event for the forward sink: an answer to a forwarded request, or anything with seq 0. Whether it was.
    fn forward(&mut self, msg_bytes: &[u8], event: &ww_client_server::Event<'_>) -> bool {
        let Some(sink) = &mut self.forward_sink else {
            return false;
        };
        let seq = event.seq.0;
        if seq == 0 {
            if let Err(overrun) = sink.forward(Forwarded::Event(msg_bytes.to_vec())) {
                self.overrun = Some(overrun);
            }
            return true;
        }
        let Some(Waiter::Forward(tag)) = self.requests.get_mut(seq) else {
            return false;
        };
        let tag = *tag;
        if let Ok(EventKind::Queued { wait }) = &event.result {
            self.requests.queued(seq, wait_of(*wait));
            if self.told_received.insert(seq) {
                self.received.push(seq);
            }
        }
        // stream data under the request's seq (introspection) and a timed request's `Queued` come before the answer
        let last = !matches!(
            event.result,
            Ok(EventKind::StreamData { .. }
                | EventKind::StreamItem { .. }
                | EventKind::PropertyUpdate { .. }
                | EventKind::Queued { .. })
        );
        let forwarded = sink.forward(Forwarded::Reply {
            tag,
            event: msg_bytes.to_vec(),
            last,
        });
        if let Err(overrun) = forwarded {
            self.overrun = Some(overrun);
        }
        if last {
            self.requests.answer(seq);
            self.free(seq);
        }
        true
    }

    /// The streams with a listener or open as counted / reliable ones (CLT-44 link residual), each with the tags of
    /// the mount slots its requests carry now, the outermost first (SRV-129). Sorted by path; a path is there once
    /// per API it was opened for: a handle of a module that is gone may still be around.
    pub fn open_streams(&self) -> Vec<(Vec<u32>, Vec<ApiTag>)> {
        let plain = self
            .stream_handlers
            .iter()
            .flat_map(|(path, listeners)| listeners.iter().map(move |l| (path, &l.mount)));
        let positioned = self.positioned.iter().map(|(path, s)| (path, &s.mount));
        let mut streams: Vec<(Vec<u32>, Vec<ApiTag>)> = vec![];
        for (path, mount) in plain.chain(positioned) {
            let path = path.iter().map(|n| n.get().0).collect();
            let stream = (path, mount.tags().as_slice().to_vec());
            if !streams.contains(&stream) {
                streams.push(stream);
            }
        }
        streams.sort_by(|a, b| a.0.cmp(&b.0));
        streams
    }

    /// The `Observe` request each observed level last sent (CLT-44 link residual).
    pub fn observe_requests(&self) -> Vec<Vec<u8>> {
        self.observe_routes
            .values()
            .filter_map(|r| r.sent_request())
            .collect()
    }

    /// Forwarded requests waiting for their answer: seq and tag (CLT-98, a live move back from the hub).
    pub fn forward_tags(&self) -> Vec<(SeqTy, u64)> {
        let mut tags: Vec<_> = self
            .requests
            .iter()
            .filter_map(|(seq, waiter)| match waiter {
                Waiter::Forward(tag) => Some((seq, *tag)),
                Waiter::Call(_) => None,
            })
            .collect();
        tags.sort_unstable();
        tags
    }

    /// The link goes on directly to the device, taken back from the ww hub live (CLT-98): what waits for a request
    /// under its tunnel seq waits under the device seq `map` gives for it. A request the map has no device seq for
    /// was answered through the tunnel or never reached the device: its caller gets
    /// [Error::Disconnected]. `late` are device seqs in flight for nobody here: freed after a late answer or
    /// [LATE_REPLY_WINDOW].
    pub fn rekey(&mut self, now: Instant, map: &HashMap<SeqTy, SeqTy>, late: &[SeqTy]) {
        let mut before = std::mem::take(&mut self.requests);
        while let Some((seq, request)) = before.pop() {
            let device = match (map.get(&seq), &request.waiter) {
                (Some(device), Waiter::Call(_)) => *device,
                (_, Waiter::Forward(_)) => seq,
                (None, Waiter::Call(_)) => {
                    if let Waiter::Call(call) = request.waiter {
                        call.finish(Err(Error::Disconnected));
                    }
                    continue;
                }
            };
            if let Ok(Some(replaced)) = self.requests.put_back(device, request)
                && let Waiter::Call(call) = replaced.waiter
            {
                call.finish(Err(Error::Disconnected));
            }
        }
        while let Some((seq, free_at)) = before.pop_late() {
            if let Some(device) = map.get(&seq) {
                self.requests.hold_back(*device, free_at);
            }
        }
        for seq in late {
            self.requests.hold_back(*seq, now + LATE_REPLY_WINDOW);
        }
        self.rooms = self
            .rooms
            .drain()
            .filter_map(|(seq, until)| Some((*map.get(&seq)?, until)))
            .collect();
        self.cancels = self
            .cancels
            .iter()
            .filter_map(|(seq, priority)| Some((*map.get(seq)?, *priority)))
            .collect();
        // tunnel seqs: the device's seqs in flight are the tx side's now
        self.freed.clear();
        self.received.clear();
        self.told_received.clear();
    }

    /// Seq numbers that became reusable since the last call.
    pub fn take_freed(&mut self) -> Vec<SeqTy> {
        std::mem::take(&mut self.freed)
    }

    /// Requests that take no room at the device anymore, though their seq stays in use, since the last call (TR-37).
    pub fn take_received(&mut self) -> Vec<SeqTy> {
        std::mem::take(&mut self.received)
    }

    /// Requests to send again with a `GlobalFull` path, since the last call.
    pub fn take_retries(&mut self) -> Vec<Retry> {
        std::mem::take(&mut self.retries)
    }

    /// Closes of streams opened with a codec this host doesn't know, each with its open again with `raw`
    /// (API-55), since the last call.
    pub fn take_reopens(&mut self) -> Vec<(Vec<u8>, Retry)> {
        std::mem::take(&mut self.reopens)
    }

    /// Requests to send again with an absolute path, since the last call.
    pub fn take_absolute_retries(&mut self) -> Vec<AbsoluteRetry> {
        std::mem::take(&mut self.absolute_retries)
    }

    fn expect_answer(&mut self, now: Instant, seq: SeqTy, call: Call) {
        if seq == 0 {
            call.finish(Err(Error::User(
                "Requests with seq == 0 will not be answered".into(),
            )));
        } else if !self.is_connected {
            call.finish(Err(Error::Disconnected));
        } else {
            self.wait_for(now, seq, call.timeout, Waiter::Call(Box::new(call)));
        }
    }

    fn wait_for(&mut self, now: Instant, seq: SeqTy, timeout: Duration, waiter: Waiter) {
        // the seq is still in use by the new request, so it is not freed here
        self.told_received.remove(&seq);
        match self.requests.insert(now, seq, timeout, waiter) {
            Ok(None | Some(Waiter::Forward(_))) => {}
            Ok(Some(Waiter::Call(replaced))) => replaced.finish(Err(Error::User(
                "Seq used for this request was used again".into(),
            ))),
            Err(_) => unreachable!("a map has room for every request"),
        }
    }

    /// The seq can be reused, and the request takes no room at the device.
    fn free(&mut self, seq: SeqTy) {
        // its room with it: a `received` after this could be for the next request with the seq
        self.rooms.remove(&seq);
        self.told_received.remove(&seq);
        self.freed.push(seq);
    }

    /// Time out all requests that are due at `now` and free the seq numbers of timed out requests that passed
    /// [LATE_REPLY_WINDOW].
    pub fn prune(&mut self, now: Instant) {
        while let Some(expired) = self.requests.expire(now) {
            let seq = expired.seq;
            trace!("pruned {seq:?}");
            match expired.waiter {
                Waiter::Call(call) => {
                    if self.request_context {
                        self.cancels.push((seq, call.priority));
                    }
                    call.finish(Err(Error::Timeout));
                }
                Waiter::Forward(tag) => self.forward_failed(tag, Error::Timeout),
            }
            match expired.is_free {
                true => self.free(seq),
                // may still lie in its FIFO: better that than to wait for the late answer that never comes
                false => self.no_room(seq),
            }
        }
        while let Some(seq) = self.requests.release(now) {
            self.free(seq);
        }
        let due = self.rooms.extract_if(|_, until| until.is_due(now));
        for seq in due.map(|(seq, _)| seq).collect::<Vec<_>>() {
            self.no_room(seq);
        }
    }

    /// The request with `seq` takes no room at the device anymore: tx hears it once.
    fn no_room(&mut self, seq: SeqTy) {
        if self.told_received.insert(seq) {
            self.received.push(seq);
        }
    }

    /// Requests whose caller went away (its future dropped) before the answer: cancelled on a device that reads
    /// `Cancel` (SRV-47). Their seq stays in use as a timed out one's, until a late answer or [LATE_REPLY_WINDOW], and
    /// their room at the device (TR-37) until the answer or their own timeout: nothing else says that the request left
    /// the device's FIFO.
    pub fn reap_dropped(&mut self, now: Instant) {
        if !self.request_context {
            return;
        }
        let dropped: Vec<SeqTy> = self
            .requests
            .iter()
            .filter(|(_, waiter)| matches!(waiter, Waiter::Call(c) if c.done_tx.is_closed()))
            .map(|(seq, _)| seq)
            .collect();
        for seq in dropped {
            if let Some(request) = self.requests.abandon(now, seq)
                && let Waiter::Call(call) = &request.waiter
            {
                trace!("caller of {seq:?} went away");
                self.rooms.insert(seq, request.deadline());
                self.cancels.push((seq, call.priority));
            }
        }
    }

    /// `Cancel` requests for the requests that timed out or whose caller went away (SRV-47).
    pub fn take_cancels(&mut self) -> Vec<Vec<u8>> {
        self.cancels
            .drain(..)
            .filter_map(|(seq, priority)| {
                let req = ww_client_server::RequestOwned {
                    seq: UVlq32Backfill(0),
                    priority: priority.to_wire(),
                    context: None,
                    path_kind: PathKindOwned::Absolute { path: vec![] },
                    kind: RequestKindOwned::Cancel {
                        seq: wire_weaver::shrink_wrap::UVlq32(seq),
                    },
                };
                req.to_ww_bytes_owned()
                    .inspect_err(|e| warn!("cancel not serialized: {e:?}"))
                    .ok()
            })
            .collect()
    }

    /// Earliest instant at which [Self::prune] has something to do, None if no requests are outstanding.
    pub fn next_prune_at(&self) -> Option<Instant> {
        let rooms = self.rooms.values().copied();
        self.requests.poll_timeout().into_iter().chain(rooms).min()
    }

    pub fn handle_msg(&mut self, msg: DispatcherMessage) {
        let msg_bytes = match msg {
            DispatcherMessage::Connected | DispatcherMessage::Disconnected => {
                match msg {
                    DispatcherMessage::Connected => {
                        self.is_connected = true;
                    }
                    DispatcherMessage::Disconnected => {
                        self.is_connected = false;
                    }
                    _ => unreachable!(),
                }
                if !self.is_connected {
                    self.cancels.clear();
                    self.cancel_all_requests();
                    for shared in self.positioned.values() {
                        shared.lock().disconnected(self.keep_streams);
                        shared.wake();
                    }
                    // kept ones are registered again when they are resumed
                    self.positioned.clear();
                    for route in self.observe_routes.values() {
                        route.on_disconnected(self.keep_streams);
                    }
                    self.observe_routes.clear();
                    // before their handles see `Disconnected`
                    for sink in self.sinks.drain(..).filter_map(|s| s.upgrade()) {
                        sink.disconnected(self.keep_streams);
                    }
                }
                self.notify_streams();
                return;
            }
            DispatcherMessage::MessageBytes(msg) => msg,
        };
        if msg_bytes.is_empty() {
            warn!("empty ww_client_server::Event received, ignoring");
            return;
        }
        let event = match ww_client_server::Event::from_ww_bytes(msg_bytes) {
            Ok(event) => event,
            Err(e) => {
                warn!(
                    "received malformed ww_client_server::Event: {}:{:02x?} {e:?}",
                    msg_bytes.len(),
                    msg_bytes
                );
                return;
            }
        };
        trace!("received event: {:?}", event);
        if self.forward(msg_bytes, &event) {
            return;
        }
        match event.result {
            Ok(event_kind) => match event_kind {
                EventKind::Value { data } => {
                    let Some(mut call) = self.take_call(event.seq.0) else {
                        return;
                    };
                    if let Some(hook) = call.hook.take()
                        && let Some(reopen) = self.stream_opened(*hook, data.as_slice())
                    {
                        self.reopen_raw(call, reopen);
                        return;
                    }
                    call.finish(Ok(data.as_slice().to_vec()));
                }
                EventKind::Written => {
                    if let Some(call) = self.take_call(event.seq.0) {
                        call.finish(Ok(vec![]));
                    }
                }
                EventKind::StreamData { ref path, .. }
                | EventKind::StreamSideband { ref path, .. } => {
                    // reply to a stream sideband request, routed to the stream, releases the seq here
                    if event.seq.0 != 0
                        && matches!(event_kind, EventKind::StreamSideband { .. })
                        && let Some(call) = self.take_call(event.seq.0)
                    {
                        call.finish(Ok(vec![]));
                    }
                    let ev = match event_kind {
                        EventKind::StreamData { data, .. } => {
                            RawStreamEvent::Data(data.as_slice().to_vec())
                        }
                        EventKind::StreamSideband { sideband, .. } => {
                            RawStreamEvent::Sideband(sideband)
                        }
                        _ => unreachable!(),
                    };
                    let path = path.iter().map(|p| p.unwrap()).collect::<Vec<_>>();
                    if let RawStreamEvent::Sideband(sideband) = &ev
                        && let Some(shared) = self.positioned.get(&path)
                    {
                        shared.lock().on_sideband(*sideband);
                        shared.wake();
                        return;
                    }
                    let mut is_taken = false;
                    if let Some(listeners) = self.stream_handlers.get_mut(&path) {
                        listeners.retain(|l| match l.events.send(ev.clone()) {
                            Ok(()) => {
                                is_taken = true;
                                true
                            }
                            Err(SendError::Gone) => {
                                debug!("dropped subscriber for stream at {:?}", path);
                                false
                            }
                            Err(SendError::Flood { limit }) => {
                                self.overrun = Some(Overrun::StreamFlood {
                                    path: path.iter().map(|p| p.get().0).collect(),
                                    limit,
                                });
                                // it hears that the link went
                                is_taken = true;
                                true
                            }
                        });
                        if listeners.is_empty() {
                            self.stream_handlers.remove(&path);
                        }
                    }
                    // an observed level whose element of a resource array was removed (API-63). Who listens at a
                    // level's path reads the introspection data of the API there, and the `Close` ends that data
                    if !is_taken
                        && let RawStreamEvent::Sideband(ww_client_server::StreamSideband::Close) =
                            ev
                        && let Some(route) = self.observe_routes.remove(&path)
                    {
                        route.on_ended();
                    }
                }
                EventKind::StreamItem { path, head, data } => {
                    let path = path.iter().map(|p| p.unwrap()).collect::<Vec<_>>();
                    match self.positioned.get(&path) {
                        Some(shared) => {
                            let taken = shared.lock().on_item(head, data.as_slice());
                            self.overrun = taken.err();
                            shared.wake();
                        }
                        None => trace!("stream event for {path:?}, which is not open"),
                    }
                }
                EventKind::PropertyUpdate {
                    path,
                    t,
                    missed,
                    sample_times,
                    data,
                } => {
                    let path = path.iter().map(|p| p.unwrap()).collect::<Vec<_>>();
                    match self.observe_routes.get(&path) {
                        Some(route) => route.on_update(
                            crate::event_loop::core::now(),
                            t,
                            sample_times.map(|times| times.iter().collect()),
                            missed.map_or(0, |m| m.get().0),
                            data.as_slice(),
                        ),
                        None => trace!("property update for {path:?}, nobody observes"),
                    }
                }
                EventKind::Queued { wait } => self.request_queued(event.seq.0, wait_of(wait)),
            },
            Err(e) => {
                let Some(mut call) = self.take_call(event.seq.0) else {
                    debug!("remote err: {e:?}");
                    return;
                };
                // a received error holds a typed detail as bytes, so this fails only on a broken invariant
                let owned = match e.make_owned() {
                    Ok(owned) => owned,
                    Err(err) => return call.finish(Err(Error::ShrinkWrap(err))),
                };
                match call.retry.take() {
                    Some(retry) if matches!(e.kind(), ErrorKind::TraitNotFound) => {
                        self.ask_again(call, retry, owned);
                    }
                    _ => {
                        let error = self.remote_error(owned, call.detail.take());
                        call.finish(Err(error));
                    }
                }
            }
        }
    }

    /// The device answered `TraitNotFound`: the request goes out again with the next longer path.
    fn ask_again(
        &mut self,
        call: Call,
        retry: Box<FullRetry>,
        error: ww_client_server::ErrorOwned,
    ) {
        let Call {
            done_tx,
            timeout,
            hook,
            ..
        } = call;
        if let Some(compact) = retry.compact {
            // a device built before the trait got its ww_global id: ask again by crate and trait name
            debug!("TraitNotFound for compact {compact:?}, asking again with GlobalFull");
            self.retries.push((retry, done_tx, timeout, hook));
        } else {
            // a device with introspection resolves no global path (SRV-53): ask with the absolute one
            debug!("TraitNotFound for a GlobalFull path, resolving it from introspection");
            self.absolute_retries.push(AbsoluteRetry {
                bytes: retry.bytes,
                done_tx,
                timeout,
                hook,
                error,
            });
        }
    }

    /// The error a request is answered with: a reply the device refused for being longer than the link's limit
    /// ([REPLY_OVER_LIMIT](ww_client_server::err_seq::REPLY_OVER_LIMIT)) as [Error::MessageTooBig], others as they are.
    ///
    /// A common error is [Error::Common], its typed detail rendered with `detail` (API-80).
    fn remote_error(
        &self,
        e: ww_client_server::ErrorOwned,
        detail: Option<DetailRenderer>,
    ) -> Error {
        match self.message_limit {
            Some(limit)
                if e.err_seq.0 == ww_client_server::err_seq::REPLY_OVER_LIMIT
                    && matches!(e.kind, ww_client_server::ErrorKindOwned::ResponseSerFailed) =>
            {
                Error::MessageTooBig {
                    what: wire_weaver::call::MessageKind::Reply,
                    len: None,
                    limit,
                }
            }
            _ => match CommonReply::new(e, detail) {
                Ok(common) => Error::Common(common),
                Err(e) => Error::RemoteError(e),
            },
        }
    }

    /// The device answered a request that opens a counted or reliable stream. Returns the hook back when the
    /// device declared a codec this host doesn't know (API-55) and the stream is to be opened again with `raw`.
    fn stream_opened(&mut self, hook: StreamOpenHook, bytes: &[u8]) -> Option<StreamOpenHook> {
        let Ok(decoded) = decode_opened(bytes) else {
            return None;
        };
        if let Some(StreamCodec::Unknown(d)) = decoded.codec {
            // the rest of the answer is the newer codec's fields, not the stream function's result
            if hook.raw_reopen.is_some() {
                debug!(
                    "stream opened with codec {d} this host doesn't know, opening it again with raw"
                );
                return Some(hook);
            }
            warn!("stream opened with raw, but the device declared codec {d}: it ends");
            hook.shared.lock().ended();
            hook.shared.wake();
            return None;
        }
        if !(hook.is_open)(bytes) {
            return None;
        }
        let mut inner = hook.shared.lock();
        if inner.closed {
            return None;
        }
        inner.opened(hook.resume, &decoded.opened, decoded.codec);
        let path = inner.path.clone();
        drop(inner);
        hook.shared.wake();
        if let Some(old) = self.positioned.insert(path, hook.shared) {
            // opened again: the old handle gets nothing more
            old.lock().disconnected(false);
            old.wake();
        }
        None
    }

    /// Close the stream `call` opened with a codec this host doesn't know, and send the open again with `raw`
    /// (API-55): the answer to that one goes to whoever waits for this one's.
    fn reopen_raw(&mut self, call: Call, mut hook: StreamOpenHook) {
        let Some(reopen) = hook.raw_reopen.take() else {
            return;
        };
        let retry = Box::new(FullRetry {
            compact: None,
            bytes: reopen.open_raw,
        });
        self.reopens.push((
            reopen.close,
            (retry, call.done_tx, reopen.timeout, Some(Box::new(hook))),
        ));
    }

    /// Sideband the streams' receivers want to send now (`Ack`, `Resend`), as requests.
    pub fn poll_streams(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let epoch = *self.epoch.get_or_insert(now);
        let now_ms = now.saturating_duration_since(epoch).as_millis() as u64;
        self.last_stream_poll = Some(now);
        let mut out = vec![];
        self.positioned.retain(|path, shared| {
            let mut inner = shared.lock();
            if inner.closed {
                return false;
            }
            while let Some(sideband) = inner.poll(now_ms) {
                let kind = RequestKindOwned::StreamSideband { sideband };
                let req = ww_client_server::RequestOwned {
                    seq: UVlq32Backfill(0),
                    priority: ww_client_server::Priority::NORMAL.to_wire(),
                    context: None,
                    path_kind: PathKindOwned::Absolute { path: path.clone() },
                    kind: shared.mount.wrap(kind),
                };
                match req.to_ww_bytes_owned() {
                    Ok(bytes) => out.push(bytes),
                    Err(e) => warn!("stream sideband not serialized: {e:?}"),
                }
            }
            true
        });
        out
    }

    /// When [Self::poll_streams] should run next: reliable streams acknowledge and ask for resends on time.
    pub fn next_stream_poll_at(&self) -> Option<Instant> {
        if !self.is_connected || !self.positioned.values().any(|s| s.lock().is_reliable()) {
            return None;
        }
        Some(
            self.last_stream_poll
                .map_or_else(crate::rt::now, |t| t + STREAM_POLL_INTERVAL),
        )
    }

    /// The device runs the request with `seq` after `wait` (API-66): its timeout runs from then.
    fn request_queued(&mut self, seq: SeqTy, wait: Duration) {
        match self.requests.queued(seq, wait) {
            Queued::For(waiter) => {
                if let Waiter::Call(call) = waiter {
                    call.done_tx.queued();
                }
                self.no_room(seq);
            }
            Queued::Late => {
                if self.rooms.remove(&seq).is_some() {
                    self.no_room(seq);
                }
            }
            Queued::Unknown => warn!("unknown seq: {seq}"),
        }
    }

    /// The call whose answer arrived, its seq freed. A late one frees its seq too.
    fn take_call(&mut self, seq: SeqTy) -> Option<Call> {
        let call = match self.requests.answer(seq) {
            Answer::For(Waiter::Call(call)) => Some(*call),
            // its sink is gone
            Answer::For(Waiter::Forward(_)) => None,
            Answer::Late => {
                debug!("late reply to timed out request {seq}, dropping");
                None
            }
            Answer::Unknown => {
                warn!("unknown seq: {seq}");
                return None;
            }
        };
        self.free(seq);
        call
    }

    fn cancel_all_requests(&mut self) {
        trace!("canceling all requests");
        while let Some((seq, request)) = self.requests.pop() {
            match request.waiter {
                Waiter::Call(call) => call.finish(Err(Error::Disconnected)),
                Waiter::Forward(tag) => self.forward_failed(tag, Error::Disconnected),
            }
            self.free(seq);
        }
        while let Some((seq, _)) = self.requests.pop_late() {
            self.free(seq);
        }
    }

    fn is_connected_as_stream_event(&self) -> RawStreamEvent {
        if self.is_connected {
            RawStreamEvent::Connected
        } else {
            RawStreamEvent::Disconnected
        }
    }

    fn notify_streams(&mut self) {
        let event = self.is_connected_as_stream_event();
        trace!("notifying all streams: {event:?}");
        for (path, listeners) in &mut self.stream_handlers {
            listeners.retain(|l| {
                let keep = l.events.send(event.clone()).is_ok();
                if !keep {
                    debug!("dropped subscriber for stream at {:?}", path);
                }
                keep
            });
        }
    }
}

impl Drop for RxDispatcher {
    fn drop(&mut self) {
        // the event loop is gone: handles see the end once their queue is empty
        for shared in self.positioned.values() {
            shared.lock().attached = false;
            shared.wake();
        }
        for route in self.observe_routes.values() {
            route.on_detached();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::mount_tags::tests::{tag, up};
    use crate::client::mount_tags::{MountFacts, MountTags};
    use crate::client::positioned::PositionedConfig;
    use crate::event_loop::event_queue::event_queue;
    use crate::{AckMode, Commander, DEFAULT_STREAM_QUEUE_BYTES, DEFAULT_WINDOW};
    use tokio::sync::mpsc;
    use ww_client_server::resource_path;

    /// A view of slot 0, whose module `byte` is learned.
    fn view(byte: u8) -> Commander {
        let (cmd_tx, _) = mpsc::channel(1);
        let api = resource_path([0, 1]).to_vec();
        let view = Commander::new(cmd_tx).mount_view(api, MountBinding::default());
        view.remount(MountFacts::of(&MountTags::default(), &up(byte, Some(0))));
        view
    }

    fn binding(view: &Commander) -> MountBinding {
        view.binding(&view.facts())
    }

    fn listen(rx: &mut RxDispatcher, path: Vec<ResourceIndex>, mount: MountBinding) {
        rx.handle_cmd(
            Instant::now(),
            DispatcherCommand::OnStreamEvent {
                path_kind: PathKindOwned::Absolute { path },
                stream_event_tx: event_queue(DEFAULT_STREAM_QUEUE_BYTES).0,
                registered_tx: oneshot::channel().0,
                sink: None,
                mount,
            },
        );
    }

    /// A `Close` at `path` as a device sends it on its own.
    fn close(rx: &mut RxDispatcher, path: &[ResourceIndex]) {
        let mut buf = [0u8; 32];
        let sideband = ww_client_server::StreamSideband::Close;
        let event = ww_client_server::util::ser_stream_sideband_event(&mut buf, 0, path, sideband);
        rx.handle_msg(DispatcherMessage::MessageBytes(event.unwrap()));
    }

    /// The introspection data of a mounted API comes at the path of its root level, and a `Close` ends the data: the
    /// observed level goes on. Once nobody reads such data, a `Close` ends the level (API-63).
    #[test]
    fn the_end_of_introspection_data_ends_no_observed_level() {
        let mut rx = RxDispatcher::default();
        let api = resource_path([0, 1]).to_vec();
        let level = crate::client::observe::tests::level(&api);
        rx.handle_cmd(
            Instant::now(),
            DispatcherCommand::ObserveRoute {
                hook: Box::new(ObserveRouteHook {
                    path: api.clone(),
                    route: level.clone(),
                }),
            },
        );
        let (stream_event_tx, mut data) = event_queue(DEFAULT_STREAM_QUEUE_BYTES);
        rx.handle_cmd(
            Instant::now(),
            DispatcherCommand::OnStreamEvent {
                path_kind: PathKindOwned::Absolute { path: api.clone() },
                stream_event_tx,
                registered_tx: oneshot::channel().0,
                sink: None,
                mount: MountBinding::default(),
            },
        );
        close(&mut rx, &api);
        assert!(!level.is_ended());
        let mut heard = std::iter::from_fn(|| data.try_recv().ok());
        let end = RawStreamEvent::Sideband(ww_client_server::StreamSideband::Close);
        assert!(heard.any(|event| event == end), "the reader hears the end");

        drop(data);
        close(&mut rx, &api);
        assert!(level.is_ended());
    }

    /// Plain streams, sinks and counted streams are known with the tags they were opened with; a resume that moves a
    /// handle to another API moves them too (SRV-129).
    #[test]
    fn open_streams_name_the_api_they_are_of() {
        let mut rx = RxDispatcher::default();
        let old = binding(&view(1));
        listen(
            &mut rx,
            resource_path([7]).to_vec(),
            MountBinding::default(),
        );
        let plain = resource_path([0, 1, 2]).to_vec();
        listen(&mut rx, plain.clone(), old.clone());
        listen(&mut rx, plain, old.clone());
        let counted = resource_path([0, 1, 3]).to_vec();
        let config = PositionedConfig {
            delivery: ww_self::Delivery::Counted,
            ack_mode: AckMode::OnReceive,
            window: DEFAULT_WINDOW,
            queue_bytes: DEFAULT_STREAM_QUEUE_BYTES,
            max_age_us: None,
            compression: false,
        };
        let shared = Shared::in_mount(counted.clone(), config, old.clone());
        rx.positioned.insert(counted, shared);
        let streams = |byte| {
            [
                (vec![0, 1, 2], vec![tag(byte)]),
                (vec![0, 1, 3], vec![tag(byte)]),
                (vec![7], vec![]),
            ]
        };
        assert_eq!(rx.open_streams(), streams(1));

        old.move_to(&binding(&view(2)));
        assert_eq!(rx.open_streams(), streams(2));
    }

    /// The first poll of a reliable stream is due at once on the clock its timer waits on, however far that one is from
    /// the wall clock.
    #[tokio::test(start_paused = true)]
    async fn the_first_stream_poll_is_due_now_on_tokios_clock() {
        let config = PositionedConfig {
            delivery: ww_self::Delivery::Reliable,
            ack_mode: AckMode::OnReceive,
            window: DEFAULT_WINDOW,
            queue_bytes: DEFAULT_STREAM_QUEUE_BYTES,
            max_age_us: None,
            compression: false,
        };
        let mut rx = RxDispatcher::default();
        rx.is_connected = true;
        rx.positioned.insert(vec![], Shared::new(vec![], config));
        tokio::time::advance(Duration::from_secs(3600)).await;
        assert_eq!(rx.next_stream_poll_at(), Some(crate::rt::now()));
    }

    /// A handle of the module before is still around: the path is there with both tags.
    #[test]
    fn a_path_open_for_two_apis_is_there_with_both() {
        let mut rx = RxDispatcher::default();
        let path = resource_path([0, 1, 2]).to_vec();
        listen(&mut rx, path.clone(), binding(&view(1)));
        listen(&mut rx, path, binding(&view(2)));
        assert_eq!(
            rx.open_streams(),
            [(vec![0, 1, 2], vec![tag(1)]), (vec![0, 1, 2], vec![tag(2)]),]
        );
    }
}
