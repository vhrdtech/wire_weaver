//! Streams of events a connection sends on its own, whatever else runs: the items of a stream a client opened.
//! A [watch](Pumps::watch) is a stream whose items send nothing: each marks its id changed, for the backend to take
//! (the values of an observed property, CLT-58).
//!
//! A connection's pumps come in two kinds, picked by its [MakeBackend](crate::MakeBackend): [Pumps] take `Send`
//! streams and leave the connection `Send`, [LocalPumps] take any stream and make the connection `!Send`, for a
//! single-threaded program whose state is `Rc` / `RefCell` (SRV-73).
//!
//! A sink's session (CLT-76) is a pump too: it runs the implementation's call reading the sink, and sends the
//! credit it gives back; the connection keeps each sink's [SinkSession] beside its pumps.

use std::any::Any;
use std::cell::RefCell;
use std::pin::Pin;
use std::rc::{self, Rc};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll, Waker};

use futures_util::stream::{Stream, StreamExt};
use wire_weaver::call::Error as CallError;
use wire_weaver::grow::GrowBuffer;
use wire_weaver::shrink_wrap::Error as ShrinkWrapError;
use wire_weaver::stream::{Positioned, Session};
use ww_client_server::StreamSideband;
use ww_client_server::stream::{StreamHead, StreamStatus};
use ww_device::Instant;
use ww_stream::sink::SinkCredit;

use crate::batch::{BatchSeal, Batches};
use crate::outbox::Outbox;
use crate::positioned::{Heads, Position, status};
use crate::reliable::{self, ReliableStart, Resend, Sending};
use crate::sink::{SinkLimits, SinkPumpOf, SinkSession, SinkSource};
use crate::sync::locked;

/// Names a pump of one connection, so that the handler that closes its stream can [remove](Pumps::remove) it: a
/// number, and the element's indices for a stream of a resource array (`PumpId::indexed(3, &[2])` for element 2).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PumpId {
    id: u64,
    indices: Vec<u32>,
}

impl PumpId {
    /// The pump `id`.
    pub const fn new(id: u64) -> Self {
        PumpId {
            id,
            indices: Vec::new(),
        }
    }

    /// The pump `id` of the element at `indices`, one index per resource array on the stream's path.
    pub fn indexed(id: u64, indices: &[u32]) -> Self {
        PumpId {
            id,
            indices: indices.to_vec(),
        }
    }

    /// The number the pump was named with.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The element's indices, empty for a pump outside resource arrays.
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }
}

/// The pumps of one connection: streams whose items the connection serializes and sends as they come, while
/// requests run, also calls that take long.
///
/// A stream open handler [adds](Self::add) a pump instead of sending items itself, its close handler
/// [removes](Self::remove) it. The handle comes with [Connection](crate::Connection); a backend keeps a clone. The
/// pumps belong to the connection: they end with it, whoever still holds a handle. Streams that are not `Send` go
/// to [LocalPumps].
///
/// ```ignore
/// async fn news(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
///     let items = self.shared.news.subscribe().filter_map(|item| ready(item.ok()));
///     self.pumps.add(NEWS, items, |item, buf| api_impl::stream_data_ser().news(item, buf).map(<[u8]>::len));
///     Ready(())
/// }
/// ```
#[derive(Clone, Default)]
pub struct Pumps(Weak<Mutex<Inner<dyn Pump + Send, dyn AnySink + Send>>>);

/// The pumps of one connection, for streams that are not `Send`: [Pumps] for a single-threaded connection.
///
/// A connection has them when its [MakeBackend](crate::MakeBackend) says `type Pumps = LocalPumps`, as
/// [Local](crate::Local) does; the connection's future is then not `Send`, so it runs in
/// [serve](crate::Server::serve) on a single-threaded executor, or is spawned as a local task.
#[derive(Clone, Default)]
pub struct LocalPumps(rc::Weak<RefCell<Inner<dyn Pump, dyn AnySink>>>);

/// The kind of a connection's pump handle: [Pumps] or [LocalPumps].
pub trait PumpHandle: Clone + Default + std::fmt::Debug + 'static + sealed::Kind {
    /// Stop the pump `id`: none of its items is sent from now on. Nothing happens if there is none.
    fn remove(&self, id: PumpId);
}

pub(crate) use sealed::Kind;

mod sealed {
    use super::PumpSetOps;

    /// What the connection needs of a pump handle's kind: the pumps it owns.
    pub trait Kind: Sized {
        /// The pumps a connection owns; the handles point at them.
        type Set: PumpSetOps;

        /// A connection's pumps and the first handle to them.
        fn new_set() -> (Self::Set, Self);
    }
}

/// What a connection does with the pumps it owns.
pub trait PumpSetOps {
    /// Start the pumps added since the last call.
    fn start_added(&self);

    /// Move the items that are ready at `now` into `outbox` while it has room; `buf` is where they are serialized.
    fn poll_into(
        &self,
        cx: &mut Context<'_>,
        outbox: &Outbox,
        buf: &mut GrowBuffer,
        now: Instant,
    ) -> Pumped;
}

/// What a [PumpSetOps::poll_into] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pumped {
    /// An event was queued.
    pub queued: bool,
    /// When a pump wants to be polled again with no new item: the age its open batch is sent at.
    pub wake: Option<Instant>,
}

