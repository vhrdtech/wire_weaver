//! Request context passed to every server handler, and the means to send events (stream updates, property
//! change notifications, deferred replies) from handlers and from the rest of the event loop.

use core::cell::RefCell;
use core::future::{Future, poll_fn};
use core::pin::Pin;
use core::task::Poll;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex, RawMutex};
use shrink_wrap::prelude::{BufWriter, SerializeShrinkWrap, ShrinkWrapError};

use crate::{CallContext, ConnectionId, Priority};

/// How an event goes out: its priority, and for a reply the connection of its request (TR-28).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Route {
    /// A reply's request's priority, [Priority::NORMAL] for any other event.
    pub priority: Priority,
    /// The connection a reply goes to. `None` for any other event: a server with several connections sends it to
    /// each of them.
    pub connection: Option<ConnectionId>,
}

impl Route {
    /// An event that answers no request: [Priority::NORMAL], to every connection.
    pub const EVENT: Route = Route {
        priority: Priority::NORMAL,
        connection: None,
    };

    /// A reply to a request of `priority` that came on `connection`.
    pub const fn reply(priority: Priority, connection: ConnectionId) -> Self {
        Route {
            priority,
            connection: Some(connection),
        }
    }

    /// The route of a reply to `call`.
    pub const fn reply_to(call: &CallContext) -> Self {
        Self::reply(call.priority, call.connection)
    }
}

/// A serialized `ww_client_server::Event` and its [Route]: what a [MessageSink] sends and an [EventBuffer] keeps.
/// Which request it answers is in the event itself.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SerializedEvent<'a> {
    bytes: &'a [u8],
    route: Route,
}

impl<'a> SerializedEvent<'a> {
    /// `bytes` must be a serialized `ww_client_server::Event`; `route` is [Route::EVENT] unless it is a reply.
    #[inline(always)]
    pub const fn new(bytes: &'a [u8], route: Route) -> Self {
        SerializedEvent { bytes, route }
    }

    /// The serialized `ww_client_server::Event`.
    #[inline(always)]
    pub const fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    #[inline(always)]
    pub const fn route(&self) -> Route {
        self.route
    }

    /// A sink that accumulates messages into frames flushes an urgent one ([Priority::is_urgent]) at once (SRV-42).
    #[inline(always)]
    pub const fn priority(&self) -> Priority {
        self.route.priority
    }

    /// See [Route::connection].
    #[inline(always)]
    pub const fn connection(&self) -> Option<ConnectionId> {
        self.route.connection
    }
}

/// Sends serialized events out, e.g., into a framer of a link.
pub trait MessageSink {
    /// Send `event`; a sink that accumulates messages into frames flushes an urgent one at once
    /// ([SerializedEvent::priority], SRV-42). An error means it was not sent; the sink logs why.
    fn send(&mut self, event: SerializedEvent<'_>) -> impl Future<Output = Result<(), ()>>;

    /// The longest message the link takes now: it refuses a longer one each time. No limit by default, and while no
    /// host is connected.
    fn max_message_len(&self) -> usize {
        usize::MAX
    }

    /// Whether the client on `connection` is known to be gone: its session was one of this link's and is down. `false`
    /// for every other connection, and where nothing tells, as by default.
    fn is_gone(&self, connection: ConnectionId) -> bool {
        _ = connection;
        false
    }
}

/// Same as [MessageSink], for code without async (`use_async = false` servers, blocking event loops).
pub trait BlockingMessageSink {
    /// Same as [MessageSink::send].
    #[expect(
        clippy::result_unit_err,
        reason = "the only failure is that the message does not fit, there is nothing to add"
    )]
    fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()>;

    /// The longest message the link takes now: it refuses a longer one each time. No limit by default, and while no
    /// host is connected.
    fn max_message_len(&self) -> usize {
        usize::MAX
    }

    /// Same as [MessageSink::is_gone].
    fn is_gone(&self, connection: ConnectionId) -> bool {
        _ = connection;
        false
    }
}

impl<S: MessageSink + ?Sized> MessageSink for &mut S {
    fn send(&mut self, event: SerializedEvent<'_>) -> impl Future<Output = Result<(), ()>> {
        (**self).send(event)
    }

    fn max_message_len(&self) -> usize {
        (**self).max_message_len()
    }

    fn is_gone(&self, connection: ConnectionId) -> bool {
        (**self).is_gone(connection)
    }
}

impl<S: BlockingMessageSink + ?Sized> BlockingMessageSink for &mut S {
    fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
        (**self).send(event)
    }

    fn max_message_len(&self) -> usize {
        (**self).max_message_len()
    }

    fn is_gone(&self, connection: ConnectionId) -> bool {
        (**self).is_gone(connection)
    }
}

/// The sink of an async server's [EventBuffer], which has none: an async server drains its buffer into a
/// [MessageSink] in [EventBuffer::serve]. No value of it exists, so the code of a blocking sink is left out of the
/// dispatcher (SRV-66).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum NoSink {}

impl BlockingMessageSink for NoSink {
    fn send(&mut self, _event: SerializedEvent<'_>) -> Result<(), ()> {
        match *self {}
    }
}

/// Why an event was not sent.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum SendError {
    /// Serialization failed, most likely the event does not fit into the scratch buffer or into what is left of
    /// an [EventQueue].
    Serialize(ShrinkWrapError),
    /// The sink did not accept the message (link is down, message is too big, ...), the sink logs why.
    Sink,
}

impl From<ShrinkWrapError> for SendError {
    fn from(e: ShrinkWrapError) -> Self {
        SendError::Serialize(e)
    }
}

/// Where async code sends events to. Implemented by [EventWriter] (what `ww_device::Server` hands out), and
/// by [Context], so that generated `stream_data_ser()` `<name>_send` methods work the same inside and outside
/// of handlers.
pub trait EventOut {
    /// Serialize an event with `ser` into a scratch buffer and send it. `ser` returns the length of the
    /// serialized event, which must start at the beginning of the buffer it is given. When it runs out of room it
    /// may be run again with a longer buffer.
    fn send_with<F>(&mut self, ser: F) -> impl Future<Output = Result<(), SendError>>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>;

    /// The longest event the buffer and the link take: a longer one is refused each time, the refusal of any other
    /// may pass (the link is busy or down, the queue full). No limit by default.
    fn max_message_len(&self) -> usize {
        usize::MAX
    }

    /// Whether the client on `connection` is known to be gone, see [MessageSink::is_gone]. A wrapper passes it on.
    fn is_gone(&self, connection: ConnectionId) -> bool {
        _ = connection;
        false
    }

    /// Serialize and send a whole event (usually `ww_client_server::Event`).
    fn send_event<T: SerializeShrinkWrap>(
        &mut self,
        event: &T,
    ) -> impl Future<Output = Result<(), SendError>> {
        self.send_with(|scratch| ser_into(event, scratch))
    }

    /// [send_with](Self::send_with) for a deferred reply (generated `<method>_send_return`) to a request of
    /// `priority`, sent with that priority ([SerializedEvent::priority]). Same as [send_with](Self::send_with) by
    /// default.
    fn send_reply_with<F>(
        &mut self,
        route: Route,
        ser: F,
    ) -> impl Future<Output = Result<(), SendError>>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        _ = route;
        self.send_with(ser)
    }

    /// Send a serialized reply to a request of `priority` as is: one built outside of the scratch buffer, as the
    /// long replies of a `no_alloc = false` server are (CLT-55), reaches the sink without being copied. By default
    /// it is copied through [send_reply_with](Self::send_reply_with), and fails with [SendError::Serialize] when
    /// longer than the scratch buffer.
    fn send_reply_bytes(
        &mut self,
        route: Route,
        message: &[u8],
    ) -> impl Future<Output = Result<(), SendError>> {
        self.send_reply_with(route, |scratch| copy_into(message, scratch))
    }
}

