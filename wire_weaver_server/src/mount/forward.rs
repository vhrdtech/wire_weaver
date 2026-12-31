//! A front connection's side of its mount slots (SRV-78): a link of its own to each mounted backend it uses, the
//! requests under a slot sent on, the backend's events sent back with the slot's path in front.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::{pending, poll_fn};

use futures_util::future::{select, select_all};
use futures_util::pin_mut;
use wire_weaver::grow::GrowBuffer;
use wire_weaver::shrink_wrap::RefBox;
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrap, Error as ShrinkWrapError, SerializeShrinkWrap, UVlq32, UVlq32Backfill,
};
use wire_weaver::ww_api::mount::{LoadCount, MountPresenceOwned};
use wire_weaver::ww_version::WireVersion;
use wire_weaver::{CallContext, EventOut, EventWriter, MessageSink, Priority, Route};
use ww_client_server::forwarded::forwarded_context;
use ww_client_server::mount::{
    ApiTag, MountAnswer, MountPrefix, MountRequest, RewriteError, request_at,
};
use ww_client_server::{
    Error, ErrorKind, Event, EventKind, PathKind, Request, RequestKind, ResourceIndex,
    StreamSideband, err_seq,
};
use ww_device::{Clock, Instant};

use super::connect::Connect;
use super::link::{BackendLink, LinkDown, LinkEvent, LinkParams};
use super::table::{MountEvent, Mounts, ids};
use crate::Connection;
use crate::fanout::Subscription;

/// Requests of one front connection that may wait for a backend's link to come up; more are refused `Overloaded`.
const WAITING_MAX: usize = 64;
/// Requests of one front connection sent on to one backend and not answered yet; more are refused `Overloaded`.
const IN_FLIGHT_MAX: usize = 256;
/// Streams opened and trait levels observed under one slot that a front connection tracks, to close them when the
/// backend goes.
const CLOSABLE_MAX: usize = 256;
/// The longest id of a path on the wire.
const PATH_ID_LEN_MAX: usize = 6;