/// The pumps of a connection with [Pumps].
pub struct PumpSet(Arc<Mutex<Inner<dyn Pump + Send, dyn AnySink + Send>>>);

/// The pumps of a connection with [LocalPumps].
pub struct LocalPumpSet(Rc<RefCell<Inner<dyn Pump, dyn AnySink>>>);

struct Inner<P: ?Sized, S: ?Sized> {
    /// Added and not sending yet: a pump starts once the answer of the request that added it went out, so the
    /// client knows the stream before its first item.
    added: Vec<(PumpId, Box<P>)>,
    running: Vec<(PumpId, Box<P>)>,
    /// The connection's task, woken when a pump starts.
    connection: Option<Waker>,
    /// Watches with an item since the backend last took them, each once.
    changed: Vec<PumpId>,
    /// Who waits for a watch's item: the backend's [changed](Pumps::changed).
    watcher: Option<Waker>,
    /// The connection's sinks with a session or a credit, each a [SinkSession] of its item type; forgotten once
    /// idle.
    sinks: Vec<(PumpId, Box<S>)>,
    /// What a `Resend` and a status need of each positioned pump, kept after its items end until it is removed.
    kept: Vec<(PumpId, Kept)>,
}

/// The state of a positioned pump (CLT-77) that outlives its items.
#[derive(Clone)]
pub(crate) struct Kept {
    pub(crate) position: Arc<Mutex<Position>>,
    /// How a batched pump seals its batches (CLT-89).
    pub(crate) seal: Option<BatchSeal>,
    /// The window of a reliable stream (SRV-115).
    pub(crate) sending: Option<Arc<Mutex<Sending>>>,
}

impl Kept {
    /// Of a pump without a window.
    fn new(position: Arc<Mutex<Position>>, seal: Option<BatchSeal>) -> Self {
        Kept {
            position,
            seal,
            sending: None,
        }
    }

    fn status(&self) -> StreamStatus {
        let mut status = status(Some(*locked(&self.position)));
        if let Some(sending) = &self.sending {
            status.in_flight = locked(sending).in_flight();
        }
        status
    }
}

impl<P: ?Sized, S: ?Sized> Default for Inner<P, S> {
    fn default() -> Self {
        Inner {
            added: Vec::new(),
            running: Vec::new(),
            connection: None,
            changed: Vec::new(),
            watcher: None,
            sinks: Vec::new(),
            kept: Vec::new(),
        }
    }
}

impl Pumps {
    /// Send the items of `items`, each serialized by `ser` into the buffer it is given (the generated
    /// `stream_data_ser().<name>(item, buf)`), returning the length. A pump `id` already has is replaced. An item
    /// that doesn't serialize (longer than the link's message limit) is skipped; the pump ends with `items`.
    pub fn add<T, S, F>(&self, id: PumpId, items: S, ser: F)
    where
        T: 'static,
        S: Stream<Item = T> + Send + 'static,
        F: FnMut(&T, &mut [u8]) -> Result<usize, ShrinkWrapError> + Send + 'static,
    {
        self.add_ending(id, items, ser, None::<NoEnd>);
    }

    /// [add](Self::add) a pump that sends one more event when `items` end: the one `end` serializes, the stream's
    /// `Close` sideband (the generated `stream_data_ser().<name>_sideband(StreamSideband::Close, buf)`), so the
    /// client's stream ends too.
    pub fn add_ending<T, S, F, E>(&self, id: PumpId, items: S, ser: F, end: Option<E>)
    where
        T: 'static,
        S: Stream<Item = T> + Send + 'static,
        F: FnMut(&T, &mut [u8]) -> Result<usize, ShrinkWrapError> + Send + 'static,
        E: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError> + Send + 'static,
    {
        // the connection ended: nobody would send the items
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let pump: Box<dyn Pump + Send> = Box::new(Items {
            items: Some(Box::pin(items) as Pin<Box<dyn Stream<Item = T> + Send>>),
            ser,
            end,
        });
        locked(&inner).add(id, pump);
    }

    /// Stop the pump `id`: none of its items is sent from now on. Nothing happens if there is none.
    pub fn remove(&self, id: PumpId) {
        if let Some(inner) = self.0.upgrade() {
            locked(&inner).remove(&id);
        }
    }

    /// Watch `items` as pump `id`, a stream of a value's states such as a local trait's `observe_<name>`: its first
    /// item is the state when the watch opened, which the caller reads itself, and marks nothing; each later item
    /// sends nothing and marks `id` changed, for [take_changed](Self::take_changed). The watch starts as an added
    /// pump does, after the answer of the request that added it, and ends with `items` or [remove](Self::remove). A
    /// pump `id` already has is replaced.
    pub fn watch<S>(&self, id: PumpId, items: S)
    where
        S: Stream + Send + 'static,
    {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let pump: Box<dyn Pump + Send> = Box::new(Watch {
            items: Box::pin(items),
            opened: false,
        });
        locked(&inner).add(id, pump);
    }