/// Same as [EventOut], for code without async (`use_async = false` servers, blocking event loops).
/// Generated `stream_data_ser()` methods are `<name>_send_blocking`.
pub trait BlockingEventOut {
    /// Serialize an event with `ser` into a scratch buffer and send it. `ser` returns the length of the
    /// serialized event, which must start at the beginning of the buffer it is given. When it runs out of room it
    /// may be run again with a longer buffer.
    fn send_with_blocking<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>;

    /// The longest event the buffer and the link take: a longer one is refused each time, the refusal of any other
    /// may pass (the link is busy or down, the queue full). No limit by default.
    fn max_message_len(&self) -> usize {
        usize::MAX
    }

    /// Same as [EventOut::is_gone].
    fn is_gone(&self, connection: ConnectionId) -> bool {
        _ = connection;
        false
    }

    /// Serialize and send a whole event (usually `ww_client_server::Event`).
    fn send_event_blocking<T: SerializeShrinkWrap>(&mut self, event: &T) -> Result<(), SendError> {
        self.send_with_blocking(|scratch| ser_into(event, scratch))
    }

    /// [send_with_blocking](Self::send_with_blocking) for a deferred reply (generated
    /// `<method>_send_return_blocking`) to a request of `priority`, sent with that priority. Same as
    /// [send_with_blocking](Self::send_with_blocking) by default.
    fn send_reply_with_blocking<F>(&mut self, route: Route, ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        _ = route;
        self.send_with_blocking(ser)
    }

    /// Same as [EventOut::send_reply_bytes].
    fn send_reply_bytes_blocking(&mut self, route: Route, message: &[u8]) -> Result<(), SendError> {
        self.send_reply_with_blocking(route, |scratch| copy_into(message, scratch))
    }
}

fn copy_into(message: &[u8], scratch: &mut [u8]) -> Result<usize, ShrinkWrapError> {
    let to = scratch
        .get_mut(..message.len())
        .ok_or(ShrinkWrapError::OutOfBoundsWriteRawSlice)?;
    to.copy_from_slice(message);
    Ok(message.len())
}

fn ser_into<T: SerializeShrinkWrap>(
    value: &T,
    scratch: &mut [u8],
) -> Result<usize, ShrinkWrapError> {
    let mut wr = BufWriter::new(scratch);
    value.ser_shrink_wrap(&mut wr)?;
    Ok(wr.finish()?.len())
}

/// A [MessageSink] with a scratch buffer to serialize events into.
pub struct EventWriter<'s, S> {
    pub sink: S,
    scratch: Scratch<'s>,
}

/// Where an [EventWriter] serializes events.
enum Scratch<'s> {
    Fixed(&'s mut [u8]),
    /// As long as the events need it to be.
    #[cfg(feature = "std")]
    Grow(&'s mut crate::grow::GrowBuffer),
}

impl Scratch<'_> {
    /// The longest event it holds.
    fn len_max(&self) -> usize {
        match self {
            Scratch::Fixed(scratch) => scratch.len(),
            #[cfg(feature = "std")]
            Scratch::Grow(scratch) => scratch.len_max(),
        }
    }

    /// The event `ser` writes.
    #[inline(always)]
    fn write(
        &mut self,
        mut ser: impl FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    ) -> Result<&[u8], ShrinkWrapError> {
        match self {
            Scratch::Fixed(scratch) => {
                let len = ser(scratch)?;
                Ok(&scratch[..len])
            }
            #[cfg(feature = "std")]
            Scratch::Grow(scratch) => {
                let len = scratch.write(ser)?;
                Ok(&scratch.bytes()[..len])
            }
        }
    }
}

impl<'s, S> EventWriter<'s, S> {
    /// Events up to the length of `scratch`.
    pub fn new(sink: S, scratch: &'s mut [u8]) -> Self {
        EventWriter {
            sink,
            scratch: Scratch::Fixed(scratch),
        }
    }

    /// Events up to the limit of `scratch`, which grows to the longest one.
    #[cfg(feature = "std")]
    pub fn growing(sink: S, scratch: &'s mut crate::grow::GrowBuffer) -> Self {
        EventWriter {
            sink,
            scratch: Scratch::Grow(scratch),
        }
    }
}

impl<S: MessageSink> EventOut for EventWriter<'_, S> {
    async fn send_with<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let event = self.scratch.write(ser)?;
        self.sink
            .send(SerializedEvent::new(event, Route::EVENT))
            .await
            .map_err(|_| SendError::Sink)
    }

    async fn send_reply_with<F>(&mut self, route: Route, ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let event = self.scratch.write(ser)?;
        self.sink
            .send(SerializedEvent::new(event, route))
            .await
            .map_err(|_| SendError::Sink)
    }

    async fn send_reply_bytes(&mut self, route: Route, message: &[u8]) -> Result<(), SendError> {
        self.sink
            .send(SerializedEvent::new(message, route))
            .await
            .map_err(|_| SendError::Sink)
    }

    fn max_message_len(&self) -> usize {
        self.sink.max_message_len().min(self.scratch.len_max())
    }

    fn is_gone(&self, connection: ConnectionId) -> bool {
        self.sink.is_gone(connection)
    }
}

impl<S: BlockingMessageSink> BlockingEventOut for EventWriter<'_, S> {
    fn send_with_blocking<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let event = self.scratch.write(ser)?;
        self.sink
            .send(SerializedEvent::new(event, Route::EVENT))
            .map_err(|_| SendError::Sink)
    }

    fn send_reply_with_blocking<F>(&mut self, route: Route, ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let event = self.scratch.write(ser)?;
        self.sink
            .send(SerializedEvent::new(event, route))
            .map_err(|_| SendError::Sink)
    }

    fn send_reply_bytes_blocking(&mut self, route: Route, message: &[u8]) -> Result<(), SendError> {
        self.sink
            .send(SerializedEvent::new(message, route))
            .map_err(|_| SendError::Sink)
    }

    fn max_message_len(&self) -> usize {
        self.sink.max_message_len().min(self.scratch.len_max())
    }

    fn is_gone(&self, connection: ConnectionId) -> bool {
        self.sink.is_gone(connection)
    }
}

/// Bytes in front of each message of an [EventBuffer] kept in its buffer: its length (`u32`, little-endian), its
/// priority level with [HEADER_HAS_CONNECTION], and its connection (`u32`, little-endian, 0 without one).
const QUEUE_HEADER_LEN: usize = 9;

/// The longest message an empty [EventBuffer::in_band] over `buf_len` bytes holds, behind its header.
pub const fn in_band_capacity(buf_len: usize) -> usize {
    buf_len.saturating_sub(QUEUE_HEADER_LEN)
}

/// Set in a header's level byte when the message has a [Route::connection].
const HEADER_HAS_CONNECTION: u8 = 0x80;

/// The buffer behind an [EventQueue], the one type a server's dispatcher sends its events to (SRV-66).
///
/// A backend takes an [EventQueue] for every medium ([crate::WireWeaverAsyncApiBackend::process_bytes]), so a
/// firmware with several media compiles its dispatcher once. Where the events go depends on how the buffer is used:
///
/// - [with_blocking_sink](Self::with_blocking_sink): each event is serialized into the buffer and handed to the sink
///   at once, as [EventWriter] does (`ww_device::blocking::Server`).
/// - [serve](Self::serve): an async server runs the dispatcher inside it. A handler's send waits while the buffer
///   holds a message, `serve` drains the buffer into the sink, then the send goes on: each event may take the whole
///   buffer, as with [EventWriter], and a slow sink holds the handler back.
/// - Neither: messages accumulate until [drain](Self::drain). One that doesn't fit what is left fails with
///   [SendError::Serialize] and is counted ([dropped](Self::dropped)).
///
/// A deferred reply keeps its request's priority, so an urgent one is still flushed at once (SRV-42). With `std`, a
/// reply longer than the buffer ([EventOut::send_reply_bytes], CLT-55) goes to an owned overflow, sent in order after
/// the messages before it.
///
/// `M` locks the state for a few instructions at a time, never while a message is serialized: [NoopRawMutex] where
/// the server runs in thread mode, [CriticalSectionRawMutex] (the default) where its future must be `Send`, for an
/// interrupt executor or a host runtime ([crate::WireWeaverAsyncApiBackend::Lock]). `S` is the type of a
/// [with_blocking_sink](Self::with_blocking_sink) sink. An async server's buffer has none, the default [NoSink], so
/// its dispatcher carries no code for one; a sync server ([crate::WireWeaverApiBackend]) takes a
/// [BlockingEventBuffer], whose sink need not be `Send`.
pub struct EventBuffer<'b, M = CriticalSectionRawMutex, S: ?Sized = NoSink> {
    // never contended: a send runs while the dispatcher is polled, a drain while it is not; a borrow that fails is
    // a send from inside another one, refused
    state: Mutex<M, RefCell<QueueState<'b, S>>>,
}

