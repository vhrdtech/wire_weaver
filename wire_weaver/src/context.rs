//! Request context passed to every server handler, and the means to send events (stream updates, property
//! change notifications, deferred replies) from handlers and from the rest of the event loop.

use core::future::Future;

use shrink_wrap::prelude::{BufWriter, SerializeShrinkWrap, ShrinkWrapError};

use crate::{CallContext, Priority};

/// Sends serialized messages (`ww_client_server::Event`s) out, e.g., into a framer of a link.
pub trait MessageSink {
    fn send(&mut self, message: &[u8]) -> impl Future<Output = Result<(), ()>>;

    /// Send a deferred reply (generated `<method>_send_return`) to a request of `priority`: a sink that accumulates
    /// messages into frames flushes an urgent one ([Priority::is_urgent]) at once (SRV-42). Same as
    /// [send](Self::send) by default.
    fn send_reply(
        &mut self,
        message: &[u8],
        priority: Priority,
    ) -> impl Future<Output = Result<(), ()>> {
        _ = priority;
        self.send(message)
    }
}

/// Same as [MessageSink], for code without async (`use_async = false` servers, blocking event loops).
pub trait BlockingMessageSink {
    // same as MessageSink: the sink logs why it failed, callers only need to know that it did
    #[allow(
        clippy::result_unit_err,
        reason = "the only failure is that the message does not fit, there is nothing to add"
    )]
    fn send(&mut self, message: &[u8]) -> Result<(), ()>;

    /// Same as [MessageSink::send_reply]: send a deferred reply, an urgent one flushed at once.
    #[allow(
        clippy::result_unit_err,
        reason = "the only failure is that the message does not fit, there is nothing to add"
    )]
    fn send_reply(&mut self, message: &[u8], priority: Priority) -> Result<(), ()> {
        _ = priority;
        self.send(message)
    }
}

impl<S: MessageSink + ?Sized> MessageSink for &mut S {
    fn send(&mut self, message: &[u8]) -> impl Future<Output = Result<(), ()>> {
        (**self).send(message)
    }

    fn send_reply(
        &mut self,
        message: &[u8],
        priority: Priority,
    ) -> impl Future<Output = Result<(), ()>> {
        (**self).send_reply(message, priority)
    }
}

impl<S: BlockingMessageSink + ?Sized> BlockingMessageSink for &mut S {
    fn send(&mut self, message: &[u8]) -> Result<(), ()> {
        (**self).send(message)
    }

    fn send_reply(&mut self, message: &[u8], priority: Priority) -> Result<(), ()> {
        (**self).send_reply(message, priority)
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
    /// serialized event, which must start at the beginning of the buffer it is given.
    fn send_with<F>(&mut self, ser: F) -> impl Future<Output = Result<(), SendError>>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>;

    /// Serialize and send a whole event (usually `ww_client_server::Event`).
    fn send_event<T: SerializeShrinkWrap>(
        &mut self,
        event: &T,
    ) -> impl Future<Output = Result<(), SendError>> {
        self.send_with(|scratch| ser_into(event, scratch))
    }

    /// [send_with](Self::send_with) for a deferred reply (generated `<method>_send_return`) to a request of
    /// `priority`, see [MessageSink::send_reply]. Same as [send_with](Self::send_with) by default.
    fn send_reply_with<F>(
        &mut self,
        priority: Priority,
        ser: F,
    ) -> impl Future<Output = Result<(), SendError>>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        _ = priority;
        self.send_with(ser)
    }

    /// Send a serialized reply to a request of `priority` as is: one built outside of the scratch buffer, as the
    /// long replies of a `no_alloc = false` server are (CLT-55), reaches the sink without being copied. By default
    /// it is copied through [send_reply_with](Self::send_reply_with), and fails with [SendError::Serialize] when
    /// longer than the scratch buffer.
    fn send_reply_bytes(
        &mut self,
        priority: Priority,
        message: &[u8],
    ) -> impl Future<Output = Result<(), SendError>> {
        self.send_reply_with(priority, |scratch| copy_into(message, scratch))
    }
}