    /// Send the items of a counted or reliable stream from a local trait (CLT-77), opened or resumed in
    /// `session`: each item with its head ([positioned](crate::positioned)), serialized by `ser` (the generated
    /// `stream_data_ser().<name>(head, item, buf)`), `end`'s event when they end, as [add_ending](Self::add_ending).
    /// [position](Self::position) follows them. A pump `id` already has is replaced.
    pub fn add_positioned<T, S, F, E>(
        &self,
        id: PumpId,
        session: &Session,
        items: S,
        mut ser: F,
        end: Option<E>,
    ) where
        T: 'static,
        S: Stream<Item = Result<Positioned<T>, CallError>> + Unpin + Send + 'static,
        F: FnMut(&StreamHead, &T, &mut [u8]) -> Result<usize, ShrinkWrapError> + Send + 'static,
        E: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError> + Send + 'static,
    {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let position = Arc::new(Mutex::new(Position::of_session(session)));
        let heads = Heads::new(items, position.clone());
        let pump: Box<dyn Pump + Send> = Box::new(Items {
            items: Some(Box::pin(heads) as Pin<Box<dyn Stream<Item = (StreamHead, T)> + Send>>),
            ser: move |(head, item): &(StreamHead, T), buf: &mut [u8]| ser(head, item, buf),
            end,
        });
        let mut inner = locked(&inner);
        inner.add(id.clone(), pump);
        inner.kept.push((id, Kept::new(position, None)));
    }

    /// Send the items of a plain batched stream from a local trait (CLT-89), packed into batches as `seal` says
    /// ([batch](crate::batch)), each batch's event serialized by `ser` (the generated
    /// `stream_data_ser().<name>_batch(items, buf)`), `end`'s event when they end, as [add_ending](Self::add_ending).
    /// A pump `id` already has is replaced.
    pub fn add_batched<W, S, F, E>(
        &self,
        id: PumpId,
        items: S,
        seal: BatchSeal,
        mut ser: F,
        end: Option<E>,
    ) where
        W: Send + 'static,
        S: Stream<Item = W> + Send + 'static,
        F: FnMut(&[W], &mut [u8]) -> Result<usize, ShrinkWrapError> + Send + 'static,
        E: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError> + Send + 'static,
    {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let items = items.map(|item| (None, item));
        let pump: Box<dyn Pump + Send> = Box::new(Batches::new(
            Box::pin(items) as Pin<Box<dyn Stream<Item = (Option<StreamHead>, W)> + Send>>,
            seal,
            move |_: Option<&StreamHead>, items: &[W], buf: &mut [u8]| ser(items, buf),
            end,
        ));
        locked(&inner).add(id, pump);
    }

    /// Send the items of a counted or reliable batched stream from a local trait (CLT-89), opened or resumed in
    /// `session`: packed into batches as `seal` says ([batch](crate::batch)), each batch with its head, serialized
    /// by `ser` (the generated `stream_data_ser().<name>_batch(head, items, buf)`), `end`'s event when they end.
    /// [position](Self::position) follows them, as for [add_positioned](Self::add_positioned). A pump `id` already
    /// has is replaced.
    pub fn add_positioned_batched<W, S, F, E>(
        &self,
        id: PumpId,
        session: &Session,
        items: S,
        seal: BatchSeal,
        mut ser: F,
        end: Option<E>,
    ) where
        W: Send + 'static,
        S: Stream<Item = Result<Positioned<W>, CallError>> + Unpin + Send + 'static,
        F: FnMut(&StreamHead, &[W], &mut [u8]) -> Result<usize, ShrinkWrapError> + Send + 'static,
        E: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError> + Send + 'static,
    {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let position = Arc::new(Mutex::new(Position::of_session(session)));
        let heads = Heads::new(items, position.clone()).map(|(head, item)| (Some(head), item));
        let pump: Box<dyn Pump + Send> = Box::new(Batches::new(
            Box::pin(heads) as Pin<Box<dyn Stream<Item = (Option<StreamHead>, W)> + Send>>,
            seal,
            move |head: Option<&StreamHead>, items: &[W], buf: &mut [u8]| {
                ser(
                    head.expect("a positioned stream's items have heads"),
                    items,
                    buf,
                )
            },
            end,
        ));
        let mut inner = locked(&inner);
        inner.add(id.clone(), pump);
        inner.kept.push((id, Kept::new(position, Some(seal))));
    }

    /// Send the items of a reliable stream from a local trait within the window its host grants (SRV-115), as a
    /// device does ([reliable](crate::reliable)): `start` is the pump's id for an open or a resume in `session`, or the
    /// [Resend] that [on_sideband](Self::on_sideband) gave. `ser` serializes an item with its head, as for
    /// [add_positioned](Self::add_positioned), `sideband` the stream's own events, a `Query` and the `Close` after
    /// the last item (the generated `stream_data_ser().<name>_sideband(sideband, buf)`).
    pub fn add_reliable<T, S, F, E>(
        &self,
        start: impl Into<ReliableStart>,
        session: &Session,
        items: S,
        ser: F,
        sideband: E,
    ) where
        T: 'static,
        S: Stream<Item = Result<Positioned<T>, CallError>> + Unpin + Send + 'static,
        F: FnMut(&StreamHead, &T, &mut [u8]) -> Result<usize, ShrinkWrapError> + Send + 'static,
        E: FnMut(&StreamSideband, &mut [u8]) -> Result<usize, ShrinkWrapError>
            + Clone
            + Send
            + 'static,
    {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let start = start.into();
        if start.is_stale() {
            return;
        }
        let (id, is_resent) = (start.id().clone(), start.is_resent());
        let (pump, kept) = reliable::items(&start, session, items, ser, sideband);
        locked(&inner).add_reliable(id, Box::new(pump), kept, is_resent);
    }