/// The [EventBuffer] of a sync server: its blocking sink need not be `Send`.
pub type BlockingEventBuffer<'b> = EventBuffer<'b, NoopRawMutex, dyn BlockingMessageSink + 'b>;

struct QueueState<'b, S: ?Sized> {
    buf: &'b mut [u8],
    /// Bytes of `buf` the queued messages take.
    len: usize,
    /// The first message's length and priority: its header is kept here, so that it may take the whole buffer.
    first: Option<(usize, Route)>,
    /// Every message behind its header in `buf` ([EventBuffer::in_band]), no overflow.
    in_band: bool,
    /// Inside [EventBuffer::serve]: a send waits for a drain instead of failing.
    serving: bool,
    /// A send waits for [EventBuffer::serve] to drain the buffer.
    wants_drain: bool,
    dropped: u32,
    refused: u32,
    /// The link's limit: a longer message is refused when it is sent ([EventBuffer::max_message_len]).
    max_message_len: usize,
    sink: Option<&'b mut S>,
    /// Messages after one longer than `buf`, each behind its header.
    #[cfg(feature = "std")]
    overflow: Vec<u8>,
}

/// Where [EventBuffer::push] serializes a message, taken out of the state while `ser` runs, outside the lock.
enum Reserved<'b> {
    /// `buf` from `start`.
    Buf { buf: &'b mut [u8], start: usize },
    /// Behind the overflow, with up to `room` bytes, `max` the link's limit.
    #[cfg(feature = "std")]
    Overflow {
        overflow: Vec<u8>,
        room: usize,
        max: usize,
    },
}

/// What [EventBuffer::drain] sends: the buffer is taken out of the state while the sink awaits.
struct Taken<'b> {
    buf: &'b mut [u8],
    len: usize,
    first: Option<(usize, Route)>,
    #[cfg(feature = "std")]
    overflow: Vec<u8>,
}

impl<'b, M: RawMutex> EventBuffer<'b, M> {
    /// Messages in `buf`, the first one without a header: it may take the whole buffer.
    pub fn new(buf: &'b mut [u8]) -> Self {
        Self::with(buf, false, None)
    }

    /// Every message behind its header in `buf`, the format [first_entry](Self::first_entry) reads from the first
    /// [queued_bytes](Self::queued_bytes), and no overflow: for an outbox that keeps the bytes.
    pub fn in_band(buf: &'b mut [u8]) -> Self {
        Self::with(buf, true, None)
    }
}

impl EventBuffer<'_> {
    /// The first message of `bytes`, the start of an [in_band](Self::in_band) buffer
    /// ([queued_bytes](Self::queued_bytes) of it), and the rest after it; `None` at the end, or when `bytes` ends
    /// inside a message.
    pub fn first_entry(bytes: &[u8]) -> Option<(SerializedEvent<'_>, &[u8])> {
        let (header, tail) = bytes.split_first_chunk::<QUEUE_HEADER_LEN>()?;
        let [l0, l1, l2, l3, level, c0, c1, c2, c3] = *header;
        let len = usize::try_from(u32::from_le_bytes([l0, l1, l2, l3])).ok()?;
        let (bytes, tail) = tail.split_at_checked(len)?;
        let connection = (level & HEADER_HAS_CONNECTION != 0)
            .then(|| ConnectionId(u32::from_le_bytes([c0, c1, c2, c3])));
        let route = Route {
            priority: Priority::saturating(level & !HEADER_HAS_CONNECTION),
            connection,
        };
        Some((SerializedEvent::new(bytes, route), tail))
    }
}

impl<'b> BlockingEventBuffer<'b> {
    /// Each message goes to `sink` as soon as it is serialized into `buf`.
    pub fn with_blocking_sink(
        buf: &'b mut [u8],
        sink: &'b mut (dyn BlockingMessageSink + 'b),
    ) -> Self {
        Self::with(buf, false, Some(sink))
    }

    /// [EventBuffer::new] for a sync server.
    pub fn new_blocking(buf: &'b mut [u8]) -> Self {
        Self::with(buf, false, None)
    }

    /// [EventBuffer::in_band] for a sync server.
    pub fn in_band_blocking(buf: &'b mut [u8]) -> Self {
        Self::with(buf, true, None)
    }
}

impl<'b, M: RawMutex, S: BlockingMessageSink + ?Sized> EventBuffer<'b, M, S> {
    fn with(buf: &'b mut [u8], in_band: bool, sink: Option<&'b mut S>) -> Self {
        EventBuffer {
            state: Mutex::new(RefCell::new(QueueState {
                buf,
                len: 0,
                first: None,
                in_band,
                serving: false,
                wants_drain: false,
                dropped: 0,
                refused: 0,
                max_message_len: usize::MAX,
                sink,
                #[cfg(feature = "std")]
                overflow: Vec::new(),
            })),
        }
    }

    /// Refuse a message longer than `len`, the link's limit, when it is sent ([SendError::Sink], counted in
    /// [refused](Self::refused)), not later in a drain: a handler then still answers its call with an error (CLT-55).
    pub fn max_message_len(mut self, len: usize) -> Self {
        self.state.get_mut().get_mut().max_message_len = len;
        self
    }