/// What a front connection does with its mount slots: hold it in the connection's backend, send each request of a
/// slot's handler on with [forward](Self::forward), and give it the backend's turns ([wait](Self::wait),
/// [next_wake](Self::next_wake), [poll](Self::poll), [cancel](Self::cancel), [end](Self::end)).
///
/// ```ignore
/// fn hub_request(&mut self, cx: &mut Context<'_, impl EventOut>, request: MountRequest<'_, '_>) -> MountAnswer<'_> {
///     self.mounts.forward(cx.call(), &request)
/// }
///
/// impl Backend for Tv {
///     async fn wait(&mut self) { self.mounts.wait().await }
///     fn next_wake(&mut self, _now: Instant) -> Option<Instant> { self.mounts.next_wake() }
///     async fn poll(&mut self, out: &mut EventWriter<'_, impl MessageSink>, _medium: (), _now: Instant) {
///         for event in self.mounts.poll(out).await {
///             if let MountEvent::Presence { .. } = event { self.mark_changed_hub_presence(); }
///         }
///     }
///     fn cancel(&mut self, seq: u32) { self.mounts.cancel(seq) }
///     async fn end(&mut self) { self.mounts.end().await }
/// }
/// ```
///
/// Each slot gets a link of its own, opened by the first request under it and kept while the backend is up: seqs
/// pass through unchanged. While it comes up, requests wait (at most 64). When the backend goes, every
/// request it didn't answer is answered `Unavailable`, and every stream opened and every trait level observed under
/// the slot gets a `Close` sideband at its path, which ends the client's stream or observers.
///
/// A request built for another API than the backend's isn't sent to it (SRV-129): it is answered `MountChanged`. Each
/// link checks the backend's API again before anything goes out on it, by its hash. A backend that tells no hash is
/// known by its crate and version alone: another build of the same version, in its place before the mount table
/// noticed, is taken for the old one.
///
/// A backend replaced while requests waited for the link ran none of them. They are answered `MountChanged` when the
/// other API is known by then, else `Unavailable`: whether the link or the table notices first decides that. Requests
/// that went out on the link are answered `Unavailable`, as they may have run.
///
/// A commit can name the load of the slot that its values were staged in, as [presence](Self::presence) announces it. It
/// goes to that load only, also when it waits for the link: once the table knows of another load, the commit is answered
/// `MountChanged`.
///
/// Values staged through a link go with it when it fails: the backend may have started again, and one that lives on may
/// keep them for each connection. After a link that took a write, a commit that names the load of that time is answered
/// `MountChanged`, and the slot counts another load for this front connection. The other connections have links of
/// their own, so their count stays.
pub struct Forwarder<C: Connect, K: Clock> {
    mounts: Mounts<C>,
    clock: K,
    events: Subscription<MountEvent>,
    /// Table changes received in [wait](Self::wait), for the next [poll](Self::poll).
    changes: Vec<MountEvent>,
    /// The table changed more than the queue held: every link is checked.
    lagged: bool,
    /// The front connection's limit and model.
    message_len_max: usize,
    model_wire: Option<WireVersion>,
    links: BTreeMap<Vec<u32>, FrontLink<C>>,
    /// What this connection lost with links that failed, by slot: one entry for each slot where that happened.
    losses: BTreeMap<Vec<u32>, Losses>,
    /// Errors this side answers with itself, sent in the next [poll](Self::poll).
    answers: VecDeque<(u32, Route, u32, ErrorKind<'static>)>,
    /// Paths (the front's) of streams and trait levels whose backend is gone, sent a `Close` in the next
    /// [poll](Self::poll).
    closes: Vec<Vec<u32>>,
    /// Requests and events are rewritten here.
    buf: GrowBuffer,
}

/// What one front connection lost in one slot with its own links.
struct Losses {
    /// [Up::id](super::table::Up::id) of the backend whose link failed with values that a commit may still count on.
    untold: Option<u64>,
    /// Added to the load of the table: one more for each loss that a commit was refused for.
    told: LoadCount,
}

/// One front connection's link to one slot's backend.
struct FrontLink<C: Connect> {
    link: BackendLink<C>,
    /// Which time the slot's backend came up this link belongs to: another one makes it stale.
    up: u64,
    /// The tag of the API its requests were built for.
    tag: ApiTag,
    prefix: MountPrefix<Vec<ResourceIndex>>,
    /// The backend reads request contexts and cancels.
    reads_context: bool,
    /// The longest request the backend takes.
    message_len_max: usize,
    /// Requests sent on and not answered yet, with the route of their replies.
    in_flight: BTreeMap<u32, Route>,
    opened: Opened,
    writes: Writes,
    /// Seqs of the commits that name the slot's load and came before the link was up. At most [WAITING_MAX].
    commits: BTreeSet<u32>,
}

/// The streams open and the trait levels observed under one slot: each is sent a `Close` sideband when the backend
/// goes. Paths are the front's.
#[derive(Default)]
struct Opened {
    /// The link came up, so what waited for it went to the backend.
    was_up: bool,
    /// Requests that still wait for the link: they open and close nothing until it is up. At most [WAITING_MAX], as
    /// the requests themselves.
    held: Vec<Held>,
    paths: BTreeSet<Vec<u32>>,
}

/// Whether values may be staged at the backend through one link.
#[derive(Default)]
struct Writes {
    /// A write came before the link was up. When the link never comes up, its answer says that it didn't run.
    waited: bool,
    /// A write went to the backend, or nothing tells the client that it didn't.
    sent: bool,
}

impl Writes {
    /// A write was given to the link, which `was_up`, under `seq`: 0 gets no answer.
    fn given(&mut self, seq: u32, was_up: bool) {
        if was_up || seq == 0 {
            self.sent = true;
        } else {
            self.waited = true;
        }
    }

    /// The link came up: what waited for it went out.
    fn link_up(&mut self) {
        self.sent |= self.waited;
    }
}

/// A request that waits for the link, by what it does at its path.
struct Held {
    seq: u32,
    path: Vec<u32>,
    effect: Effect,
}

/// What a request does to the stream or the trait level at its path.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
    Opens,
    Closes,
}

impl Effect {
    /// The effect of a request of `kind`, `None` for one that opens and closes nothing.
    fn of(kind: &RequestKind<'_>) -> Option<Self> {
        match kind {
            RequestKind::StreamOpen { .. }
            | RequestKind::StreamSideband {
                sideband: StreamSideband::Open,
            } => Some(Effect::Opens),
            RequestKind::StreamSideband {
                sideband: StreamSideband::Close,
            } => Some(Effect::Closes),
            RequestKind::Observe { cfg } => {
                // `entries: [], patch: false` stops observing the level; one that doesn't decode may start it
                let stops = cfg
                    .read()
                    .is_ok_and(|cfg| cfg.entries.is_empty() && !cfg.patch);
                Some(if stops { Effect::Closes } else { Effect::Opens })
            }
            _ => None,
        }
    }
}