    /// Send the items of a reliable batched stream from a local trait within its host's window, as
    /// [add_reliable](Self::add_reliable) does, packed into batches as `seal` says ([batch](crate::batch)); `ser`
    /// serializes a batch with its head, as for [add_positioned_batched](Self::add_positioned_batched).
    pub fn add_reliable_batched<W, S, F, E>(
        &self,
        start: impl Into<ReliableStart>,
        session: &Session,
        items: S,
        seal: BatchSeal,
        ser: F,
        sideband: E,
    ) where
        W: Send + 'static,
        S: Stream<Item = Result<Positioned<W>, CallError>> + Unpin + Send + 'static,
        F: FnMut(&StreamHead, &[W], &mut [u8]) -> Result<usize, ShrinkWrapError> + Send + 'static,
        E: FnMut(&StreamSideband, &mut [u8]) -> Result<usize, ShrinkWrapError>
            + Clone
            + Send
            + 'static,
    {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let start = start.into();
        if start.is_stale() {
            return;
        }
        let (id, is_resent) = (start.id().clone(), start.is_resent());
        let (pump, kept) = reliable::batches(&start, session, items, seal, ser, sideband);
        locked(&inner).add_reliable(id, Box::new(pump), kept, is_resent);
    }

    /// The host's sideband for the reliable stream of pump `id`: an `Ack` moves its window on, a `Resend` gives where
    /// the implementation is to resume, for [add_reliable](Self::add_reliable). None when there is nothing to resume.
    pub fn on_sideband(&self, id: &PumpId, sideband: &StreamSideband) -> Option<Resend> {
        let inner = self.0.upgrade()?;
        let kept = locked(&inner).kept(id)?;
        let resend = reliable::on_sideband(id, &kept, sideband);
        locked(&inner).wake();
        resend
    }

    /// The status of the positioned pump `id`, closed when there is none: where it is, and what a reliable stream has
    /// in flight.
    pub fn status(&self, id: &PumpId) -> StreamStatus {
        let kept = self.0.upgrade().and_then(|inner| locked(&inner).kept(id));
        kept.map_or_else(|| status(None), |kept| kept.status())
    }

    /// Where the positioned pump `id` is, None if there is none.
    pub fn position(&self, id: &PumpId) -> Option<Position> {
        let kept = locked(&*self.0.upgrade()?).kept(id)?;
        Some(*locked(&kept.position))
    }

    /// How the positioned batched pump `id` seals its batches (CLT-89), None if there is none: what a `Resend`'s
    /// new items are sealed by.
    pub fn seal(&self, id: &PumpId) -> Option<BatchSeal> {
        locked(&*self.0.upgrade()?).kept(id)?.seal
    }

    /// The watches with an item since the last call, each once, in the order their first item came.
    pub fn take_changed(&self) -> Vec<PumpId> {
        self.0
            .upgrade()
            .map(|inner| std::mem::take(&mut locked(&inner).changed))
            .unwrap_or_default()
    }

    /// The sink `id` with items of type `T` (CLT-76): the one the connection has, or a new one without a session,
    /// plain or with `credit`, buffering as `limits` say. One the connection no longer has after it ended.
    pub fn sink<T: Send + 'static>(
        &self,
        id: PumpId,
        limits: &SinkLimits,
        credit: Option<SinkCredit>,
    ) -> SinkSession<T> {
        let new = || {
            let session = SinkSession::new(limits, credit);
            (
                session.clone(),
                Box::new(session) as Box<dyn AnySink + Send>,
            )
        };
        match self.0.upgrade() {
            Some(inner) => locked(&inner).sink(id, new),
            None => new().0,
        }
    }

    /// Start a session of `session`, the sink `id`, ending the one before (its call dropped, its queued items too):
    /// `call` makes the implementation's call reading the session's items, run as the pump `id`. It goes on
    /// between requests, and the credit it gives back is sent as `Ack` sidebands, each serialized by `ser` (the
    /// generated `stream_data_ser().<name>_sideband(sideband, buf)`). Its result reaches nobody. Starts as an added
    /// pump does.
    pub fn start_sink<T, C, F, R, S>(&self, id: PumpId, session: &SinkSession<T>, call: C, ser: S)
    where
        T: Send + 'static,
        C: FnOnce(SinkSource<T>) -> F,
        F: Future<Output = R> + Send + 'static,
        S: FnMut(&StreamSideband, &mut [u8]) -> Result<usize, ShrinkWrapError> + Send + 'static,
    {
        let source = session.start();
        let pump = SinkPumpOf::of(&source);
        // the result reaches nobody: a sink has no answer
        let call = call(source);
        let call: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(async move {
            let _ = call.await;
        });
        self.add(id, pump.with_call(call), ser);
    }

    /// Completes when a watch had an item that [take_changed](Self::take_changed) didn't take yet: a backend's
    /// [wait](crate::Backend::wait). Takes nothing, so it is cancel-safe. Never completes once the connection ended.
    pub fn changed(&self) -> impl Future<Output = ()> + Send + 'static {
        let inner = self.0.clone();
        std::future::poll_fn(move |cx| {
            let Some(inner) = inner.upgrade() else {
                return Poll::Pending;
            };
            locked(&inner).poll_changed(cx)
        })
    }
}