    /// The handle a dispatcher sends through.
    pub fn queue(&'b self) -> EventQueue<'b, M, S> {
        EventQueue { buffer: self }
    }

    /// Nothing queued.
    pub fn is_empty(&self) -> bool {
        self.with_state(|s| !s.has_queued()).unwrap_or(false)
    }

    /// Bytes the queued messages take at the start of the buffer: what [first_entry](Self::first_entry) reads for an
    /// [in_band](Self::in_band) one.
    pub fn queued_bytes(&self) -> usize {
        self.with_state(|s| s.len).unwrap_or(0)
    }

    /// The longest message that still fits the buffer.
    pub fn room(&self) -> usize {
        self.with_state(|s| s.room()).unwrap_or(0)
    }

    /// See [EventOut::max_message_len].
    fn longest_message(&self) -> usize {
        self.with_state(|s| {
            let Some(sink) = s.sink.as_deref() else {
                // a longer one than the buffer goes to the overflow
                #[cfg(feature = "std")]
                return s.max_message_len;
                #[cfg(not(feature = "std"))]
                return s.max_message_len.min(s.capacity());
            };
            let limit = sink.max_message_len().min(s.max_message_len);
            limit.min(s.capacity())
        })
        .unwrap_or(usize::MAX)
    }

    /// Messages refused because they didn't fit.
    pub fn dropped(&self) -> u32 {
        self.with_state(|s| s.dropped).unwrap_or(0)
    }

    /// Messages the sink refused, in drains and with a blocking sink, and those over the
    /// [max_message_len](Self::max_message_len).
    pub fn refused(&self) -> u32 {
        self.with_state(|s| s.refused).unwrap_or(0)
    }

    /// Drop the queued messages; the counters stay.
    pub fn clear(&self) {
        self.with_state(|s| {
            s.len = 0;
            s.first = None;
            #[cfg(feature = "std")]
            s.overflow.clear();
        });
    }

    /// Call `f` with each queued message, in order.
    pub fn for_each(&self, mut f: impl FnMut(SerializedEvent<'_>)) {
        // `f` may be slow: it reads the messages with the buffer taken out of the state, outside the lock
        let Some(taken) = self.take() else {
            return;
        };
        entries_of(taken.buf.get(..taken.len).unwrap_or_default(), taken.first).for_each(&mut f);
        #[cfg(feature = "std")]
        entries_of(&taken.overflow, None).for_each(&mut f);
        self.restore(taken);
    }

    /// Run `dispatch`, the dispatcher's future sending to this buffer's [queue](Self::queue), and drain the buffer
    /// into `sink` whenever a send waits for room, then once more after it returns. A send never waits outside of
    /// `serve`. The caller pins `dispatch` where it builds it (`core::pin::pin!`): taken by value, the future (half
    /// a kilobyte in a firmware) was copied into `serve`'s.
    pub async fn serve<F: Future>(
        &self,
        mut dispatch: Pin<&mut F>,
        sink: &mut impl MessageSink,
    ) -> F::Output {
        self.set_serving(true);
        let output = loop {
            // a send waiting for a drain registers no waker: it is polled again here right after the drain
            let step = poll_fn(|cx| match dispatch.as_mut().poll(cx) {
                Poll::Ready(output) => Poll::Ready(Some(output)),
                Poll::Pending if self.take_wants_drain() => Poll::Ready(None),
                Poll::Pending => Poll::Pending,
            })
            .await;
            match step {
                Some(output) => break output,
                None => _ = self.drain(sink).await,
            }
        };
        self.set_serving(false);
        _ = self.drain(sink).await;
        output
    }

    /// Send the queued messages to `sink` in order, each with its priority, and empty the buffer.
    /// Goes on past a message the sink refuses (the sink logs why); returns how many it refused.
    pub async fn drain(&self, sink: &mut impl MessageSink) -> u32 {
        let Some(taken) = self.take() else {
            return 0;
        };
        let mut refused = 0u32;
        for e in entries_of(taken.buf.get(..taken.len).unwrap_or_default(), taken.first) {
            refused = refused.saturating_add(u32::from(send_async(sink, e).await.is_err()));
        }
        #[cfg(feature = "std")]
        for e in entries_of(&taken.overflow, None) {
            refused = refused.saturating_add(u32::from(send_async(sink, e).await.is_err()));
        }
        self.put_back(taken, refused);
        refused
    }

    /// Same as [drain](Self::drain), into a [BlockingMessageSink].
    pub fn drain_blocking(&self, sink: &mut impl BlockingMessageSink) -> u32 {
        let Some(taken) = self.take() else {
            return 0;
        };
        let mut refused = 0u32;
        for e in entries_of(taken.buf.get(..taken.len).unwrap_or_default(), taken.first) {
            refused = refused.saturating_add(u32::from(send_blocking(sink, e).is_err()));
        }
        #[cfg(feature = "std")]
        for e in entries_of(&taken.overflow, None) {
            refused = refused.saturating_add(u32::from(send_blocking(sink, e).is_err()));
        }
        self.put_back(taken, refused);
        refused
    }

    fn take(&self) -> Option<Taken<'b>> {
        self.with_state(|s| Taken {
            buf: core::mem::take(&mut s.buf),
            len: core::mem::take(&mut s.len),
            first: s.first.take(),
            #[cfg(feature = "std")]
            overflow: core::mem::take(&mut s.overflow),
        })
    }

    /// The buffer back after a drain: empty, `refused` more messages refused.
    fn put_back(&self, taken: Taken<'b>, refused: u32) {
        self.with_state(|s| {
            s.buf = taken.buf;
            s.refused = s.refused.saturating_add(refused);
            #[cfg(feature = "std")]
            {
                let mut overflow = taken.overflow;
                overflow.clear();
                s.overflow = overflow;
            }
        });
    }

    /// The buffer back as it was taken, its messages still queued.
    fn restore(&self, taken: Taken<'b>) {
        self.with_state(|s| {
            s.buf = taken.buf;
            s.len = taken.len;
            s.first = taken.first;
            #[cfg(feature = "std")]
            {
                s.overflow = taken.overflow;
            }
        });
    }

    fn set_serving(&self, serving: bool) {
        self.with_state(|s| {
            s.serving = serving;
            s.wants_drain = false;
        });
    }

    fn take_wants_drain(&self) -> bool {
        self.with_state(|s| core::mem::take(&mut s.wants_drain))
            .unwrap_or(false)
    }

    /// Inside [serve](Self::serve), wait until a message of `len` bytes fits (any length when `None`: the buffer is
    /// empty); ready at once elsewhere.
    fn room_for(&self, len: Option<usize>) -> impl Future<Output = ()> + '_ {
        poll_fn(move |_| {
            let wait = self.with_state(|s| {
                let full = match len {
                    None => s.has_queued(),
                    Some(len) => s.has_queued() && !s.fits(len),
                };
                let wait = s.serving && s.sink.is_none() && full;
                s.wants_drain |= wait;
                wait
            });
            if wait == Some(true) {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
    }

    /// `f` with the state, in a short lock; `None` from inside another one.
    #[inline(always)]
    fn with_state<R>(&self, f: impl FnOnce(&mut QueueState<'b, S>) -> R) -> Option<R> {
        self.state
            .lock(|c| c.try_borrow_mut().ok().map(|mut s| f(&mut s)))
    }

    /// Serialize a message with `ser` outside the lock: `priority` is a reply's, [Priority::NORMAL] for an event.
    #[inline(always)]
    fn push<F>(&self, route: Route, mut ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.push_dyn(route, &mut ser)
    }

    /// [push](Self::push), one copy for all serializers of a firmware.
    #[inline(never)]
    fn push_dyn(
        &self,
        route: Route,
        ser: &mut dyn FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    ) -> Result<(), SendError> {
        match self.reserve()? {
            Reserved::Buf { buf, start } => {
                let (room, len) = match buf.get_mut(start..) {
                    Some(free) => (free.len(), ser(free)),
                    None => (0, Err(ShrinkWrapError::OutOfBoundsWriteRawSlice)),
                };
                self.commit(route, buf, start, room, len)
            }
            #[cfg(feature = "std")]
            Reserved::Overflow {
                mut overflow,
                room,
                max,
            } => {
                let pushed = push_owned(&mut overflow, room, max, route, ser);
                self.commit_overflow(overflow, pushed)
            }
        }
    }

    /// Where the next message goes, taken out of the state.
    fn reserve(&self) -> Result<Reserved<'b>, SendError> {
        self.with_state(QueueState::reserve).ok_or(SendError::Sink)
    }

    /// The buffer back after `ser` wrote `len` bytes from `start`, which had `room`.
    fn commit(
        &self,
        route: Route,
        buf: &'b mut [u8],
        start: usize,
        room: usize,
        len: Result<usize, ShrinkWrapError>,
    ) -> Result<(), SendError> {
        self.with_state(|s| {
            s.buf = buf;
            s.finish(route, start, room, len)
        })
        .unwrap_or(Err(SendError::Sink))
    }

    /// The overflow back after a message went behind it.
    #[cfg(feature = "std")]
    fn commit_overflow(
        &self,
        overflow: Vec<u8>,
        pushed: Result<(), SendError>,
    ) -> Result<(), SendError> {
        self.with_state(|s| {
            s.overflow = overflow;
            s.count(pushed)
        })
        .unwrap_or(Err(SendError::Sink))
    }

    /// A message serialized elsewhere.
    fn push_bytes(&self, route: Route, message: &[u8]) -> Result<(), SendError> {
        match self.with_state(|s| s.push_bytes(route, message)) {
            Some(Some(pushed)) => pushed,
            Some(None) => self.push(route, |b| copy_into(message, b)),
            None => Err(SendError::Sink),
        }
    }
}

impl<'b, S: BlockingMessageSink + ?Sized> QueueState<'b, S> {
    fn has_queued(&self) -> bool {
        #[cfg(feature = "std")]
        if !self.overflow.is_empty() {
            return true;
        }
        self.len > 0
    }

    fn room(&self) -> usize {
        if self.len == 0 && !self.in_band {
            return self.buf.len();
        }
        self.buf
            .len()
            .saturating_sub(self.len)
            .saturating_sub(QUEUE_HEADER_LEN)
    }

    /// The longest message the empty buffer holds.
    fn capacity(&self) -> usize {
        if self.in_band {
            in_band_capacity(self.buf.len())
        } else {
            self.buf.len()
        }
    }

    /// A message of `len` bytes goes into the buffer, behind what is queued.
    fn fits(&self, len: usize) -> bool {
        #[cfg(feature = "std")]
        if !self.overflow.is_empty() {
            return false;
        }
        len <= self.room()
    }

    /// Where the next message goes ([EventBuffer::push]): a message to the sink, or the first one, may take the whole
    /// buffer (its header is kept aside), the others go behind theirs.
    fn reserve(&mut self) -> Reserved<'b> {
        #[cfg(feature = "std")]
        if self.sink.is_none() && !self.overflow.is_empty() {
            return Reserved::Overflow {
                overflow: core::mem::take(&mut self.overflow),
                room: self.buf.len(),
                max: self.max_message_len,
            };
        }
        let start = if self.sink.is_none() && (self.len > 0 || self.in_band) {
            self.len + QUEUE_HEADER_LEN
        } else {
            0
        };
        Reserved::Buf {
            buf: core::mem::take(&mut self.buf),
            start,
        }
    }

    /// The rest of a [EventBuffer::push], after `ser` wrote `len` bytes from `start` of `buf`, which had `room`.
    fn finish(
        &mut self,
        route: Route,
        start: usize,
        room: usize,
        len: Result<usize, ShrinkWrapError>,
    ) -> Result<(), SendError> {
        let pushed = self.finish_inner(route, start, room, len);
        self.count(pushed)
    }

    fn finish_inner(
        &mut self,
        route: Route,
        start: usize,
        room: usize,
        len: Result<usize, ShrinkWrapError>,
    ) -> Result<(), SendError> {
        let len = len?;
        // a length past the room it had is a broken writer: refused, never read past
        if len > room {
            return Err(too_long());
        }
        if let Some(sink) = self.sink.as_deref_mut() {
            let message = SerializedEvent::new(self.buf.get(..len).unwrap_or_default(), route);
            return send_blocking(sink, message).map_err(|()| SendError::Sink);
        }
        self.over_limit(len)?;
        if start != 0 {
            let header = header_of(len, route)?;
            if let Some(h) = self.buf.get_mut(self.len..start) {
                h.copy_from_slice(&header);
            }
            self.len = start + len;
        } else {
            self.first = Some((len, route));
            self.len = len;
        }
        Ok(())
    }

    fn count(&mut self, pushed: Result<(), SendError>) -> Result<(), SendError> {
        match pushed {
            Err(SendError::Serialize(_)) => self.dropped = self.dropped.saturating_add(1),
            Err(SendError::Sink) => self.refused = self.refused.saturating_add(1),
            Ok(()) => {}
        }
        pushed
    }

    /// A message of `len` bytes the sink would refuse: over the link's limit.
    fn over_limit(&self, len: usize) -> Result<(), SendError> {
        if len > self.max_message_len {
            return Err(SendError::Sink);
        }
        Ok(())
    }

    /// A message serialized elsewhere, to the sink, refused, or with `std` one longer than what is left to the
    /// overflow; `None`: it goes into the buffer ([EventBuffer::push]).
    fn push_bytes(&mut self, route: Route, message: &[u8]) -> Option<Result<(), SendError>> {
        if let Some(sink) = self.sink.as_deref_mut() {
            let message = SerializedEvent::new(message, route);
            let sent = send_blocking(sink, message).map_err(|()| SendError::Sink);
            return Some(self.count(sent));
        }
        if let Err(e) = self.over_limit(message.len()) {
            return Some(self.count(Err(e)));
        }
        #[cfg(feature = "std")]
        if !self.in_band && !self.fits(message.len()) {
            let max = self.max_message_len;
            let pushed = push_owned(&mut self.overflow, message.len(), max, route, |b| {
                copy_into(message, b)
            });
            return Some(self.count(pushed));
        }
        None
    }
}

fn too_long() -> SendError {
    SendError::Serialize(ShrinkWrapError::OutOfBoundsWriteRawSlice)
}

fn header_of(len: usize, route: Route) -> Result<[u8; QUEUE_HEADER_LEN], SendError> {
    let [l0, l1, l2, l3] = u32::try_from(len).map_err(|_| too_long())?.to_le_bytes();
    let (flag, connection) = match route.connection {
        Some(c) => (HEADER_HAS_CONNECTION, c.0),
        None => (0, 0),
    };
    let level = route.priority.level() | flag;
    let [c0, c1, c2, c3] = connection.to_le_bytes();
    Ok([l0, l1, l2, l3, level, c0, c1, c2, c3])
}

/// `ser` into `buf`; a length past the room it had is a broken writer: refused, never read past.
#[cfg(feature = "std")]
fn ser_checked<F>(buf: &mut [u8], mut ser: F) -> Result<usize, SendError>
where
    F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
{
    let room = buf.len();
    let len = ser(buf)?;
    if len > room {
        return Err(too_long());
    }
    Ok(len)
}

/// `ser` behind a header at the end of `overflow`, with up to `room` bytes.
#[cfg(feature = "std")]
fn push_owned<F>(
    overflow: &mut Vec<u8>,
    room: usize,
    max: usize,
    route: Route,
    ser: F,
) -> Result<(), SendError>
where
    F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
{
    let start = overflow.len();
    overflow.resize(start + QUEUE_HEADER_LEN + room, 0);
    let pushed = ser_checked(&mut overflow[start + QUEUE_HEADER_LEN..], ser).and_then(|len| {
        if len > max {
            return Err(SendError::Sink);
        }
        Ok((len, header_of(len, route)?))
    });
    match pushed {
        Ok((len, header)) => {
            overflow[start..start + QUEUE_HEADER_LEN].copy_from_slice(&header);
            overflow.truncate(start + QUEUE_HEADER_LEN + len);
            Ok(())
        }
        Err(e) => {
            overflow.truncate(start);
            Err(e)
        }
    }
}

/// Messages of `bytes`: the first one `first` long when its header is kept apart, the rest behind their headers.
fn entries_of(
    bytes: &[u8],
    first: Option<(usize, Route)>,
) -> impl Iterator<Item = SerializedEvent<'_>> {
    let (head, mut rest) = match first {
        Some((len, route)) => {
            let (head, rest) = bytes.split_at(len.min(bytes.len()));
            let head = SerializedEvent::new(head, route);
            (Some(head), rest)
        }
        None => (None, bytes),
    };
    head.into_iter().chain(core::iter::from_fn(move || {
        let (event, tail) = EventBuffer::first_entry(rest)?;
        rest = tail;
        Some(event)
    }))
}

/// Not `async`: a future of its own would keep a second `e` next to the sink's.
fn send_async(
    sink: &mut impl MessageSink,
    e: SerializedEvent<'_>,
) -> impl Future<Output = Result<(), ()>> {
    sink.send(e)
}

fn send_blocking(
    sink: &mut (impl BlockingMessageSink + ?Sized),
    e: SerializedEvent<'_>,
) -> Result<(), ()> {
    sink.send(e)
}

/// What a server's dispatcher sends its events to: a handle to an [EventBuffer] ([EventBuffer::queue]).
pub struct EventQueue<'q, M = CriticalSectionRawMutex, S: ?Sized = NoSink> {
    buffer: &'q EventBuffer<'q, M, S>,
}