impl Opened {
    /// The request `seq` with `effect` at `path` was given to the link.
    fn sent(&mut self, seq: u32, path: Vec<u32>, effect: Effect) {
        if self.was_up {
            self.apply(path, effect);
        } else {
            self.held.push(Held { seq, path, effect });
        }
    }

    fn apply(&mut self, path: Vec<u32>, effect: Effect) {
        match effect {
            Effect::Opens if self.paths.len() < CLOSABLE_MAX => {
                self.paths.insert(path);
            }
            Effect::Opens => {}
            Effect::Closes => {
                self.paths.remove(&path);
            }
        }
    }

    /// The link came up: what waited for it went out.
    fn link_up(&mut self) {
        self.was_up = true;
        for held in std::mem::take(&mut self.held) {
            self.apply(held.path, held.effect);
        }
    }

    /// The request `seq` was cancelled while it waited for the link.
    fn cancelled(&mut self, seq: u32) {
        self.held.retain(|held| held.seq != seq);
    }

    /// The paths to close now that the backend is gone. A request that still waited opened nothing, and its answer
    /// says so; only one without a seq, which gets no answer, is told by the `Close`.
    fn into_closes(mut self) -> BTreeSet<Vec<u32>> {
        for held in std::mem::take(&mut self.held) {
            if held.seq == 0 || held.effect == Effect::Closes {
                self.apply(held.path, held.effect);
            }
        }
        self.paths
    }
}

impl<C: Connect, K: Clock> Forwarder<C, K> {
    /// The forwarder of the front connection `connection`: links to the backends of `mounts` take its message limit
    /// and the client's model, so that what they answer fits it and reads for it.
    pub fn new<P>(mounts: &Mounts<C>, connection: &Connection<P>, clock: K) -> Self {
        Forwarder {
            events: mounts.subscribe(),
            mounts: mounts.clone(),
            clock,
            changes: Vec::new(),
            lagged: false,
            message_len_max: connection.message_len_max,
            model_wire: connection
                .client_version
                .as_ref()
                .and_then(|version| version.model_wire),
            links: BTreeMap::new(),
            losses: BTreeMap::new(),
            answers: VecDeque::new(),
            closes: Vec::new(),
            buf: GrowBuffer::new(connection.message_len_max),
        }
    }

    /// Presence of the slot whose `api` is at `api_path`, for this front connection: a slot's `presence` handler answers
    /// it. The load in it counts the backends that came up there and what this connection lost with links of its own, so
    /// it differs between connections. A loss that is told is a [MountEvent::Presence] of the next [poll](Self::poll).
    pub fn presence(&self, api_path: &[ResourceIndex]) -> MountPresenceOwned {
        let mut presence = self.mounts.backend_presence(api_path);
        if let MountPresenceOwned::Up {
            load: Some(load), ..
        } = &mut presence
        {
            *load = self.count(&ids(api_path), *load);
        }
        presence
    }

    /// The load that this connection knows the slot `key` by when the table counts `load`.
    fn count(&self, key: &[u32], load: LoadCount) -> LoadCount {
        let told = self.losses.get(key).map_or(0, |losses| losses.told.0);
        LoadCount(load.0.wrapping_add(told))
    }

