use crate::client::observe::{LevelRoute, ObserveRouteHook};
use crate::client::positioned::Shared;
use crate::client::prepared_stream_open::decode_opened;
use crate::client::sink::SinkLink;
use crate::detail::{CommonReply, DetailRenderer};
use crate::event_loop::command::{ForwardSink, Forwarded, StreamOpenHook};
use crate::event_loop::core::FullRetry;
use crate::event_loop::event_queue::{EventReceiver, EventSender};
use crate::global_paths::AbsoluteRetry;
use crate::{Error, RawStreamEvent, SeqTy};
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use tracing::{debug, trace, warn};
use wire_weaver::Priority;
use wire_weaver::prelude::UVlq32Backfill;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, SerializeShrinkWrapOwned};
use ww_client_server::ResourceIndex;
use ww_client_server::stream::StreamCodec;
use ww_client_server::{ErrorKind, EventKind, PathKindOwned, RequestKindOwned};

pub(crate) type ResponseReceiver = oneshot::Receiver<Result<Vec<u8>, Error>>;

/// Who waits for a request's answer, made `from` the oneshot sender of it.
// `pub` as `Command`'s fields are, not exported: `.into()` makes one
#[derive(Debug)]
pub struct ResponseSender {
    done: oneshot::Sender<Result<Vec<u8>, Error>>,
    /// Told when the device keeps a timed request until its time (API-66), dropped with the answer otherwise.
    queued: Option<oneshot::Sender<()>>,
}

impl ResponseSender {
    /// The answer goes to the first receiver, that the request waits for its time to the second.
    pub(crate) fn with_queued() -> (Self, ResponseReceiver, oneshot::Receiver<()>) {
        let (done, done_rx) = oneshot::channel();
        let (queued, queued_rx) = oneshot::channel();
        let sender = ResponseSender {
            done,
            queued: Some(queued),
        };
        (sender, done_rx, queued_rx)
    }

    pub(crate) fn send(self, answer: Result<Vec<u8>, Error>) -> Result<(), Result<Vec<u8>, Error>> {
        self.done.send(answer)
    }

    /// Nobody waits for the answer anymore.
    pub(crate) fn is_closed(&self) -> bool {
        self.done.is_closed()
    }

    fn queued(&mut self) {
        if let Some(queued) = self.queued.take() {
            // nobody asked whether the request waits
            _ = queued.send(());
        }
    }
}

impl From<oneshot::Sender<Result<Vec<u8>, Error>>> for ResponseSender {
    fn from(done: oneshot::Sender<Result<Vec<u8>, Error>>) -> Self {
        ResponseSender { done, queued: None }
    }
}

pub(crate) type StreamUpdateSender = EventSender;
pub(crate) type StreamUpdateReceiver = EventReceiver;

const IGNORE_TIMER_DURATION: Duration = Duration::from_millis(1);

/// How often reliable streams' receivers are polled for `Ack` / `Resend` (they decide when to send).
const STREAM_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// The seq of a timed out request stays in use until a reply to it arrives or this long after it was sent
/// (or until its own timeout, if longer), so that a late reply is not taken for the answer to a new request
/// with the same seq.
pub(crate) const LATE_REPLY_WINDOW: Duration = Duration::from_secs(10);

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
    },
    ObserveRoute {
        hook: Box<ObserveRouteHook>,
    },
}

/// A sent request that waits for its answer.
struct Waiting {
    done_tx: ResponseSenderWrapper,
    prune_at: Instant,
    /// End of [LATE_REPLY_WINDOW], or [Self::prune_at] when that is later
    release_at: Instant,
    /// Its `Cancel` goes out with the same one: sorted by priority on the way, it never overtakes the request
    priority: Priority,
}

/// A request that nobody waits for anymore, whose seq a late reply may still name.
struct Late {
    /// The seq is free from then, or from the late reply on
    release_at: Instant,
    /// The caller went away before the timeout: until then, or the reply, the request takes its room at the device
    /// (TR-37). `None`: it takes none.
    room_until: Option<Instant>,
}

impl Late {
    /// One that takes no room.
    fn until(release_at: Instant) -> Self {
        Late {
            release_at,
            room_until: None,
        }
    }