impl LocalPumps {
    /// Send the items of `items`, as [Pumps::add] does, from a stream that need not be `Send`.
    pub fn add<T, S, F>(&self, id: PumpId, items: S, ser: F)
    where
        T: 'static,
        S: Stream<Item = T> + 'static,
        F: FnMut(&T, &mut [u8]) -> Result<usize, ShrinkWrapError> + 'static,
    {
        self.add_ending(id, items, ser, None::<NoEnd>);
    }

    /// [add](Self::add) a pump that sends `end`'s event when `items` end, as [Pumps::add_ending] does.
    pub fn add_ending<T, S, F, E>(&self, id: PumpId, items: S, ser: F, end: Option<E>)
    where
        T: 'static,
        S: Stream<Item = T> + 'static,
        F: FnMut(&T, &mut [u8]) -> Result<usize, ShrinkWrapError> + 'static,
        E: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError> + 'static,
    {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let pump: Box<dyn Pump> = Box::new(Items {
            items: Some(Box::pin(items) as Pin<Box<dyn Stream<Item = T>>>),
            ser,
            end,
        });
        inner.borrow_mut().add(id, pump);
    }

    /// Stop the pump `id`: none of its items is sent from now on. Nothing happens if there is none.
    pub fn remove(&self, id: PumpId) {
        if let Some(inner) = self.0.upgrade() {
            inner.borrow_mut().remove(&id);
        }
    }

    /// Watch `items` as pump `id`, as [Pumps::watch] does, from a stream that need not be `Send`.
    pub fn watch<S>(&self, id: PumpId, items: S)
    where
        S: Stream + 'static,
    {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let pump: Box<dyn Pump> = Box::new(Watch {
            items: Box::pin(items),
            opened: false,
        });
        inner.borrow_mut().add(id, pump);
    }

    /// Send the items of a positioned stream, as [Pumps::add_positioned] does, from a stream that need not be
    /// `Send`.
    pub fn add_positioned<T, S, F, E>(
        &self,
        id: PumpId,
        session: &Session,
        items: S,
        mut ser: F,
        end: Option<E>,
    ) where
        T: 'static,
        S: Stream<Item = Result<Positioned<T>, CallError>> + Unpin + 'static,
        F: FnMut(&StreamHead, &T, &mut [u8]) -> Result<usize, ShrinkWrapError> + 'static,
        E: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError> + 'static,
    {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let position = Arc::new(Mutex::new(Position::of_session(session)));
        let heads = Heads::new(items, position.clone());
        let pump: Box<dyn Pump> = Box::new(Items {
            items: Some(Box::pin(heads) as Pin<Box<dyn Stream<Item = (StreamHead, T)>>>),
            ser: move |(head, item): &(StreamHead, T), buf: &mut [u8]| ser(head, item, buf),
            end,
        });
        let mut inner = inner.borrow_mut();
        inner.add(id.clone(), pump);
        inner.kept.push((id, Kept::new(position, None)));
    }

    /// Send the items of a plain batched stream, as [Pumps::add_batched] does, from a stream that need not be
    /// `Send`.
    pub fn add_batched<W, S, F, E>(
        &self,
        id: PumpId,
        items: S,
        seal: BatchSeal,
        mut ser: F,
        end: Option<E>,
    ) where
        W: 'static,
        S: Stream<Item = W> + 'static,
        F: FnMut(&[W], &mut [u8]) -> Result<usize, ShrinkWrapError> + 'static,
        E: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError> + 'static,
    {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let items = items.map(|item| (None, item));
        let pump: Box<dyn Pump> = Box::new(Batches::new(
            Box::pin(items) as Pin<Box<dyn Stream<Item = (Option<StreamHead>, W)>>>,
            seal,
            move |_: Option<&StreamHead>, items: &[W], buf: &mut [u8]| ser(items, buf),
            end,
        ));
        inner.borrow_mut().add(id, pump);
    }

    /// Send the items of a counted or reliable batched stream, as [Pumps::add_positioned_batched] does, from a
    /// stream that need not be `Send`.
    pub fn add_positioned_batched<W, S, F, E>(
        &self,
        id: PumpId,
        session: &Session,
        items: S,
        seal: BatchSeal,
        mut ser: F,
        end: Option<E>,
    ) where
        W: 'static,
        S: Stream<Item = Result<Positioned<W>, CallError>> + Unpin + 'static,
        F: FnMut(&StreamHead, &[W], &mut [u8]) -> Result<usize, ShrinkWrapError> + 'static,
        E: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError> + 'static,
    {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let position = Arc::new(Mutex::new(Position::of_session(session)));
        let heads = Heads::new(items, position.clone()).map(|(head, item)| (Some(head), item));
        let pump: Box<dyn Pump> = Box::new(Batches::new(
            Box::pin(heads) as Pin<Box<dyn Stream<Item = (Option<StreamHead>, W)>>>,
            seal,
            move |head: Option<&StreamHead>, items: &[W], buf: &mut [u8]| {
                ser(
                    head.expect("a positioned stream's items have heads"),
                    items,
                    buf,
                )
            },
            end,
        ));
        let mut inner = inner.borrow_mut();
        inner.add(id.clone(), pump);
        inner.kept.push((id, Kept::new(position, Some(seal))));
    }