/// The [EventQueue] of a sync server ([crate::WireWeaverApiBackend]): its blocking sink need not be `Send`.
pub type BlockingEventQueue<'q> = EventQueue<'q, NoopRawMutex, dyn BlockingMessageSink + 'q>;

impl<'q, M, S: ?Sized> EventQueue<'q, M, S> {
    /// The buffer behind the handle.
    pub fn buffer(&self) -> &'q EventBuffer<'q, M, S> {
        self.buffer
    }
}

impl<M: RawMutex, S: BlockingMessageSink + ?Sized> EventOut for EventQueue<'_, M, S> {
    async fn send_with<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.buffer.room_for(None).await;
        self.buffer.push(Route::EVENT, ser)
    }

    async fn send_reply_with<F>(&mut self, route: Route, ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.buffer.room_for(None).await;
        self.buffer.push(route, ser)
    }

    async fn send_reply_bytes(&mut self, route: Route, message: &[u8]) -> Result<(), SendError> {
        self.buffer.room_for(Some(message.len())).await;
        self.buffer.push_bytes(route, message)
    }

    fn max_message_len(&self) -> usize {
        self.buffer.longest_message()
    }
}

impl<M: RawMutex, S: BlockingMessageSink + ?Sized> BlockingEventOut for EventQueue<'_, M, S> {
    fn send_with_blocking<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.buffer.push(Route::EVENT, ser)
    }

    fn send_reply_with_blocking<F>(&mut self, route: Route, ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.buffer.push(route, ser)
    }

    fn send_reply_bytes_blocking(&mut self, route: Route, message: &[u8]) -> Result<(), SendError> {
        self.buffer.push_bytes(route, message)
    }

    fn max_message_len(&self) -> usize {
        self.buffer.longest_message()
    }
}