    /// Send `request` on to the backend mounted at its slot; for a slot's `<slot>_request` handler, with its
    /// `cx.call()`. `Unavailable` when nothing is up there; `Changed` when the request was built for another API than
    /// the one there, or doesn't say for which, except an `Introspect` of the whole API, and when it is a commit for
    /// another load of the slot, or for values that went with a failed link. Errors found on the way (too
    /// long, too many waiting) are answered in the next [poll](Self::poll).
    ///
    /// The request goes with `call.peer`, the client as this server sees it, in its context's `forwarded_for`
    /// (SRV-79): whatever the client put there is replaced. A backend that trusts this server's connections
    /// (`Server::trust_forwarders`) serves it as that client's; one that doesn't, or doesn't read contexts, as this
    /// server's.
    pub fn forward(
        &mut self,
        call: &CallContext,
        request: &MountRequest<'_, '_>,
    ) -> MountAnswer<'static> {
        let Some(prefix) = request.prefix() else {
            return MountAnswer::Unavailable;
        };
        let key = ids(&prefix);
        let Some((connector, options, up)) = self.mounts.backend(&prefix) else {
            self.drop_link(&key);
            return MountAnswer::Unavailable;
        };
        // how a client learns which API is there
        let asks_which = request.api.is_none()
            && request.path.is_empty()
            && matches!(request.request.kind, RequestKind::Introspect);
        if request.api != Some(up.tag) && !asks_which {
            return MountAnswer::Changed;
        }
        // a wrapper that doesn't decode goes on as it is: the backend knows no loads and refuses it
        let in_load = request.request.kind.in_load().ok().flatten();
        let count = self.count(&key, up.load);
        if in_load.as_ref().is_some_and(|(load, _)| *load != count) {
            return MountAnswer::Changed;
        }
        if self
            .links
            .get(&key)
            .is_some_and(|front| front.up != up.id || front.link.is_down())
        {
            self.drop_link(&key);
        }
        // after a failed link was dropped: that may be the one the values went with
        if in_load.is_some()
            && let Some(losses) = self.losses.get_mut(&key)
            && losses.untold.take_if(|id| *id == up.id).is_some()
        {
            losses.told = losses.told.next();
            // what the connection shows of the slot changed, for it alone
            self.changes.push(MountEvent::Presence { api_path: prefix });
            return MountAnswer::Changed;
        }
        let now = self.clock.now();
        let front = self.links.entry(key).or_insert_with(|| FrontLink {
            link: BackendLink::open(
                &*connector,
                LinkParams {
                    target: options.target,
                    message_len_max: self.message_len_max,
                    model_wire: self.model_wire,
                    // the backend may be replaced before the table hears of it
                    api: Some(up.api),
                },
                now,
            ),
            up: up.id,
            tag: up.tag,
            prefix: MountPrefix::from_vec(prefix),
            reads_context: up.request_context,
            message_len_max: usize::try_from(up.dev_max_message_len).unwrap_or(usize::MAX),
            in_flight: BTreeMap::new(),
            opened: Opened::default(),
            writes: Writes::default(),
            commits: BTreeSet::new(),
        });
        let seq = request.request.seq.0;
        let route = Route::reply(Priority::from(request.request.priority), call.connection);
        let refuse = |answers: &mut VecDeque<_>, site, kind| {
            if seq != 0 {
                answers.push_back((seq, route, site, kind));
            }
            MountAnswer::Forwarded
        };
        if front.link.waiting() >= WAITING_MAX || front.in_flight.len() >= IN_FLIGHT_MAX {
            return refuse(
                &mut self.answers,
                err_seq::MOUNT_QUEUE_FULL,
                ErrorKind::Overloaded,
            );
        }
        let mut sent = request.request.clone();
        let names_load = in_load.is_some();
        if let Some((_, inside)) = in_load {
            sent.kind = inside;
        }
        let context = front
            .reads_context
            .then(|| forwarded_context(call.peer, call.principal, request.request))
            .flatten();
        // an older reader takes the context's flag for a reserved bit
        sent.context = context.as_ref().map(RefBox::new);
        let bytes = match rewritten_request(&sent, request.path, &mut self.buf) {
            Some(bytes) if bytes.len() <= front.message_len_max => bytes,
            _ => {
                return refuse(
                    &mut self.answers,
                    err_seq::MOUNT_TOO_LONG,
                    ErrorKind::ResponseSerFailed,
                );
            }
        };
        if !front.link.send(bytes, now) {
            return MountAnswer::Unavailable;
        }
        if seq != 0 {
            front.in_flight.insert(seq, route);
            if names_load && !front.opened.was_up {
                front.commits.insert(seq);
            }
        }
        let path = ids(front
            .prefix
            .join(request.path)
            .expect("a Vec store holds any path"));
        // in a slot of the backend's own API it may be wrapped once more; one that doesn't open opens nothing
        let kind = request.request.kind.innermost();
        if may_stage(kind.as_ref().ok()) {
            front.writes.given(seq, front.opened.was_up);
        }
        if let Some(effect) = kind.ok().as_ref().and_then(Effect::of) {
            front.opened.sent(seq, path, effect);
        }
        MountAnswer::Forwarded
    }

    /// The client cancelled its request `seq`, which the connection doesn't hold ([Backend::cancel](
    /// crate::Backend::cancel)): sent on to the backend that has it, when it reads cancels. One that still waits for
    /// the backend's link never runs: it is answered `Cancelled` in the next [poll](Self::poll).
    pub fn cancel(&mut self, seq: u32) {
        let now = self.clock.now();
        let Some(front) = self
            .links
            .values_mut()
            .find(|front| front.in_flight.contains_key(&seq))
        else {
            return;
        };
        if front.link.take_waiting(seq) {
            front.opened.cancelled(seq);
            front.commits.remove(&seq);
            if let Some(route) = front.in_flight.remove(&seq) {
                self.answers.push_back((
                    seq,
                    route,
                    err_seq::REQUEST_CANCELLED,
                    ErrorKind::Cancelled,
                ));
            }
            return;
        }
        if !front.reads_context {
            return;
        }
        let cancel = Request {
            seq: UVlq32Backfill(0),
            priority: Priority::default().to_wire(),
            context: None,
            path_kind: PathKind::absolute(&[]),
            kind: RequestKind::Cancel { seq: UVlq32(seq) },
        };
        if let Ok(bytes) = cancel.to_ww_bytes(self.buf.room(0)) {
            front.link.send(bytes, now);
        }
    }

    /// Completes when there is something to send: a backend's event or link change, a change of the mount table,
    /// an answer of this side's own. Cancel-safe.
    pub async fn wait(&mut self) {
        if !self.answers.is_empty()
            || !self.closes.is_empty()
            || !self.changes.is_empty()
            || self.lagged
        {
            return;
        }
        let ready: Vec<_> = self
            .links
            .values_mut()
            .map(|front| Box::pin(front.link.ready()))
            .collect();
        let links = async move {
            if ready.is_empty() {
                pending::<()>().await;
            } else {
                select_all(ready).await;
            }
        };
        let (events, changes, lagged) = (&mut self.events, &mut self.changes, &mut self.lagged);
        let table = poll_fn(|cx| match events.poll_recv(cx) {
            std::task::Poll::Ready(Some(Ok(event))) => {
                changes.push(event);
                std::task::Poll::Ready(())
            }
            std::task::Poll::Ready(Some(Err(_))) => {
                *lagged = true;
                std::task::Poll::Ready(())
            }
            // the table is gone: nothing more changes
            std::task::Poll::Ready(None) | std::task::Poll::Pending => std::task::Poll::Pending,
        });
        pin_mut!(links, table);
        select(links, table).await;
    }

    /// When [poll](Self::poll) wants to run without [wait](Self::wait) completing: a link's ping or timeout.
    pub fn next_wake(&self) -> Option<Instant> {
        self.links
            .values()
            .filter_map(|front| front.link.next_wake())
            .min()
    }

    /// Send what came from the backends to the client, and this side's own answers; returns what changed in the
    /// mount table since the last call, for the slots' `presence` (`mark_changed_<slot>_presence`) and the keys of
    /// `mounts!` (`<slots>_keys_send`).
    pub async fn poll(&mut self, out: &mut EventWriter<'_, impl MessageSink>) -> Vec<MountEvent> {
        // a poll without an event counts too, so what a long one left is given back
        self.buf.idle();
        let now = self.clock.now();
        let changes = std::mem::take(&mut self.changes);
        let lagged = std::mem::take(&mut self.lagged);
        // a link whose mount is no longer up is gone with its backend
        let stale: Vec<Vec<u32>> = self
            .links
            .iter()
            .filter(|(_, front)| {
                (lagged || changes.iter().any(|change| touches(change, front)))
                    && self
                        .mounts
                        .now_up(front.prefix.path())
                        .is_none_or(|up| up.id != front.up)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in stale {
            self.drop_link(&key);
        }
        // before anything of a new link to the same slot
        self.send_closes(out).await;
        let keys: Vec<Vec<u32>> = self.links.keys().cloned().collect();
        for key in keys {
            let front = self.links.get_mut(&key).expect("keys of the map");
            // what waited for a load that is gone doesn't go to the next one: checked here, as the link may come up
            // before the table's change is received
            let up = self.mounts.now_up(front.prefix.path());
            if !front.opened.was_up && up.is_none_or(|up| up.id != front.up) {
                self.drop_link(&key);
                self.send_closes(out).await;
                continue;
            }
            let down = pass_on(front, now, out, &mut self.buf, &mut self.answers).await;
            if let Some(why) = down {
                let front = self.links.remove(&key).expect("keys of the map");
                self.gone(front, Some(&why));
                self.send_closes(out).await;
            } else {
                front.link.flush().await;
            }
        }
        while let Some((seq, route, site, kind)) = self.answers.pop_front() {
            let error = Error::new(site, kind.for_client(self.model_wire));
            let _ = out
                .send_reply_with(route, |scratch| {
                    ww_client_server::util::ser_err_event(scratch, seq, error.clone())
                        .map(<[u8]>::len)
                })
                .await;
        }
        changes
    }

    /// The connection is over: each backend is told, and its link dropped.
    pub async fn end(&mut self) {
        for front in self.links.values_mut() {
            front.link.close().await;
        }
        self.links.clear();
    }

    fn drop_link(&mut self, key: &[u32]) {
        if let Some(front) = self.links.remove(key) {
            self.gone(front, None);
        }
    }

    /// `front`'s backend is gone, its link down for `why`: what it didn't answer is answered `Unavailable`, its
    /// streams and observed levels are closed, all in the next [poll](Self::poll). Requests that waited for the
    /// link never ran: they are answered `MountChanged` when another API is known to have taken the slot, a commit that
    /// names its load also when the same API was loaded again.
    fn gone(&mut self, front: FrontLink<C>, why: Option<&LinkDown>) {
        let up = self.mounts.now_up(front.prefix.path());
        let has_other_api =
            matches!(why, Some(LinkDown::OtherApi)) || up.is_some_and(|up| up.tag != front.tag);
        let has_other_load = up.is_some_and(|up| up.id != front.up);
        // the table knows of no other backend: the link failed by itself
        if front.writes.sent && !has_other_load && up.is_some() {
            let key = ids(front.prefix.path());
            let losses = self.losses.entry(key).or_insert(Losses {
                untold: None,
                told: LoadCount(0),
            });
            losses.untold = Some(front.up);
        }
        for (seq, route) in front.in_flight {
            let is_for_the_old = has_other_api || (has_other_load && front.commits.contains(&seq));
            let (site, kind) = if is_for_the_old && !front.opened.was_up {
                (err_seq::mount::CHANGED, ErrorKind::MountChanged)
            } else {
                (err_seq::MOUNT_BACKEND_GONE, ErrorKind::Unavailable)
            };
            self.answers.push_back((seq, route, site, kind));
        }
        self.closes.extend(front.opened.into_closes());
    }

    /// Tell the client that the streams and levels of backends that are gone ended.
    async fn send_closes(&mut self, out: &mut EventWriter<'_, impl MessageSink>) {
        for path in std::mem::take(&mut self.closes) {
            let path: Vec<ResourceIndex> = path
                .iter()
                .map(|id| ResourceIndex::new(wire_weaver::shrink_wrap::UNib32(*id)))
                .collect();
            let _ = out
                .send_with(|scratch| {
                    ww_client_server::util::ser_stream_sideband_event(
                        scratch,
                        0,
                        &path,
                        StreamSideband::Close,
                    )
                    .map(<[u8]>::len)
                })
                .await;
        }
    }
}

/// Whether a request of `kind` may leave a value staged at the backend; `None` for a kind that doesn't decode, which
/// may.
fn may_stage(kind: Option<&RequestKind<'_>>) -> bool {
    kind.is_none_or(|kind| {
        matches!(
            kind,
            RequestKind::Write { .. } | RequestKind::MultiWrite { .. } | RequestKind::At { .. }
        )
    })
}

/// Whether `change` is about the slot of `front`.
fn touches<C: Connect>(change: &MountEvent, front: &FrontLink<C>) -> bool {
    let (MountEvent::Mounted { api_path }
    | MountEvent::Presence { api_path }
    | MountEvent::Unmounted { api_path }) = change;
    api_path.as_slice() == front.prefix.path()
}

/// `request` at `path`, written into `buf`; `None` when it is longer than that gets.
fn rewritten_request<'b>(
    request: &Request<'_>,
    path: &[ResourceIndex],
    buf: &'b mut GrowBuffer,
) -> Option<&'b [u8]> {
    // the request starts a few bytes in: a short `seq` leaves the first ones unused
    let mut start = 0;
    let len = buf
        .write(|buf| {
            let base = buf.as_ptr().addr();
            match request_at(request, path, buf) {
                Ok(bytes) => {
                    start = bytes.as_ptr().addr() - base;
                    Ok(bytes.len())
                }
                Err(RewriteError::TooBig(e) | RewriteError::Unreadable(e)) => Err(e),
                Err(RewriteError::PathTooLong { .. }) => Err(ShrinkWrapError::MaxLenExceeded),
            }
        })
        .ok()?;
    Some(&buf.bytes()[start..start + len])
}