    /// When [RxDispatcher::prune] has something to do for it.
    fn next_at(&self) -> Instant {
        self.room_until
            .map_or(self.release_at, |at| at.min(self.release_at))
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
    /// Waiting for an answer, by seq.
    response_map: HashMap<SeqTy, Waiting>,
    /// Requests that open a counted or reliable stream, by seq
    stream_opens: HashMap<SeqTy, Box<StreamOpenHook>>,
    /// Requests with a `GlobalCompact` path, by seq: the same request with a `GlobalFull` path and the timeout
    full_retries: HashMap<SeqTy, (Box<FullRetry>, Duration)>,
    /// Renderers of the typed common-error details of requests, by seq (API-80): the API's they were sent to.
    details: HashMap<SeqTy, DetailRenderer>,
    /// Requests the device answered `TraitNotFound` to with a compact path, to be sent again by tx with
    /// [Self::take_retries]
    retries: Vec<Retry>,
    /// Streams the device opened with a codec this host doesn't know (API-55): their close, then the open again
    /// with `raw`, [Self::take_reopens]
    reopens: Vec<(Vec<u8>, Option<Retry>)>,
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
    /// Requests that timed out or whose caller went away: their seq is not freed until a late reply arrives or
    /// [LATE_REPLY_WINDOW] ends.
    timed_out: HashMap<SeqTy, Late>,
    stream_handlers: HashMap<Vec<ResourceIndex>, Vec<StreamUpdateSender>>,
    /// Sinks registered on this connection, told when it goes and whether they are kept
    sinks: Vec<Weak<SinkLink>>,
    /// Observed trait levels, by path (CLT-28)
    observe_routes: HashMap<Vec<ResourceIndex>, Arc<dyn LevelRoute>>,
    /// Forwarded requests waiting for their (last) answer (`Command::Forward`): tag, timeout instant and
    /// [LATE_REPLY_WINDOW] end, by seq.
    forwards: HashMap<SeqTy, (u64, Instant, Instant)>,
    /// `Command::ForwardSink`: answers to forwarded requests and events with seq 0 go here, raw
    pub(crate) forward_sink: Option<Box<dyn ForwardSink>>,
    /// Seq numbers whose requests completed, were cancelled or timed out and passed [LATE_REPLY_WINDOW] since the
    /// last [Self::take_freed].
    /// The tx side allocates seq numbers and needs to know when they can be reused.
    freed: Vec<SeqTy>,
    /// Requests that take no room at the device anymore while their seq stays in use, since the last
    /// [Self::take_received]: it keeps them until their time, or they timed out.
    received: Vec<SeqTy>,
    /// Both sides' limits of the current link, from link setup: a reply the device refused for its length is
    /// answered with [Error::MessageTooBig] naming them
    pub(crate) message_limit: Option<crate::MessageLimit>,
}

/// The wait of an [EventKind::Queued].
fn wait_of(wait: ww_si::Millis<wire_weaver::shrink_wrap::UVlq32>) -> Duration {
    Duration::from_millis(wait.get().0.into())
}

struct ResponseSenderWrapper(Option<ResponseSender>);

/// A request to send again (with a `GlobalFull` path, or a stream's open with `raw`): the request, its response
/// sender, timeout and stream hook.
pub(crate) type Retry = (
    Box<FullRetry>,
    ResponseSender,
    Duration,
    Option<Box<StreamOpenHook>>,
);

impl ResponseSenderWrapper {
    fn send(&mut self, r: Result<Vec<u8>, Error>) -> Result<(), ()> {
        if let Some(tx) = self.0.take() {
            tx.send(r).map_err(|_| ())
        } else {
            Err(())
        }
    }
}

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
            } => {
                if self.respond_later(now, seq, done_tx, timeout, priority) {
                    if let Some(hook) = hook {
                        self.stream_opens.insert(seq, hook);
                    }
                    if let Some(retry) = retry {
                        self.full_retries.insert(seq, (retry, timeout));
                    }
                    if let Some(detail) = detail {
                        self.details.insert(seq, detail);
                    }
                }
            }
            DispatcherCommand::OnStreamEvent {
                path_kind,
                stream_event_tx,
                registered_tx,
                sink,
            } => {
                if let Some(sink) = sink {
                    self.sinks.retain(|s| s.strong_count() > 0);
                    self.sinks.push(Arc::downgrade(&sink));
                }
                if let PathKindOwned::Absolute { path } = path_kind {
                    // a listener also gets the connection state as its first event
                    _ = stream_event_tx.send(self.is_connected_as_stream_event());
                    let listeners = self.stream_handlers.entry(path).or_default();
                    listeners.push(stream_event_tx);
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
        let prune_at = now + timeout;
        let release_at = prune_at.max(now + LATE_REPLY_WINDOW);
        self.forwards.insert(seq, (tag, prune_at, release_at));
        if let Some(sink) = &mut self.forward_sink {
            sink.sent(tag, seq);
        }
    }

    /// Tell the forward sink that the request with `tag` won't be answered.
    pub fn forward_failed(&mut self, tag: u64, error: Error) {
        if let Some(sink) = &mut self.forward_sink {
            sink.forward(Forwarded::Failed { tag, error });
        }
    }

    /// An event for the forward sink: an answer to a forwarded request, or anything with seq 0. Whether it was.
    fn forward(&mut self, msg_bytes: &[u8], event: &ww_client_server::Event<'_>) -> bool {
        let Some(sink) = &mut self.forward_sink else {
            return false;
        };
        let seq = event.seq.0;
        if seq == 0 {
            sink.forward(Forwarded::Event(msg_bytes.to_vec()));
            return true;
        }
        let Some((tag, prune_at, release_at)) = self.forwards.get_mut(&seq) else {
            return false;
        };
        if let Ok(EventKind::Queued { wait }) = &event.result {
            self.received.push(seq);
            *prune_at += wait_of(*wait);
            *release_at += wait_of(*wait);
        }
        // stream data under the request's seq (introspection) and a timed request's `Queued` come before the answer
        let last = !matches!(
            event.result,
            Ok(EventKind::StreamData { .. }
                | EventKind::StreamItem { .. }
                | EventKind::PropertyUpdate { .. }
                | EventKind::Queued { .. })
        );
        sink.forward(Forwarded::Reply {
            tag: *tag,
            event: msg_bytes.to_vec(),
            last,
        });
        if last {
            self.forwards.remove(&seq);
            self.freed.push(seq);
        }
        true
    }

    /// Paths of the streams with a listener or open as counted / reliable ones, sorted (CLT-44 link residual).
    pub fn open_stream_paths(&self) -> Vec<Vec<u32>> {
        let mut paths: Vec<Vec<u32>> = self
            .stream_handlers
            .iter()
            .filter(|(_, l)| !l.is_empty())
            .map(|(p, _)| p)
            .chain(self.positioned.keys())
            .map(|p| p.iter().map(|n| n.get().0).collect())
            .collect();
        paths.sort();
        paths.dedup();
        paths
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
            .forwards
            .iter()
            .map(|(seq, (tag, ..))| (*seq, *tag))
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
        fn moved<V>(
            from: &mut HashMap<SeqTy, V>,
            map: &HashMap<SeqTy, SeqTy>,
        ) -> HashMap<SeqTy, V> {
            from.drain()
                .filter_map(|(seq, v)| map.get(&seq).map(|device| (*device, v)))
                .collect()
        }
        let mut waiting = HashMap::new();
        for (seq, mut request) in self.response_map.drain() {
            match map.get(&seq) {
                Some(device) => _ = waiting.insert(*device, request),
                None => _ = request.done_tx.send(Err(Error::Disconnected)),
            }
        }
        self.response_map = waiting;
        self.stream_opens = moved(&mut self.stream_opens, map);
        self.full_retries = moved(&mut self.full_retries, map);
        self.details = moved(&mut self.details, map);
        self.timed_out = moved(&mut self.timed_out, map);
        for seq in late {
            self.timed_out
                .insert(*seq, Late::until(now + LATE_REPLY_WINDOW));
        }
        self.cancels = self
            .cancels
            .iter()
            .filter_map(|(seq, priority)| Some((*map.get(seq)?, *priority)))
            .collect();
        // tunnel seqs: the device's seqs in flight are the tx side's now
        self.freed.clear();
        self.received.clear();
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
    pub fn take_reopens(&mut self) -> Vec<(Vec<u8>, Option<Retry>)> {
        std::mem::take(&mut self.reopens)
    }

    /// Requests to send again with an absolute path, since the last call.
    pub fn take_absolute_retries(&mut self) -> Vec<AbsoluteRetry> {
        std::mem::take(&mut self.absolute_retries)
    }

    fn respond_later(
        &mut self,
        now: Instant,
        seq: SeqTy,
        done_tx: ResponseSender,
        timeout: Duration,
        priority: Priority,
    ) -> bool {
        if seq == 0 {
            _ = done_tx.send(Err(Error::User(
                "Requests with seq == 0 will not be answered".into(),
            )));
            return false;
        }
        if !self.is_connected {
            _ = done_tx.send(Err(Error::Disconnected));
            return false;
        }
        let prune_at = now + timeout;
        let release_at = prune_at.max(now + LATE_REPLY_WINDOW);
        let replaced = self.response_map.insert(
            seq,
            Waiting {
                done_tx: ResponseSenderWrapper(Some(done_tx)),
                prune_at,
                release_at,
                priority,
            },
        );
        if let Some(mut replaced) = replaced {
            _ = replaced.done_tx.send(Err(Error::User(
                "Seq used for this request was used again".into(),
            )));
            // the seq is still in use by the new request, so it is not freed here
        }
        self.stream_opens.remove(&seq);
        self.full_retries.remove(&seq);
        self.details.remove(&seq);
        true
    }

    /// Time out all requests that are due at `now` (or within [IGNORE_TIMER_DURATION] of it) and free the seq numbers
    /// of timed out requests that passed [LATE_REPLY_WINDOW].
    pub fn prune(&mut self, now: Instant) {
        let is_due = |at: &Instant| at.saturating_duration_since(now) < IGNORE_TIMER_DURATION;
        let due: Vec<SeqTy> = self
            .response_map
            .iter()
            .filter(|(_, request)| is_due(&request.prune_at))
            .map(|(seq, _)| *seq)
            .collect();
        for seq in due {
            self.stream_opens.remove(&seq);
            self.full_retries.remove(&seq);
            self.details.remove(&seq);
            if let Some(mut request) = self.response_map.remove(&seq) {
                let release_at = request.release_at;
                _ = request.done_tx.send(Err(Error::Timeout));
                trace!("pruned {seq:?}");
                if self.request_context {
                    self.cancels.push((seq, request.priority));
                }
                if is_due(&release_at) {
                    self.freed.push(seq);
                } else {
                    // may still lie in its FIFO: better that than to wait for the late answer that never comes
                    self.received.push(seq);
                    self.timed_out.insert(seq, Late::until(release_at));
                }
            }
        }
        let due: Vec<SeqTy> = self
            .forwards
            .iter()
            .filter(|(_, (_, prune_at, _))| is_due(prune_at))
            .map(|(seq, _)| *seq)
            .collect();
        for seq in due {
            if let Some((tag, _, release_at)) = self.forwards.remove(&seq) {
                self.forward_failed(tag, Error::Timeout);
                if is_due(&release_at) {
                    self.freed.push(seq);
                } else {
                    self.received.push(seq);
                    self.timed_out.insert(seq, Late::until(release_at));
                }
            }
        }
        self.timed_out.retain(|seq, late| {
            let keep = !is_due(&late.release_at);
            if !keep {
                // its room with it: a `received` after this could be for the next request with the seq
                self.freed.push(*seq);
            } else if late.room_until.take_if(|at| is_due(at)).is_some() {
                self.received.push(*seq);
            }
            keep
        });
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
            .response_map
            .iter()
            .filter(|(_, request)| {
                let done_tx = request.done_tx.0.as_ref();
                done_tx.is_some_and(|tx| tx.is_closed())
            })
            .map(|(seq, _)| *seq)
            .collect();
        for seq in dropped {
            self.stream_opens.remove(&seq);
            self.full_retries.remove(&seq);
            self.details.remove(&seq);
            if let Some(request) = self.response_map.remove(&seq) {
                trace!("caller of {seq:?} went away");
                let late = Late {
                    release_at: request.prune_at.max(now + LATE_REPLY_WINDOW),
                    room_until: Some(request.prune_at),
                };
                self.timed_out.insert(seq, late);
                self.cancels.push((seq, request.priority));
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
        self.response_map
            .values()
            .map(|request| request.prune_at)
            .chain(self.forwards.values().map(|(_, prune_at, _)| *prune_at))
            .chain(self.timed_out.values().map(Late::next_at))
            .min()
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
                    if let Some(hook) = self.stream_opens.remove(&event.seq.0)
                        && let Some(reopen) = self.stream_opened(*hook, data.as_slice())
                    {
                        self.reopen_raw(event.seq.0, reopen);
                        return;
                    }
                    if let Some(mut done_tx) = self.take_response(event.seq.0) {
                        let return_or_value_bytes = data.as_slice().to_vec();
                        if done_tx.send(Ok(return_or_value_bytes)).is_err() {
                            debug!("nobody is waiting for the reply to {:?}", &event.seq);
                        }
                    } else {
                        self.unexpected_reply(event.seq.0);
                    }
                }
                EventKind::Written => {
                    if let Some(mut done_tx) = self.take_response(event.seq.0) {
                        if done_tx.send(Ok(vec![])).is_err() {
                            debug!("nobody is waiting for the reply to {:?}", &event.seq);
                        }
                    } else {
                        self.unexpected_reply(event.seq.0);
                    }
                }
                EventKind::StreamData { ref path, .. }
                | EventKind::StreamSideband { ref path, .. } => {
                    if event.seq.0 != 0 && matches!(event_kind, EventKind::StreamSideband { .. }) {
                        // reply to a stream sideband request, routed to the stream, releases the seq here
                        if let Some(mut done_tx) = self.take_response(event.seq.0) {
                            _ = done_tx.send(Ok(vec![]));
                        } else {
                            self.unexpected_reply(event.seq.0);
                        }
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
                    // an observed level whose element of a resource array was removed (API-63)
                    if let RawStreamEvent::Sideband(ww_client_server::StreamSideband::Close) = &ev
                        && let Some(route) = self.observe_routes.remove(&path)
                    {
                        route.on_ended();
                        return;
                    }
                    if let Some(listeners) = self.stream_handlers.get_mut(&path) {
                        listeners.retain(|tx| {
                            let keep = tx.send(ev.clone()).is_ok();
                            if !keep {
                                debug!("dropped subscriber for stream at {:?}", path);
                            }
                            keep
                        });
                        if listeners.is_empty() {
                            self.stream_handlers.remove(&path);
                        }
                    }
                }
                EventKind::StreamItem { path, head, data } => {
                    let path = path.iter().map(|p| p.unwrap()).collect::<Vec<_>>();
                    match self.positioned.get(&path) {
                        Some(shared) => {
                            shared.lock().on_item(head, data.as_slice());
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
                let seq = event.seq.0;
                // a received error holds a typed detail as bytes, so this fails only on a broken invariant
                let owned = match e.make_owned() {
                    Ok(owned) => owned,
                    Err(err) => {
                        if let Some(mut done_tx) = self.take_response(seq) {
                            _ = done_tx.send(Err(Error::ShrinkWrap(err)));
                        }
                        return;
                    }
                };
                if matches!(e.kind(), ErrorKind::TraitNotFound)
                    && let Some((retry, timeout)) = self.full_retries.remove(&seq)
                    && let Some(mut done_tx) = self.take_response(seq)
                    && let Some(done_tx) = done_tx.0.take()
                {
                    let hook = self.stream_opens.remove(&seq);
                    if let Some(compact) = retry.compact {
                        // a device built before the trait got its ww_global id: ask again by crate and trait name
                        debug!(
                            "TraitNotFound for compact {compact:?}, asking again with GlobalFull"
                        );
                        self.retries.push((retry, done_tx, timeout, hook));
                    } else {
                        // a device with introspection resolves no global path (SRV-53): ask with the absolute one
                        debug!(
                            "TraitNotFound for a GlobalFull path, resolving it from introspection"
                        );
                        self.absolute_retries.push(AbsoluteRetry {
                            bytes: retry.bytes,
                            done_tx,
                            timeout,
                            hook,
                            error: owned,
                        });
                    }
                } else if let Some((mut done_tx, detail)) = self.take_answer(seq) {
                    _ = done_tx.send(Err(self.remote_error(owned, detail)));
                } else {
                    self.unexpected_reply(event.seq.0);
                    debug!("remote err: {e:?}");
                }
            }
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

    /// Close the stream the request `seq` opened with a codec this host doesn't know, and send the open again with
    /// `raw` (API-55): the answer to that one goes to whoever waits for `seq`'s.
    fn reopen_raw(&mut self, seq: SeqTy, mut hook: StreamOpenHook) {
        let Some(reopen) = hook.raw_reopen.take() else {
            return;
        };
        let Some(done_tx) = self.take_response(seq).and_then(|mut w| w.0.take()) else {
            // nobody waits for the open anymore: closing it is enough
            self.reopens.push((reopen.close, None));
            return;
        };
        let retry = Box::new(FullRetry {
            compact: None,
            bytes: reopen.open_raw,
        });
        self.reopens.push((
            reopen.close,
            Some((retry, done_tx, reopen.timeout, Some(Box::new(hook)))),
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
                let req = ww_client_server::RequestOwned {
                    seq: UVlq32Backfill(0),
                    priority: ww_client_server::Priority::NORMAL.to_wire(),
                    context: None,
                    path_kind: PathKindOwned::Absolute { path: path.clone() },
                    kind: RequestKindOwned::StreamSideband { sideband },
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
                .map_or_else(Instant::now, |t| t + STREAM_POLL_INTERVAL),
        )
    }

    /// The device runs the request with `seq` after `wait` (API-66): its timeout runs from then.
    fn request_queued(&mut self, seq: SeqTy, wait: Duration) {
        if let Some(request) = self.response_map.get_mut(&seq) {
            request.prune_at += wait;
            request.release_at += wait;
            if let Some(done_tx) = &mut request.done_tx.0 {
                done_tx.queued();
            }
            self.received.push(seq);
        } else if let Some(late) = self.timed_out.get_mut(&seq) {
            late.release_at += wait;
            if late.room_until.take().is_some() {
                self.received.push(seq);
            }
        } else {
            warn!("unknown seq: {seq}");
        }
    }

    fn take_response(&mut self, seq: SeqTy) -> Option<ResponseSenderWrapper> {
        self.take_answer(seq).map(|(done_tx, _)| done_tx)
    }

    /// [Self::take_response] with the renderer of the request's typed common-error details (API-80).
    fn take_answer(
        &mut self,
        seq: SeqTy,
    ) -> Option<(ResponseSenderWrapper, Option<DetailRenderer>)> {
        self.full_retries.remove(&seq);
        let detail = self.details.remove(&seq);
        let request = self.response_map.remove(&seq)?;
        self.freed.push(seq);
        Some((request.done_tx, detail))
    }

    /// Reply to a request that is not waited for: either a late reply to a timed out one, whose seq can be reused
    /// now, or an unknown seq.
    fn unexpected_reply(&mut self, seq: SeqTy) {
        if self.timed_out.remove(&seq).is_some() {
            debug!("late reply to timed out request {seq}, dropping");
            self.freed.push(seq);
        } else {
            warn!("unknown seq: {seq}");
        }
    }

    fn cancel_all_requests(&mut self) {
        trace!("canceling all requests");
        self.stream_opens.clear();
        self.full_retries.clear();
        self.details.clear();
        for (seq, mut request) in self.response_map.drain() {
            _ = request.done_tx.send(Err(Error::Disconnected));
            self.freed.push(seq);
        }
        let forwards: Vec<_> = self.forwards.drain().collect();
        for (seq, (tag, _, _)) in forwards {
            self.forward_failed(tag, Error::Disconnected);
            self.freed.push(seq);
        }
        self.freed
            .extend(self.timed_out.drain().map(|(seq, _)| seq));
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
            listeners.retain(|tx| {
                let keep = tx.send(event.clone()).is_ok();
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