/// Same as [EventOut], for code without async (`use_async = false` servers, blocking event loops).
/// Generated `stream_data_ser()` methods are `<name>_send_blocking`.
pub trait BlockingEventOut {
    /// Serialize an event with `ser` into a scratch buffer and send it. `ser` returns the length of the
    /// serialized event, which must start at the beginning of the buffer it is given.
    fn send_with_blocking<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>;

    /// Serialize and send a whole event (usually `ww_client_server::Event`).
    fn send_event_blocking<T: SerializeShrinkWrap>(&mut self, event: &T) -> Result<(), SendError> {
        self.send_with_blocking(|scratch| ser_into(event, scratch))
    }

    /// [send_with_blocking](Self::send_with_blocking) for a deferred reply (generated
    /// `<method>_send_return_blocking`) to a request of `priority`, see [BlockingMessageSink::send_reply]. Same as
    /// [send_with_blocking](Self::send_with_blocking) by default.
    fn send_reply_with_blocking<F>(&mut self, priority: Priority, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        _ = priority;
        self.send_with_blocking(ser)
    }

    /// Same as [EventOut::send_reply_bytes].
    fn send_reply_bytes_blocking(
        &mut self,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), SendError> {
        self.send_reply_with_blocking(priority, |scratch| copy_into(message, scratch))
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
    pub scratch: &'s mut [u8],
}

impl<'s, S> EventWriter<'s, S> {
    pub fn new(sink: S, scratch: &'s mut [u8]) -> Self {
        EventWriter { sink, scratch }
    }
}

impl<S: MessageSink> EventOut for EventWriter<'_, S> {
    async fn send_with<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let len = ser(self.scratch)?;
        self.sink
            .send(&self.scratch[..len])
            .await
            .map_err(|_| SendError::Sink)
    }

    async fn send_reply_with<F>(&mut self, priority: Priority, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let len = ser(self.scratch)?;
        self.sink
            .send_reply(&self.scratch[..len], priority)
            .await
            .map_err(|_| SendError::Sink)
    }

    async fn send_reply_bytes(
        &mut self,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), SendError> {
        self.sink
            .send_reply(message, priority)
            .await
            .map_err(|_| SendError::Sink)
    }
}

impl<S: BlockingMessageSink> BlockingEventOut for EventWriter<'_, S> {
    fn send_with_blocking<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let len = ser(self.scratch)?;
        self.sink
            .send(&self.scratch[..len])
            .map_err(|_| SendError::Sink)
    }

    fn send_reply_with_blocking<F>(&mut self, priority: Priority, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let len = ser(self.scratch)?;
        self.sink
            .send_reply(&self.scratch[..len], priority)
            .map_err(|_| SendError::Sink)
    }

    fn send_reply_bytes_blocking(
        &mut self,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), SendError> {
        self.sink
            .send_reply(message, priority)
            .map_err(|_| SendError::Sink)
    }
}

/// Bytes in front of each message of an [EventQueue]: its length (`u32`, little-endian) and its kind
/// ([QUEUE_PLAIN_EVENT], or a reply's priority level).
const QUEUE_HEADER_LEN: usize = 5;
/// The kind byte of a message sent with [EventOut::send_with], not as a reply.
const QUEUE_PLAIN_EVENT: u8 = 0xFF;

/// Events serialized one after another into one buffer, sent later by [drain](Self::drain) in order.
///
/// `ww_device`'s servers pass one to the backend for each request ([crate::WireWeaverAsyncApiBackend::process_bytes])
/// and drain it into the medium's sink after the dispatcher returns: the dispatcher sees this one type for every
/// medium, so a firmware with several media compiles it once (SRV-66). A deferred reply keeps its request's
/// priority, so an urgent one is still flushed at once (SRV-42). Sends never wait: one that doesn't fit what is left
/// of the buffer fails with [SendError::Serialize].
pub struct EventQueue<'b> {
    buf: &'b mut [u8],
    len: usize,
    dropped: u32,
}