/// Passed to every server handler: who asked ([CallContext], [Context::call]) and where to send events to.
///
/// `O` is [EventOut] for servers generated with `use_async = true` and [BlockingEventOut] otherwise,
/// `M` is the medium type given with `ww_codegen!(.., medium = "path::to::Medium")`, `()` by default.
pub struct Context<'c, O, M = ()> {
    call: CallContext,
    medium: M,
    out: &'c mut O,
}

impl<'c, O, M: Copy> Context<'c, O, M> {
    /// Request `seq` from a peer the transport doesn't identify ([CallContext::new]).
    pub fn new(seq: u32, medium: M, out: &'c mut O) -> Self {
        Context {
            call: CallContext::new(seq),
            medium,
            out,
        }
    }

    /// A request described by `call`.
    pub fn with_call(call: CallContext, medium: M, out: &'c mut O) -> Self {
        Context { call, medium, out }
    }

    /// The request's priority, [Priority::NORMAL] unless set.
    pub fn with_priority(mut self, priority: Priority) -> Self {
        self.call.priority = priority;
        self
    }

    /// Who asked and under which terms (SRV-48): peer, trace, deadline, connection, `seq` and priority.
    pub fn call(&self) -> &CallContext {
        &self.call
    }

    /// Sequence number of the request being served, 0 if the client does not expect a reply.
    pub fn seq(&self) -> u32 {
        self.call.seq
    }

    /// Priority of the request being served (CLT-50): a deferred reply to it inherits it through
    /// [Context::reply_to].
    pub fn priority(&self) -> Priority {
        self.call.priority
    }

    /// Medium the request came from (USB, CAN, ...), as passed to the server's `process_request_bytes`.
    pub fn medium(&self) -> M {
        self.medium
    }

    /// Where to send a deferred reply to, None if the client does not expect a reply.
    pub fn reply_to(&self) -> Option<ReplyTo<M>> {
        self.call.is_reply_expected().then_some(ReplyTo {
            medium: self.medium,
            seq: self.call.seq,
            priority: self.call.priority,
            connection: self.call.connection,
        })
    }

    pub fn out(&mut self) -> &mut O {
        self.out
    }
}

impl<O: EventOut, M> EventOut for Context<'_, O, M> {
    fn send_with<F>(&mut self, ser: F) -> impl Future<Output = Result<(), SendError>>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.out.send_with(ser)
    }

    fn send_reply_with<F>(
        &mut self,
        route: Route,
        ser: F,
    ) -> impl Future<Output = Result<(), SendError>>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.out.send_reply_with(route, ser)
    }

    fn send_reply_bytes(
        &mut self,
        route: Route,
        message: &[u8],
    ) -> impl Future<Output = Result<(), SendError>> {
        self.out.send_reply_bytes(route, message)
    }

    fn max_message_len(&self) -> usize {
        self.out.max_message_len()
    }

    fn is_gone(&self, connection: ConnectionId) -> bool {
        self.out.is_gone(connection)
    }
}

impl<O: BlockingEventOut, M> BlockingEventOut for Context<'_, O, M> {
    fn send_with_blocking<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.out.send_with_blocking(ser)
    }

    fn send_reply_with_blocking<F>(&mut self, route: Route, ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.out.send_reply_with_blocking(route, ser)
    }

    fn send_reply_bytes_blocking(&mut self, route: Route, message: &[u8]) -> Result<(), SendError> {
        self.out.send_reply_bytes_blocking(route, message)
    }

    fn max_message_len(&self) -> usize {
        self.out.max_message_len()
    }

    fn is_gone(&self, connection: ConnectionId) -> bool {
        self.out.is_gone(connection)
    }
}

/// Request to answer later, from [Context::reply_to]. Pass it to a generated `<method>_send_return` through the
/// server of `medium`: the reply goes to `seq` on the request's `connection` (TR-28) and inherits its `priority` (an
/// urgent one is flushed at once, SRV-42).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ReplyTo<M = ()> {
    pub medium: M,
    pub seq: u32,
    pub priority: Priority,
    pub connection: ConnectionId,
}

impl<M> ReplyTo<M> {
    /// How the reply goes out: [Route::reply] of the request's priority and connection.
    pub const fn route(&self) -> Route {
        Route::reply(self.priority, self.connection)
    }
}