    /// Send the items of a reliable stream within its host's window, as [Pumps::add_reliable] does, from a stream that
    /// need not be `Send`.
    pub fn add_reliable<T, S, F, E>(
        &self,
        start: impl Into<ReliableStart>,
        session: &Session,
        items: S,
        ser: F,
        sideband: E,
    ) where
        T: 'static,
        S: Stream<Item = Result<Positioned<T>, CallError>> + Unpin + 'static,
        F: FnMut(&StreamHead, &T, &mut [u8]) -> Result<usize, ShrinkWrapError> + 'static,
        E: FnMut(&StreamSideband, &mut [u8]) -> Result<usize, ShrinkWrapError> + Clone + 'static,
    {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let start = start.into();
        if start.is_stale() {
            return;
        }
        let (id, is_resent) = (start.id().clone(), start.is_resent());
        let (pump, kept) = reliable::items(&start, session, items, ser, sideband);
        inner
            .borrow_mut()
            .add_reliable(id, Box::new(pump), kept, is_resent);
    }

    /// Send the items of a reliable batched stream, as [Pumps::add_reliable_batched] does, from a stream that need
    /// not be `Send`.
    pub fn add_reliable_batched<W, S, F, E>(
        &self,
        start: impl Into<ReliableStart>,
        session: &Session,
        items: S,
        seal: BatchSeal,
        ser: F,
        sideband: E,
    ) where
        W: 'static,
        S: Stream<Item = Result<Positioned<W>, CallError>> + Unpin + 'static,
        F: FnMut(&StreamHead, &[W], &mut [u8]) -> Result<usize, ShrinkWrapError> + 'static,
        E: FnMut(&StreamSideband, &mut [u8]) -> Result<usize, ShrinkWrapError> + Clone + 'static,
    {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let start = start.into();
        if start.is_stale() {
            return;
        }
        let (id, is_resent) = (start.id().clone(), start.is_resent());
        let (pump, kept) = reliable::batches(&start, session, items, seal, ser, sideband);
        inner
            .borrow_mut()
            .add_reliable(id, Box::new(pump), kept, is_resent);
    }

    /// The host's sideband for the reliable stream of pump `id`, as [Pumps::on_sideband] takes it.
    pub fn on_sideband(&self, id: &PumpId, sideband: &StreamSideband) -> Option<Resend> {
        let inner = self.0.upgrade()?;
        let kept = inner.borrow().kept(id)?;
        let resend = reliable::on_sideband(id, &kept, sideband);
        inner.borrow_mut().wake();
        resend
    }

    /// The status of the positioned pump `id`, as [Pumps::status] says.
    pub fn status(&self, id: &PumpId) -> StreamStatus {
        let kept = self.0.upgrade().and_then(|inner| inner.borrow().kept(id));
        kept.map_or_else(|| status(None), |kept| kept.status())
    }

    /// Where the positioned pump `id` is, as [Pumps::position] says.
    pub fn position(&self, id: &PumpId) -> Option<Position> {
        let kept = self.0.upgrade()?.borrow().kept(id)?;
        Some(*locked(&kept.position))
    }

    /// How the positioned batched pump `id` seals its batches, as [Pumps::seal] says.
    pub fn seal(&self, id: &PumpId) -> Option<BatchSeal> {
        self.0.upgrade()?.borrow().kept(id)?.seal
    }

    /// The watches with an item since the last call, as [Pumps::take_changed] gives them.
    pub fn take_changed(&self) -> Vec<PumpId> {
        self.0
            .upgrade()
            .map(|inner| std::mem::take(&mut inner.borrow_mut().changed))
            .unwrap_or_default()
    }

    /// The sink `id`, as [Pumps::sink] gives it, with items that need not be `Send`.
    pub fn sink<T: 'static>(
        &self,
        id: PumpId,
        limits: &SinkLimits,
        credit: Option<SinkCredit>,
    ) -> SinkSession<T> {
        let new = || {
            let session = SinkSession::new(limits, credit);
            (session.clone(), Box::new(session) as Box<dyn AnySink>)
        };
        match self.0.upgrade() {
            Some(inner) => inner.borrow_mut().sink(id, new),
            None => new().0,
        }
    }

    /// Run the implementation's `call` reading a sink, as [Pumps::start_sink] does, from a future that need not be
    /// `Send`.
    pub fn start_sink<T, C, F, R, S>(&self, id: PumpId, session: &SinkSession<T>, call: C, ser: S)
    where
        T: 'static,
        C: FnOnce(SinkSource<T>) -> F,
        F: Future<Output = R> + 'static,
        S: FnMut(&StreamSideband, &mut [u8]) -> Result<usize, ShrinkWrapError> + 'static,
    {
        let source = session.start();
        let pump = SinkPumpOf::of(&source);
        // the result reaches nobody: a sink has no answer
        let call = call(source);
        let call: Pin<Box<dyn Future<Output = ()>>> = Box::pin(async move {
            let _ = call.await;
        });
        self.add(id, pump.with_call(call), ser);
    }

    /// Completes when a watch had an item not taken yet, as [Pumps::changed] does.
    pub fn changed(&self) -> impl Future<Output = ()> + 'static {
        let inner = self.0.clone();
        std::future::poll_fn(move |cx| {
            let Some(inner) = inner.upgrade() else {
                return Poll::Pending;
            };
            inner.borrow_mut().poll_changed(cx)
        })
    }
}