/// One message of an [EventQueue].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct QueuedEvent<'q> {
    /// The serialized `ww_client_server::Event`.
    pub bytes: &'q [u8],
    /// The priority of the request it answers, for a reply sent with [EventOut::send_reply_with] and the like;
    /// `None` for a plain event.
    pub reply: Option<Priority>,
}

impl<'b> EventQueue<'b> {
    pub fn new(buf: &'b mut [u8]) -> Self {
        EventQueue {
            buf,
            len: 0,
            dropped: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Bytes the queued events take at the start of the buffer, headers included: what
    /// [first_entry](Self::first_entry) reads.
    pub fn queued_bytes(&self) -> usize {
        self.len
    }

    /// The longest message that still fits.
    pub fn room(&self) -> usize {
        self.buf
            .len()
            .saturating_sub(self.len)
            .saturating_sub(QUEUE_HEADER_LEN)
    }

    /// Messages refused since [new](Self::new) because they didn't fit.
    pub fn dropped(&self) -> u32 {
        self.dropped
    }

    /// The first event of `bytes`, the start of a buffer an [EventQueue] wrote ([queued_bytes](Self::queued_bytes)
    /// of it), and the rest after it; `None` at the end, or when `bytes` ends inside an event.
    pub fn first_entry(bytes: &[u8]) -> Option<(QueuedEvent<'_>, &[u8])> {
        let (header, tail) = bytes.split_first_chunk::<QUEUE_HEADER_LEN>()?;
        let [l0, l1, l2, l3, kind] = *header;
        let len = usize::try_from(u32::from_le_bytes([l0, l1, l2, l3])).ok()?;
        let (bytes, tail) = tail.split_at_checked(len)?;
        let reply = (kind != QUEUE_PLAIN_EVENT).then(|| Priority::saturating(kind));
        Some((QueuedEvent { bytes, reply }, tail))
    }

    /// Queued events with their kind, in order.
    pub fn entries(&self) -> impl Iterator<Item = QueuedEvent<'_>> {
        let mut rest = &self.buf[..self.len];
        core::iter::from_fn(move || {
            let (event, tail) = Self::first_entry(rest)?;
            rest = tail;
            Some(event)
        })
    }

    /// Queued events, in order.
    pub fn iter(&self) -> impl Iterator<Item = &[u8]> {
        self.entries().map(|e| e.bytes)
    }

    /// Send the queued events to `sink` in order, replies with [MessageSink::send_reply], and empty the queue. Goes
    /// on past a message the sink refuses (the sink logs why); returns how many it refused.
    pub async fn drain(&mut self, sink: &mut impl MessageSink) -> u32 {
        let mut refused = 0u32;
        for e in self.entries() {
            let sent = match e.reply {
                None => sink.send(e.bytes).await,
                Some(priority) => sink.send_reply(e.bytes, priority).await,
            };
            refused = refused.saturating_add(u32::from(sent.is_err()));
        }
        self.len = 0;
        refused
    }

    /// Same as [drain](Self::drain), into a [BlockingMessageSink].
    pub fn drain_blocking(&mut self, sink: &mut impl BlockingMessageSink) -> u32 {
        let mut refused = 0u32;
        for e in self.entries() {
            let sent = match e.reply {
                None => sink.send(e.bytes),
                Some(priority) => sink.send_reply(e.bytes, priority),
            };
            refused = refused.saturating_add(u32::from(sent.is_err()));
        }
        self.len = 0;
        refused
    }

    /// Serialize a message with `ser` behind its header: `kind` is [QUEUE_PLAIN_EVENT] or a reply's priority level.
    fn push<F>(&mut self, kind: u8, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let free = self.buf.get_mut(self.len..).unwrap_or_default();
        let Some((header, free)) = free.split_first_chunk_mut::<QUEUE_HEADER_LEN>() else {
            self.dropped = self.dropped.saturating_add(1);
            return Err(SendError::Serialize(
                ShrinkWrapError::OutOfBoundsWriteRawSlice,
            ));
        };
        let room = free.len();
        let message_len = ser(free).inspect_err(|_| {
            self.dropped = self.dropped.saturating_add(1);
        })?;
        // a length past the room the writer had is a broken writer: refused, never read past
        let Some(len) = u32::try_from(message_len)
            .ok()
            .filter(|_| message_len <= room)
        else {
            self.dropped = self.dropped.saturating_add(1);
            return Err(SendError::Serialize(
                ShrinkWrapError::OutOfBoundsWriteRawSlice,
            ));
        };
        let [l0, l1, l2, l3] = len.to_le_bytes();
        *header = [l0, l1, l2, l3, kind];
        self.len += QUEUE_HEADER_LEN + message_len;
        Ok(())
    }
}

impl EventOut for EventQueue<'_> {
    async fn send_with<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.push(QUEUE_PLAIN_EVENT, ser)
    }

    async fn send_reply_with<F>(&mut self, priority: Priority, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.push(priority.level(), ser)
    }
}