#[cfg(test)]
mod tests {
    use core::pin::pin;
    use std::cell::RefCell as StdRefCell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context as TaskContext, Wake, Waker};

    use super::*;

    #[derive(Default)]
    struct Sent(Vec<(Vec<u8>, Priority)>);

    impl BlockingMessageSink for Sent {
        fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
            let (message, priority) = (event.bytes(), event.priority());
            self.0.push((message.to_vec(), priority));
            Ok(())
        }
    }

    /// Replies built outside of the scratch buffer aren't limited by it (CLT-55).
    #[test]
    fn reply_bytes_reach_the_sink_as_they_are() {
        let mut scratch = [0u8; 4];
        let mut out = EventWriter::new(Sent::default(), &mut scratch);
        let long = [7u8; 100];
        out.send_reply_bytes_blocking(Route::reply(Priority::NORMAL, ConnectionId(1)), &long)
            .unwrap();
        assert_eq!(out.sink.0, [(long.to_vec(), Priority::NORMAL)]);
    }

    /// The same through a buffer with a blocking sink: the dispatcher's `EventQueue` of a blocking server (SRV-66).
    #[test]
    fn reply_bytes_reach_a_blocking_sink_as_they_are() {
        let mut buf = [0u8; 4];
        let mut sink = Sent::default();
        let buffer = EventBuffer::with_blocking_sink(&mut buf, &mut sink);
        let long = [7u8; 100];
        buffer
            .queue()
            .send_reply_bytes_blocking(Route::reply(Priority::NORMAL, ConnectionId(1)), &long)
            .unwrap();
        assert!(buffer.is_empty(), "sent at once");
        assert_eq!(sink.0, [(long.to_vec(), Priority::NORMAL)]);
    }

    #[test]
    fn in_band_reply_bytes_copied_through_the_buffer() {
        let mut buf = [0u8; 16];
        let buffer = EventBuffer::<NoopRawMutex>::in_band(&mut buf);
        let mut queue = buffer.queue();
        queue
            .send_reply_bytes_blocking(Route::reply(Priority::NORMAL, ConnectionId(1)), &[1, 2, 3])
            .unwrap();
        assert_eq!(
            queue.send_reply_bytes_blocking(
                Route::reply(Priority::NORMAL, ConnectionId(1)),
                &[0; 16]
            ),
            Err(too_long())
        );
        assert_eq!(collect(&buffer), [(vec![1u8, 2, 3], Priority::NORMAL)]);
        assert_eq!(
            buffer.queued_bytes(),
            QUEUE_HEADER_LEN + 3,
            "behind its header"
        );
    }

    /// The first message may take the whole buffer, as an [EventWriter]'s scratch allows (SRV-66).
    #[test]
    fn first_message_takes_the_whole_buffer() {
        let mut buf = [0u8; 8];
        let buffer = EventBuffer::<NoopRawMutex>::new(&mut buf);
        let mut queue = buffer.queue();
        queue.send_with_blocking(|b| copy_into(&[9; 8], b)).unwrap();
        assert_eq!(
            queue.send_with_blocking(|b| copy_into(&[1], b)),
            Err(too_long()),
            "nothing left"
        );
        assert_eq!(buffer.dropped(), 1);
        assert_eq!(collect(&buffer), [(vec![9u8; 8], Priority::NORMAL)]);
    }

    /// A reply longer than the buffer goes to the overflow, in order with what follows it (CLT-55, SRV-66).
    #[test]
    fn long_reply_bytes_overflow_in_order() {
        let mut buf = [0u8; 8];
        let buffer = EventBuffer::<NoopRawMutex>::new(&mut buf);
        let mut queue = buffer.queue();
        queue.send_event_blocking(&1u8).unwrap();
        queue
            .send_reply_bytes_blocking(Route::reply(Priority::URGENT, ConnectionId(1)), &[2; 100])
            .unwrap();
        queue.send_with_blocking(|b| copy_into(&[3], b)).unwrap();
        let mut sink = Log::default();
        assert_eq!(buffer.drain_blocking(&mut sink), 0);
        assert_eq!(
            sink.0,
            [
                (vec![1], Priority::NORMAL),
                (vec![2; 100], Priority::URGENT),
                (vec![3], Priority::NORMAL)
            ]
        );
        assert!(buffer.is_empty());
    }

    /// A message over the link's limit is refused when it is sent, so that a handler can still answer with an error,
    /// instead of later in a drain (CLT-55, SRV-66).
    #[test]
    fn message_over_the_limit_refused_when_sent() {
        let mut buf = [0u8; 8];
        let buffer = EventBuffer::<NoopRawMutex>::new(&mut buf).max_message_len(6);
        let mut queue = buffer.queue();
        assert_eq!(
            queue.send_reply_bytes_blocking(
                Route::reply(Priority::NORMAL, ConnectionId(1)),
                &[2; 100]
            ),
            Err(SendError::Sink),
            "longer than the buffer"
        );
        assert_eq!(
            queue.send_with_blocking(|b| copy_into(&[3; 7], b)),
            Err(SendError::Sink),
            "fits the buffer"
        );
        queue.send_with_blocking(|b| copy_into(&[4; 6], b)).unwrap();
        assert_eq!((buffer.refused(), buffer.dropped()), (2, 0));
        assert_eq!(collect(&buffer), [(vec![4u8; 6], Priority::NORMAL)]);
    }

    /// An output names the longest event that it takes: what its buffer holds and its link carries.
    #[test]
    fn longest_event() {
        struct Link(usize);
        impl BlockingMessageSink for Link {
            fn send(&mut self, _event: SerializedEvent<'_>) -> Result<(), ()> {
                Ok(())
            }
            fn max_message_len(&self) -> usize {
                self.0
            }
        }
        for (link, longest) in [(6, 6), (100, 8)] {
            let mut scratch = [0u8; 8];
            let writer = EventWriter::new(Link(link), &mut scratch);
            assert_eq!(writer.max_message_len(), longest);
            let (mut buf, mut link) = ([0u8; 8], Link(link));
            let buffer = EventBuffer::with_blocking_sink(&mut buf, &mut link);
            let queue = buffer.queue();
            assert_eq!(BlockingEventOut::max_message_len(&queue), longest);
            for len in 1..=8 {
                let sent = buffer
                    .queue()
                    .send_with_blocking(|b| copy_into(&[1; 8][..len], b));
                assert!(sent.is_ok() || len > longest, "{len}");
            }
        }

        // what is queued already does not count: it leaves with the next drain
        let mut buf = [0u8; 20];
        let buffer = EventBuffer::<NoopRawMutex>::new(&mut buf).max_message_len(12);
        let mut queue = buffer.queue();
        queue
            .send_with_blocking(|b| copy_into(&[1; 10], b))
            .unwrap();
        assert_eq!(BlockingEventOut::max_message_len(&queue), 12);
        assert_eq!(in_band_capacity(20), 11);
        assert_eq!(in_band_capacity(5), 0);
    }

    /// What a sink was asked to send, with its priority.
    #[derive(Default)]
    struct Log(Vec<(Vec<u8>, Priority)>, Vec<Vec<u8>>);

    impl BlockingMessageSink for Log {
        fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
            let (message, priority) = (event.bytes(), event.priority());
            if self.1.iter().any(|r| r == message) {
                return Err(());
            }
            self.0.push((message.to_vec(), priority));
            Ok(())
        }
    }

    impl MessageSink for Log {
        async fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
            BlockingMessageSink::send(self, event)
        }
    }

    fn collect<M: RawMutex>(buffer: &EventBuffer<'_, M>) -> Vec<(Vec<u8>, Priority)> {
        let mut all = Vec::new();
        buffer.for_each(|e| all.push((e.bytes().to_vec(), e.priority())));
        all
    }

    fn fill<M: RawMutex>(queue: &mut EventQueue<'_, M>) {
        queue.send_event_blocking(&1u8).unwrap();
        queue
            .send_reply_bytes_blocking(Route::reply(Priority::URGENT, ConnectionId(1)), &[2])
            .unwrap();
        queue
            .send_reply_with_blocking(Route::reply(Priority::LOWEST, ConnectionId(1)), |b| {
                copy_into(&[3], b)
            })
            .unwrap();
        queue.send_with_blocking(|b| copy_into(&[4], b)).unwrap();
    }

    fn expected() -> Vec<(Vec<u8>, Priority)> {
        vec![
            (vec![1], Priority::NORMAL),
            (vec![2], Priority::URGENT),
            (vec![3], Priority::LOWEST),
            (vec![4], Priority::NORMAL),
        ]
    }

    /// A deferred reply sent from a sync handler keeps its request's priority through the queue, so the sink flushes
    /// an urgent one at once (SRV-42, SRV-66).
    #[test]
    fn drain_blocking_keeps_order_and_reply_priority() {
        let mut buf = [0u8; 64];
        let buffer = EventBuffer::<NoopRawMutex>::new(&mut buf);
        fill(&mut buffer.queue());
        let mut sink = Log::default();
        assert_eq!(buffer.drain_blocking(&mut sink), 0);
        assert_eq!(sink.0, expected());
        assert!(buffer.is_empty(), "drain empties the queue");
    }

    /// The async drain is the same, for `ww_device::Server` (SRV-66).
    #[test]
    fn drain_keeps_order_and_reply_priority() {
        let mut buf = [0u8; 64];
        let buffer = EventBuffer::<NoopRawMutex>::new(&mut buf);
        let mut queue = buffer.queue();
        let mut sink = Log::default();
        let refused = futures_lite::future::block_on(async {
            queue.send_event(&1u8).await.unwrap();
            queue
                .send_reply_bytes(Route::reply(Priority::URGENT, ConnectionId(1)), &[2])
                .await
                .unwrap();
            queue
                .send_reply_with(Route::reply(Priority::LOWEST, ConnectionId(1)), |b| {
                    copy_into(&[3], b)
                })
                .await
                .unwrap();
            queue.send_with(|b| copy_into(&[4], b)).await.unwrap();
            buffer.drain(&mut sink).await
        });
        assert_eq!(refused, 0);
        assert_eq!(sink.0, expected());
    }

    /// A message the sink refuses is counted, the rest still go out.
    #[test]
    fn drain_goes_on_past_a_refused_message() {
        let mut buf = [0u8; 64];
        let buffer = EventBuffer::<NoopRawMutex>::new(&mut buf);
        fill(&mut buffer.queue());
        let mut sink = Log(Vec::new(), vec![vec![1]]);
        assert_eq!(buffer.drain_blocking(&mut sink), 1);
        assert_eq!(buffer.refused(), 1);
        assert_eq!(sink.0, expected()[1..]);
    }

    /// A writer that claims more bytes than it had room for is refused, and nothing past the buffer is read.
    #[test]
    fn length_past_the_room_is_refused() {
        let mut buf = [0u8; 8];
        let buffer = EventBuffer::<NoopRawMutex>::new(&mut buf);
        assert_eq!(
            buffer.queue().send_with_blocking(|_| Ok(9)),
            Err(too_long())
        );
        assert!(buffer.is_empty());
        assert_eq!(buffer.dropped(), 1, "counted");
    }

    /// A sink slower than the handler: each send is `Pending` until something outside wakes it, as a USB endpoint
    /// that finishes a transfer later.
    struct SlowSink {
        log: Log,
        /// Polls left before the message in flight is taken.
        busy: u8,
        parked: Rc<StdRefCell<Option<Waker>>>,
    }

    impl SlowSink {
        fn poll_ready(&mut self, cx: &mut TaskContext<'_>) -> Poll<()> {
            if self.busy == 0 {
                self.busy = 2;
                return Poll::Ready(());
            }
            self.busy -= 1;
            *self.parked.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        }
    }

    impl MessageSink for SlowSink {
        async fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
            poll_fn(|cx| self.poll_ready(cx)).await;
            BlockingMessageSink::send(&mut self.log, event)
        }
    }

    #[derive(Default)]
    struct Flag(AtomicBool);

    impl Wake for Flag {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    /// Run `future` to the end. A `Pending` is only allowed when the future was woken already or left its waker
    /// with `parked`, which is woken then (the transfer completes): a `Pending` nobody will wake fails at once.
    fn run_checking_wakes<T>(
        future: impl Future<Output = T>,
        parked: &Rc<StdRefCell<Option<Waker>>>,
    ) -> T {
        let flag = Arc::new(Flag::default());
        let waker = Waker::from(flag.clone());
        let mut cx = TaskContext::from_waker(&waker);
        let mut future = pin!(future);
        for _ in 0..10_000 {
            if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
                return output;
            }
            if flag.0.swap(false, Ordering::SeqCst) {
                continue;
            }
            let parked = parked.borrow_mut().take();
            let parked =
                parked.expect("Pending without a waker anyone will wake: the task would hang");
            parked.wake();
            assert!(
                flag.0.swap(false, Ordering::SeqCst),
                "the parked waker is this task's"
            );
        }
        panic!("no progress after 10 000 polls");
    }

    /// A handler sends more events than the buffer holds to a sink slower than it, under [EventBuffer::serve]: every
    /// send waits for a drain, nothing is dropped or reordered, and no `Pending` is left without a wake (SRV-66).
    #[test]
    fn serve_drains_into_a_slow_sink_without_losing_a_wake() {
        // the urgent reply, then the sync handler's message behind its header
        let mut buf = [0u8; 2 + QUEUE_HEADER_LEN + 1];
        let buffer = EventBuffer::<NoopRawMutex>::new(&mut buf);
        let parked = Rc::new(StdRefCell::new(None));
        let mut sink = SlowSink {
            log: Log::default(),
            busy: 2,
            parked: parked.clone(),
        };
        let mut queue = buffer.queue();
        let dispatch = async {
            for i in 0..20u8 {
                queue.send_with(|b| copy_into(&[i; 6], b)).await.unwrap();
            }
            queue
                .send_reply_with(Route::reply(Priority::URGENT, ConnectionId(1)), |b| {
                    copy_into(&[20; 2], b)
                })
                .await
                .unwrap();
            // a sync handler of an async server: queued behind what is there, sent in order
            queue.send_with_blocking(|b| copy_into(&[21], b)).unwrap();
            queue
                .send_reply_bytes(Route::reply(Priority::LOWEST, ConnectionId(1)), &[22; 50])
                .await
                .unwrap();
            queue.send_with(|b| copy_into(&[23], b)).await.unwrap();
            "reply"
        };
        let output = run_checking_wakes(buffer.serve(pin!(dispatch), &mut sink), &parked);
        assert_eq!(output, "reply");
        let mut expected: Vec<_> = (0..20u8).map(|i| (vec![i; 6], Priority::NORMAL)).collect();
        expected.push((vec![20; 2], Priority::URGENT));
        expected.push((vec![21], Priority::NORMAL));
        expected.push((vec![22; 50], Priority::LOWEST));
        expected.push((vec![23], Priority::NORMAL));
        assert_eq!(sink.log.0, expected);
        assert_eq!(buffer.dropped(), 0);
        assert!(buffer.is_empty());
    }

    /// A server's future holding a queue with a [CriticalSectionRawMutex] stays `Send`: a device on a multi-threaded
    /// runtime, a task of an embassy `SendSpawner`. It sends through the critical section of `critical-section/std`.
    #[test]
    fn serve_future_is_send() {
        fn send<T: Send>(_: &T) {}
        let mut buf = [0u8; 8];
        let buffer = EventBuffer::<CriticalSectionRawMutex>::new(&mut buf);
        let mut queue = buffer.queue();
        let mut sink = Log::default();
        let dispatch = pin!(async { queue.send_with(|b| copy_into(&[1], b)).await });
        let serve = buffer.serve(dispatch, &mut sink);
        send(&serve);
        let sent = futures_lite::future::block_on(serve);
        assert!(sent.is_ok(), "the event went to the sink");
        assert_eq!(sink.0, [(vec![1], Priority::NORMAL)]);
    }

    /// Outside of `serve` a send never waits: one that doesn't fit fails at once.
    #[test]
    fn send_outside_serve_never_waits() {
        let mut buf = [0u8; 8];
        let buffer = EventBuffer::<NoopRawMutex>::new(&mut buf);
        let mut queue = buffer.queue();
        let parked = Rc::new(StdRefCell::new(None));
        let second = run_checking_wakes(
            async {
                queue.send_with(|b| copy_into(&[1; 6], b)).await.unwrap();
                queue.send_with(|b| copy_into(&[2; 6], b)).await
            },
            &parked,
        );
        assert_eq!(second, Err(too_long()));
        assert_eq!(collect(&buffer), [(vec![1u8; 6], Priority::NORMAL)]);
    }

    /// A reply keeps its connection in the queue, an event goes to every connection (TR-28).
    #[test]
    fn queued_replies_keep_their_connection() {
        let mut buf = [0u8; 64];
        let buffer = EventBuffer::<NoopRawMutex>::in_band(&mut buf);
        let mut queue = buffer.queue();
        let reply = Route::reply(Priority::URGENT, ConnectionId(7));
        queue.send_reply_bytes_blocking(reply, &[1]).expect("fits");
        queue
            .send_with_blocking(|b| copy_into(&[2], b))
            .expect("fits");
        let mut routes = Vec::new();
        buffer.for_each(|e| routes.push((e.bytes().to_vec(), e.route())));
        assert_eq!(routes, [(vec![1u8], reply), (vec![2u8], Route::EVENT)]);
    }
}