impl PumpHandle for Pumps {
    fn remove(&self, id: PumpId) {
        Pumps::remove(self, id);
    }
}

impl PumpHandle for LocalPumps {
    fn remove(&self, id: PumpId) {
        LocalPumps::remove(self, id);
    }
}

impl sealed::Kind for Pumps {
    type Set = PumpSet;

    fn new_set() -> (PumpSet, Pumps) {
        let set = Arc::new(Mutex::new(Inner::default()));
        let handle = Pumps(Arc::downgrade(&set));
        (PumpSet(set), handle)
    }
}

impl sealed::Kind for LocalPumps {
    type Set = LocalPumpSet;

    fn new_set() -> (LocalPumpSet, LocalPumps) {
        let set = Rc::new(RefCell::new(Inner::default()));
        let handle = LocalPumps(Rc::downgrade(&set));
        (LocalPumpSet(set), handle)
    }
}

impl PumpSetOps for PumpSet {
    fn start_added(&self) {
        locked(&self.0).start_added();
    }

    fn poll_into(
        &self,
        cx: &mut Context<'_>,
        outbox: &Outbox,
        buf: &mut GrowBuffer,
        now: Instant,
    ) -> Pumped {
        locked(&self.0).poll_into(cx, outbox, buf, now)
    }
}

impl PumpSetOps for LocalPumpSet {
    fn start_added(&self) {
        self.0.borrow_mut().start_added();
    }

    fn poll_into(
        &self,
        cx: &mut Context<'_>,
        outbox: &Outbox,
        buf: &mut GrowBuffer,
        now: Instant,
    ) -> Pumped {
        self.0.borrow_mut().poll_into(cx, outbox, buf, now)
    }
}

impl<P: Pump + ?Sized, S: AnySink + ?Sized> Inner<P, S> {
    fn add(&mut self, id: PumpId, pump: Box<P>) {
        self.remove(&id);
        self.added.push((id, pump));
    }

    fn remove(&mut self, id: &PumpId) {
        self.added.retain(|(i, _)| i != id);
        self.running.retain(|(i, _)| i != id);
        self.changed.retain(|i| i != id);
        self.kept.retain(|(i, _)| i != id);
    }

    fn kept(&self, id: &PumpId) -> Option<Kept> {
        self.kept
            .iter()
            .find(|(i, _)| i == id)
            .map(|(_, kept)| kept.clone())
    }

    /// Add a reliable stream's pump. One made for a `Resend` keeps the stream's window; it is dropped when the
    /// stream was closed or opened anew since.
    fn add_reliable(&mut self, id: PumpId, pump: Box<P>, kept: Kept, is_resent: bool) {
        let is_same = self.kept(&id).is_some_and(|now| {
            let (now, new) = (now.sending.as_ref(), kept.sending.as_ref());
            now.zip(new).is_some_and(|(now, new)| Arc::ptr_eq(now, new))
        });
        if is_resent && !is_same {
            return;
        }
        self.add(id.clone(), pump);
        self.kept.push((id, kept));
    }

    /// The connection polls its pumps again.
    fn wake(&mut self) {
        if let Some(waker) = self.connection.take() {
            waker.wake();
        }
    }

    fn poll_changed(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if self.changed.is_empty() {
            self.watcher = Some(cx.waker().clone());
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    }

    fn start_added(&mut self) {
        if self.added.is_empty() {
            return;
        }
        let added = std::mem::take(&mut self.added);
        self.running.extend(added);
        self.wake();
    }

    fn poll_into(
        &mut self,
        cx: &mut Context<'_>,
        outbox: &Outbox,
        buf: &mut GrowBuffer,
        now: Instant,
    ) -> Pumped {
        self.connection = Some(cx.waker().clone());
        let mut queued = false;
        let mut ended = false;
        let (changed, watcher) = (&mut self.changed, &mut self.watcher);
        self.running.retain_mut(|(id, pump)| {
            while outbox.has_room() {
                match pump.poll_event(cx, buf, now) {
                    Poll::Ready(Some(Polled::Event(Ok(len)))) => {
                        queued |=
                            outbox.try_push(&buf.bytes()[..len], wire_weaver::Priority::NORMAL);
                    }
                    // too long for the link: the item is skipped, the stream goes on
                    Poll::Ready(Some(Polled::Event(Err(_)))) => {}
                    Poll::Ready(Some(Polled::Changed)) => {
                        if !changed.contains(id) {
                            changed.push(id.clone());
                        }
                        if let Some(waker) = watcher.take() {
                            waker.wake();
                        }
                    }
                    Poll::Ready(None) => {
                        ended = true;
                        return false;
                    }
                    Poll::Pending => return true,
                }
            }
            // the outbox wakes the connection when it has room again
            true
        });
        if ended {
            self.forget_idle_sinks();
        }
        // without room no pump is polled, and a wake that is due would come again and again
        let wake = outbox
            .has_room()
            .then(|| {
                self.running
                    .iter()
                    .filter_map(|(_, pump)| pump.wake())
                    .min()
            })
            .flatten();
        Pumped { queued, wake }
    }

    /// Forget the sinks without a session or an open credit session.
    fn forget_idle_sinks(&mut self) {
        self.sinks.retain(|(_, sink)| !sink.is_idle());
    }

    /// The sink `id` of item type `T`, made by `new` if there is none (or one of another type).
    fn sink<T: 'static>(
        &mut self,
        id: PumpId,
        new: impl FnOnce() -> (SinkSession<T>, Box<S>),
    ) -> SinkSession<T> {
        if let Some(session) = self
            .sinks
            .iter()
            .find(|(i, _)| *i == id)
            .and_then(|(_, sink)| sink.as_any().downcast_ref::<SinkSession<T>>())
        {
            return session.clone();
        }
        self.forget_idle_sinks();
        self.sinks.retain(|(i, _)| *i != id);
        let (session, sink) = new();
        self.sinks.push((id, sink));
        session
    }