impl BlockingEventOut for EventQueue<'_> {
    fn send_with_blocking<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.push(QUEUE_PLAIN_EVENT, ser)
    }

    fn send_reply_with_blocking<F>(&mut self, priority: Priority, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.push(priority.level(), ser)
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
        })
    }

    pub fn out(&mut self) -> &mut O {
        self.out
    }
}

impl<O: EventOut, M> EventOut for Context<'_, O, M> {
    fn send_with<F>(&mut self, ser: F) -> impl Future<Output = Result<(), SendError>>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.out.send_with(ser)
    }

    fn send_reply_with<F>(
        &mut self,
        priority: Priority,
        ser: F,
    ) -> impl Future<Output = Result<(), SendError>>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.out.send_reply_with(priority, ser)
    }

    fn send_reply_bytes(
        &mut self,
        priority: Priority,
        message: &[u8],
    ) -> impl Future<Output = Result<(), SendError>> {
        self.out.send_reply_bytes(priority, message)
    }
}

impl<O: BlockingEventOut, M> BlockingEventOut for Context<'_, O, M> {
    fn send_with_blocking<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.out.send_with_blocking(ser)
    }

    fn send_reply_with_blocking<F>(&mut self, priority: Priority, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.out.send_reply_with_blocking(priority, ser)
    }

    fn send_reply_bytes_blocking(
        &mut self,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), SendError> {
        self.out.send_reply_bytes_blocking(priority, message)
    }
}