/// Send what `front`'s backend sent on to the client, rewritten with the slot's prefix. Why its link is down, once
/// it is.
async fn pass_on<C: Connect>(
    front: &mut FrontLink<C>,
    now: Instant,
    out: &mut EventWriter<'_, impl MessageSink>,
    buf: &mut GrowBuffer,
    answers: &mut VecDeque<(u32, Route, u32, ErrorKind<'static>)>,
) -> Option<LinkDown> {
    while let Some(event) = front.link.next_event(now) {
        let bytes = match event {
            LinkEvent::Up => {
                front.opened.link_up();
                front.writes.link_up();
                continue;
            }
            LinkEvent::Down(why) => return Some(why),
            LinkEvent::Data(bytes) => bytes,
        };
        let Ok(Event { seq, result }) = Event::from_ww_bytes(bytes) else {
            // not an event of this build: dropped, as a client drops it
            continue;
        };
        let seq = seq.0;
        // stream data under a request's seq (introspection) and a timed request's `Queued` come before its answer
        let last = !matches!(
            result,
            Ok(EventKind::StreamData { .. }
                | EventKind::StreamItem { .. }
                | EventKind::PropertyUpdate { .. }
                | EventKind::Queued { .. })
        );
        if seq == 0
            && let Ok(EventKind::StreamSideband {
                path,
                sideband: StreamSideband::Close,
            }) = &result
        {
            let below: Vec<u32> = path
                .iter()
                .filter_map(Result::ok)
                .map(|i| i.get().0)
                .collect();
            let mut full = ids(front.prefix.path());
            full.extend(below);
            front.opened.paths.remove(&full);
        }
        // a backend answers only what it was sent: a reply under another seq could pose as the answer to a request
        // of the same client to the front itself or to another slot
        let route = match seq {
            0 => None,
            seq if last => match front.in_flight.remove(&seq) {
                Some(route) => Some(route),
                None => continue,
            },
            seq => match front.in_flight.get(&seq) {
                Some(route) => Some(*route),
                None => continue,
            },
        };
        let added = PATH_ID_LEN_MAX * (front.prefix.path().len() + 1);
        let Ok(rewritten) = front.prefix.event_out(bytes, buf.room(bytes.len() + added)) else {
            if let Some(route) = route
                && last
            {
                answers.push_back((
                    seq,
                    route,
                    err_seq::MOUNT_TOO_LONG,
                    ErrorKind::ResponseSerFailed,
                ));
            }
            continue;
        };
        let sent = match route {
            Some(route) => out.send_reply_bytes(route, rewritten).await,
            None => {
                out.send_with(|scratch| {
                    let to = scratch
                        .get_mut(..rewritten.len())
                        .ok_or(ShrinkWrapError::OutOfBoundsWriteRawSlice)?;
                    to.copy_from_slice(rewritten);
                    Ok(rewritten.len())
                })
                .await
            }
        };
        if let Some(route) = route
            && sent.is_err()
            && last
        {
            answers.push_back((
                seq,
                route,
                err_seq::MOUNT_TOO_LONG,
                ErrorKind::ResponseSerFailed,
            ));
        }
    }
    None
}

#[cfg(test)]
mod waiting_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mount::global_paths::tests::{tags, tv};
    use crate::mount::link::tests::Silent;
    use std::net::SocketAddr;
    use wire_weaver::shrink_wrap::UNib32;
    use wire_weaver::{
        ConnectionId, Peer, PeerKey, Principal, ServerTag, TraceContext, TraceFlags, TraceId,
    };
    use ww_byte_stream::Target;
    use ww_client_server::RequestContext;
    use ww_client_server::forwarded::{ForwardedPeer, ForwardedPrincipal};
    use ww_client_server::ww_si::Millis;
    use ww_device::PeerMeta;

    struct Stopped;

    impl Clock for Stopped {
        fn now(&self) -> Instant {
            Instant::from_millis(100)
        }

        async fn wait_until(&self, _: Instant) {
            std::future::pending().await
        }
    }

    /// A request that finds its slot's backend gone before the poll does ends the streams of the old link too.
    #[test]
    fn a_request_that_finds_the_backend_gone_closes_its_streams() {
        let connection = Connection {
            id: ConnectionId(1),
            peer: Peer::Local,
            server: ServerTag::NONE,
            client: PeerMeta::default(),
            client_version: None,
            message_len_max: 512,
            pumps: (),
        };
        let mut forwarder = Forwarder::new(&Mounts::new(tv()), &connection, Stopped);
        let at = |ids: &[u32]| -> Vec<ResourceIndex> {
            ids.iter()
                .map(|id| ResourceIndex::new(UNib32(*id)))
                .collect()
        };
        let (slot, stream) = (vec![0, 1], vec![0, 1, 3]);
        let params = LinkParams {
            target: Target::Device(String::new()),
            message_len_max: 512,
            model_wire: None,
            api: None,
        };
        let front = FrontLink {
            link: BackendLink::open(&Silent, params, Stopped.now()),
            up: 1,
            tag: tags()[0],
            prefix: MountPrefix::from_vec(at(&slot)),
            reads_context: false,
            message_len_max: 512,
            in_flight: BTreeMap::new(),
            opened: Opened {
                was_up: true,
                paths: BTreeSet::from([stream.clone()]),
                ..Opened::default()
            },
            writes: Writes::default(),
            commits: BTreeSet::new(),
        };
        forwarder.links.insert(slot, front);

        let path = at(&stream);
        let request = Request {
            path_kind: PathKind::absolute(&path),
            ..request(None)
        };
        let asked = MountRequest {
            request: &request,
            path: &path[2..],
            api: Some(tags()[0]),
        };
        let answer = forwarder.forward(&CallContext::new(3), &asked);
        assert_eq!(answer, MountAnswer::Unavailable);
        assert!(forwarder.links.is_empty());
        assert_eq!(forwarder.closes, [stream]);
    }

    fn request<'a>(context: Option<&'a RequestContext>) -> Request<'a> {
        Request {
            seq: UVlq32Backfill(3),
            priority: Priority::NORMAL.to_wire(),
            context: context.map(RefBox::new),
            path_kind: PathKind::absolute(&[]),
            kind: RequestKind::Read,
        }
    }

    fn sent_for(call: &CallContext, request: &Request<'_>) -> Option<RequestContext> {
        forwarded_context(call.peer, call.principal, request)
    }

    /// The backend hears who the client is from this server, never from the client: a name it put in its own
    /// context is replaced, its trace and deadline go on.
    #[test]
    fn the_client_is_named_by_the_front() {
        let phone = Peer::Addr(SocketAddr::from(([192, 168, 1, 20], 5555)));
        let call = CallContext::new(3).with_peer(phone);
        let trace = TraceContext {
            trace_id: TraceId([1; 16]),
            parent_id: wire_weaver::SpanId([2; 8]),
            flags: TraceFlags::SAMPLED,
        };
        let forged = RequestContext {
            trace: Some(trace),
            deadline: Some(Millis::new(UNib32(250))),
            forwarded_for: ForwardedPeer::from_peer(Peer::Key(PeerKey([9; 32]))),
            principal: Some(ForwardedPrincipal(9)),
        };
        let sent = sent_for(&call, &request(Some(&forged))).expect("a context");
        assert_eq!(sent.forwarded_for.map(ForwardedPeer::to_peer), Some(phone));
        assert_eq!((sent.trace, sent.deadline), (forged.trace, forged.deadline));
        // the principal is the one this server's hook named, never the client's (SRV-95)
        assert_eq!(sent.principal, None);
        let approved = sent_for(&call.with_principal(Principal(7)), &request(Some(&forged)));
        assert_eq!(
            approved.and_then(|sent| sent.principal),
            Some(ForwardedPrincipal(7))
        );

        // a client the front's transport knows nothing of is named so: never left to be the front's own
        let unknown = sent_for(&CallContext::new(3), &request(None)).expect("a context");
        assert_eq!(unknown.forwarded_for, Some(ForwardedPeer::Unknown));
    }

    /// A call from the front's own process is the front's: nothing is named, no context without a trace or deadline.
    #[test]
    fn a_call_of_the_fronts_own_process_names_nobody() {
        assert_eq!(sent_for(&CallContext::local(), &request(None)), None);
    }
}