    fn counts(&self) -> (usize, usize) {
        (self.added.len(), self.running.len())
    }
}

/// How many pumps run and wait to start; `ended` once the connection is gone.
impl std::fmt::Debug for Pumps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let counts = self.0.upgrade().map(|inner| locked(&inner).counts());
        debug_counts(f, "Pumps", counts)
    }
}

/// How many pumps run and wait to start; `ended` once the connection is gone.
impl std::fmt::Debug for LocalPumps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let counts = self.0.upgrade().map(|inner| inner.borrow().counts());
        debug_counts(f, "LocalPumps", counts)
    }
}

fn debug_counts(
    f: &mut std::fmt::Formatter<'_>,
    name: &str,
    counts: Option<(usize, usize)>,
) -> std::fmt::Result {
    let Some((added, running)) = counts else {
        return write!(f, "{name}(ended)");
    };
    f.debug_struct(name)
        .field("added", &added)
        .field("running", &running)
        .finish()
}

/// What a pump's next item came to.
pub(crate) enum Polled {
    /// An event serialized into the buffer: its length.
    Event(Result<usize, ShrinkWrapError>),
    /// A watch's item: nothing to send, the pump's id changed.
    Changed,
}

/// A sink's session with its item type hidden, as the connection keeps it.
pub(crate) trait AnySink: Any {
    /// No call runs and no credit session is open: the connection may forget it.
    fn is_idle(&self) -> bool;

    /// For the session's own type.
    fn as_any(&self) -> &dyn Any;
}

impl<T: 'static> AnySink for SinkSession<T> {
    fn is_idle(&self) -> bool {
        SinkSession::is_idle(self)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A pump with its item type hidden.
pub(crate) trait Pump {
    /// The next item at `now`: serialized into `buf`, or a watch's change.
    fn poll_event(
        &mut self,
        cx: &mut Context<'_>,
        buf: &mut GrowBuffer,
        now: Instant,
    ) -> Poll<Option<Polled>>;

    /// When the pump wants to be polled again even without a new item.
    fn wake(&self) -> Option<Instant> {
        None
    }
}

/// The end event of a pump that has none.
type NoEnd = fn(&mut [u8]) -> Result<usize, ShrinkWrapError>;

/// A pump's items, `S` a boxed stream of `T`: `None` once they ended.
pub(crate) struct Items<S, F, E> {
    items: Option<S>,
    ser: F,
    /// Sent once after the items ended.
    end: Option<E>,
}

impl<S, F, E> Items<S, F, E> {
    pub(crate) fn new(items: S, ser: F, end: Option<E>) -> Self {
        Items {
            items: Some(items),
            ser,
            end,
        }
    }
}

impl<S, T, F, E> Pump for Items<Pin<Box<S>>, F, E>
where
    S: Stream<Item = T> + ?Sized,
    F: FnMut(&T, &mut [u8]) -> Result<usize, ShrinkWrapError>,
    E: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
{
    fn poll_event(
        &mut self,
        cx: &mut Context<'_>,
        buf: &mut GrowBuffer,
        _now: Instant,
    ) -> Poll<Option<Polled>> {
        if let Some(items) = self.items.as_mut() {
            match items.as_mut().poll_next(cx) {
                Poll::Ready(Some(item)) => {
                    let sent = buf.write(|buf| (self.ser)(&item, buf));
                    return Poll::Ready(Some(Polled::Event(sent)));
                }
                Poll::Ready(None) => self.items = None,
                Poll::Pending => return Poll::Pending,
            }
        }
        Poll::Ready(self.end.take().map(|end| Polled::Event(buf.write(end))))
    }
}

/// A watch's items, `S` a boxed stream: each one after the first a change.
struct Watch<S> {
    items: S,
    /// The first item, the state at the open, was taken.
    opened: bool,
}

impl<S: Stream + ?Sized> Pump for Watch<Pin<Box<S>>> {
    fn poll_event(
        &mut self,
        cx: &mut Context<'_>,
        _buf: &mut GrowBuffer,
        _now: Instant,
    ) -> Poll<Option<Polled>> {
        loop {
            match self.items.as_mut().poll_next(cx) {
                Poll::Ready(Some(_)) if !self.opened => self.opened = true,
                polled => return polled.map(|item| item.map(|_| Polled::Changed)),
            }
        }
    }
}