/// Request to answer later, from [Context::reply_to]. Pass it to a generated `<method>_send_return` through the
/// server of `medium`: the reply goes to `seq` and inherits the request's `priority` (an urgent one is flushed at
/// once, SRV-42).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ReplyTo<M = ()> {
    pub medium: M,
    pub seq: u32,
    pub priority: Priority,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Sent(Vec<(Vec<u8>, Priority)>);

    impl BlockingMessageSink for Sent {
        fn send(&mut self, _message: &[u8]) -> Result<(), ()> {
            unreachable!("replies go through send_reply")
        }

        fn send_reply(&mut self, message: &[u8], priority: Priority) -> Result<(), ()> {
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
        out.send_reply_bytes_blocking(Priority::NORMAL, &long)
            .unwrap();
        assert_eq!(out.sink.0, [(long.to_vec(), Priority::NORMAL)]);
    }

    #[test]
    fn reply_bytes_copied_through_scratch_by_default() {
        let mut buf = [0u8; 16];
        let mut queue = EventQueue::new(&mut buf);
        queue
            .send_reply_bytes_blocking(Priority::NORMAL, &[1, 2, 3])
            .unwrap();
        assert_eq!(
            queue.send_reply_bytes_blocking(Priority::NORMAL, &[0; 16]),
            Err(SendError::Serialize(
                ShrinkWrapError::OutOfBoundsWriteRawSlice
            ))
        );
        assert_eq!(queue.iter().collect::<Vec<_>>(), [&[1u8, 2, 3][..]]);
    }

    /// What a sink was asked to send, `None` for a plain event.
    #[derive(Default)]
    struct Log(Vec<(Vec<u8>, Option<Priority>)>, Vec<Vec<u8>>);

    impl BlockingMessageSink for Log {
        fn send(&mut self, message: &[u8]) -> Result<(), ()> {
            if self.1.iter().any(|r| r == message) {
                return Err(());
            }
            self.0.push((message.to_vec(), None));
            Ok(())
        }

        fn send_reply(&mut self, message: &[u8], priority: Priority) -> Result<(), ()> {
            self.0.push((message.to_vec(), Some(priority)));
            Ok(())
        }
    }

    impl MessageSink for Log {
        async fn send(&mut self, message: &[u8]) -> Result<(), ()> {
            BlockingMessageSink::send(self, message)
        }

        async fn send_reply(&mut self, message: &[u8], priority: Priority) -> Result<(), ()> {
            BlockingMessageSink::send_reply(self, message, priority)
        }
    }

    fn fill(queue: &mut EventQueue<'_>) {
        queue.send_event_blocking(&1u8).unwrap();
        queue
            .send_reply_bytes_blocking(Priority::URGENT, &[2])
            .unwrap();
        queue
            .send_reply_with_blocking(Priority::LOWEST, |b| copy_into(&[3], b))
            .unwrap();
        queue.send_with_blocking(|b| copy_into(&[4], b)).unwrap();
    }

    fn expected() -> Vec<(Vec<u8>, Option<Priority>)> {
        vec![
            (vec![1], None),
            (vec![2], Some(Priority::URGENT)),
            (vec![3], Some(Priority::LOWEST)),
            (vec![4], None),
        ]
    }

    /// A deferred reply sent from a sync handler keeps its request's priority through the queue, so the sink flushes
    /// an urgent one at once (SRV-42, SRV-66).
    #[test]
    fn drain_blocking_keeps_order_and_reply_priority() {
        let mut buf = [0u8; 64];
        let mut queue = EventQueue::new(&mut buf);
        fill(&mut queue);
        let mut sink = Log::default();
        assert_eq!(queue.drain_blocking(&mut sink), 0);
        assert_eq!(sink.0, expected());
        assert!(queue.is_empty(), "drain empties the queue");
    }

    /// The async drain is the same, for `ww_device::Server` (SRV-66).
    #[test]
    fn drain_keeps_order_and_reply_priority() {
        let mut buf = [0u8; 64];
        let mut queue = EventQueue::new(&mut buf);
        let mut sink = Log::default();
        let refused = futures_lite::future::block_on(async {
            queue.send_event(&1u8).await.unwrap();
            queue
                .send_reply_bytes(Priority::URGENT, &[2])
                .await
                .unwrap();
            queue
                .send_reply_with(Priority::LOWEST, |b| copy_into(&[3], b))
                .await
                .unwrap();
            queue.send_with(|b| copy_into(&[4], b)).await.unwrap();
            queue.drain(&mut sink).await
        });
        assert_eq!(refused, 0);
        assert_eq!(sink.0, expected());
    }

    /// A message the sink refuses is counted, the rest still go out.
    #[test]
    fn drain_goes_on_past_a_refused_message() {
        let mut buf = [0u8; 64];
        let mut queue = EventQueue::new(&mut buf);
        fill(&mut queue);
        let mut sink = Log(Vec::new(), vec![vec![1]]);
        assert_eq!(queue.drain_blocking(&mut sink), 1);
        assert_eq!(sink.0, expected()[1..]);
    }

    /// A writer that claims more bytes than it had room for is refused, and nothing past the buffer is read.
    #[test]
    fn length_past_the_room_is_refused() {
        let mut buf = [0u8; 8];
        let mut queue = EventQueue::new(&mut buf);
        assert_eq!(
            queue.send_with_blocking(|_| Ok(4)),
            Err(SendError::Serialize(
                ShrinkWrapError::OutOfBoundsWriteRawSlice
            ))
        );
        assert!(queue.is_empty());
        assert_eq!(queue.dropped(), 1, "counted");
    }
}
