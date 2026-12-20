//! Glue for devices without an async runtime (bare-metal super-loop, RTIC, interrupt driven USB stacks).
//!
//! Received packets are pushed in with [Server::on_packet] (e.g., from a USB interrupt or a polling
//! loop; [Server::on_frame] with the head bits a CAN identifier carries), time is advanced with [Server::poll], and frames go out through a blocking [PacketSink].
//! Uses the same [DeviceLink] core as the async [Server](crate::Server), only the IO differs.
//!
//! ```ignore
//! loop {
//!     let now = Instant::from_micros(timer.now_us());
//!     if let Some(packet) = usb.poll_out_packet() {
//!         server.on_packet(now, packet, &mut state);
//!     }
//!     server.poll(now);
//!     if let Some(chunk) = uart.try_read() {
//!         _ = stream_data_ser().uart_rx_send_blocking(&chunk, &mut server.sink(now));
//!     }
//!     // sleep until the next interrupt or server.poll_timeout()
//! }
//! ```

use wire_weaver::{
    BlockingMessageSink, CallContext, EventBuffer, EventWriter, Priority, SerializedEvent,
    WireWeaverApiBackend,
};
use ww_link::{CONTROL_PRIORITY, OutOfBand};

use crate::fmt::{error, warn};
use crate::link::{DeviceLink, LinkConfig, LinkEvent, Received, SendError, Transmit};
use crate::time::Instant;
#[cfg(feature = "timed")]
use crate::timed::Timed;
use crate::timed::{Next, NoTimed, TimedRequests};
use crate::transport::{FrameMeta, RxFramer, TxFramer};

/// Blocking packet (frame) level sink, e.g., USB IN endpoint.
pub trait PacketSink {
    type Error;
    /// How messages are packed into this medium's packets, also for the received ones (e.g., `UsbFraming` from
    /// [ww_link]).
    type Framing: ww_link::Framing;

    /// Whether [write_frame](Self::write_frame) uses [FrameMeta::priority], see
    /// [transport::PacketSink::USES_PRIORITY](crate::transport::PacketSink::USES_PRIORITY).
    const USES_PRIORITY: bool = false;

    /// Write one packet, blocking until it is accepted. Should fail eventually if the other side
    /// does not read, so that the device notices a host that is gone without disconnecting.
    fn write_packet(&mut self, packet: &[u8]) -> Result<(), Self::Error>;

    /// Write one frame of the framer with what goes beside its bytes, in the medium's metadata (a CAN identifier).
    /// [write_packet](Self::write_packet) by default, for media without any.
    fn write_frame(
        &mut self,
        frame: &[u8],
        meta: FrameMeta<OutOfBand<Self::Framing>>,
    ) -> Result<(), Self::Error> {
        let _ = meta;
        self.write_packet(frame)
    }
}

/// Blocking device server, see the [module docs](self). Same as the async [Server](crate::Server), several media
/// are served by one server per medium, each tagged with [with_medium](Self::with_medium).
pub struct Server<'a, P: PacketSink, M = (), Q = NoTimed> {
    link: DeviceLink<'a>,
    tx: TxFramer<'a, P::Framing>,
    /// The priority of the frame being filled, for a sink that [uses it](PacketSink::USES_PRIORITY).
    tx_priority: Priority,
    sink: P,
    rx: RxFramer<'a, P::Framing>,
    scratch: &'a mut [u8],
    event_scratch: &'a mut [u8],
    medium: M,
    timed: Q,
}

impl<'a, P: PacketSink> Server<'a, P> {
    /// * `tx_frame_buf` must be exactly the maximum packet size.
    /// * `rx_assembly_buf` must hold one maximum message plus one maximum packet, the rest is
    ///   reported to the host as the maximum message length. Use
    ///   [RxBuffer::assembly_buf](crate::RxBuffer::assembly_buf)`(tx_frame_buf.len())` to get exactly
    ///   the desired maximum message length.
    /// * `scratch` is used to serialize replies.
    /// * `event_scratch` is used to serialize events sent from handlers or through [Self::sink], each sent at once
    ///   (`wire_weaver::EventBuffer::with_blocking_sink`).
    pub fn new(
        config: LinkConfig<'a>,
        sink: P,
        tx_frame_buf: &'a mut [u8],
        rx_assembly_buf: &'a mut [u8],
        scratch: &'a mut [u8],
        event_scratch: &'a mut [u8],
    ) -> Self {
        let max_message_len = rx_assembly_buf.len().saturating_sub(tx_frame_buf.len());
        Server {
            link: DeviceLink::new(config, max_message_len),
            tx: TxFramer::<P::Framing>::new(tx_frame_buf),
            tx_priority: Priority::NORMAL,
            sink,
            rx: RxFramer::<P::Framing>::new(rx_assembly_buf),
            scratch,
            event_scratch,
            medium: (),
            timed: NoTimed,
        }
    }
}

impl<'a, P: PacketSink, M: Copy, Q: TimedRequests> Server<'a, P, M, Q> {
    /// Tag this server with a medium, it is passed to every handler in `wire_weaver::Context`.
    pub fn with_medium<M2: Copy>(self, medium: M2) -> Server<'a, P, M2, Q> {
        Server {
            link: self.link,
            tx: self.tx,
            tx_priority: self.tx_priority,
            sink: self.sink,
            rx: self.rx,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium,
            timed: self.timed,
        }
    }

    /// Takes requests that run at a shared time (API-66) into `queue`, a `static` of the firmware, and runs each when
    /// `shared` says its time came. Each link has its own queue. Without one such requests are refused.
    ///
    /// A request runs between two others, never inside a handler: one that takes long delays it.
    #[cfg(feature = "timed")]
    pub fn with_timed<F, const SLOTS: usize, const BYTES: usize>(
        self,
        queue: &'a mut ww_client_server::timed::AtQueue<SLOTS, BYTES>,
        shared: F,
    ) -> Server<'a, P, M, Timed<'a, F, SLOTS, BYTES>>
    where
        F: Fn() -> ww_client_server::timed::SharedTime,
    {
        Server {
            link: self.link,
            tx: self.tx,
            tx_priority: self.tx_priority,
            sink: self.sink,
            rx: self.rx,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: Timed::new(queue, shared),
        }
    }

    pub fn medium(&self) -> M {
        self.medium
    }

    pub fn link(&self) -> &DeviceLink<'a> {
        &self.link
    }

    pub fn is_up(&self) -> bool {
        self.link.is_up()
    }

    pub fn sink_mut(&mut self) -> &mut P {
        &mut self.sink
    }

    /// Medium became usable (e.g., USB configured by the host).
    pub fn on_transport_up(&mut self, now: Instant) {
        self.rx.reset();
        self.tx.reset();
        self.link.on_transport_up(now);
    }

    /// Medium went down.
    pub fn on_transport_down(&mut self) -> Option<LinkEvent> {
        self.link.on_transport_down();
        self.link_event()
    }

    /// Feed a received packet (frame), all messages it completes are processed right away.
    /// Returns a link state change, if any.
    pub fn on_packet<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        now: Instant,
        packet: &[u8],
        backend: &mut B,
    ) -> Option<LinkEvent> {
        self.on_frame(now, packet, Default::default(), backend)
    }

    /// Same as [on_packet](Self::on_packet), with the framer head's bits the frame carried out of band (in a CAN
    /// identifier, see [FrameMeta::out_of_band]).
    pub fn on_frame<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        now: Instant,
        packet: &[u8],
        out_of_band: OutOfBand<P::Framing>,
        backend: &mut B,
    ) -> Option<LinkEvent> {
        use ww_link::Framing;
        // every packet is checked for a hello before the framer sees it, see `FramedRx`
        if let Some(hello) = P::Framing::find_hello(packet) {
            self.rx.reset();
            return self.on_message(now, ww_link::Kind::Hello as u8, &hello.to_bytes(), backend);
        }
        if self.rx.stage_with((), out_of_band, packet).is_err() {
            // only possible if the host sent a message larger than advertised
            warn!("rx assembly buffer overflow, dropping partial message");
            self.rx.reset();
            _ = self.rx.stage_with((), out_of_band, packet);
        }
        let mut event = None;
        loop {
            self.rx.reassemble();
            let Some((kind, message)) = self.rx.message() else {
                break;
            };
            let mut ctx = Ctx {
                link: &mut self.link,
                tx: &mut self.tx,
                tx_priority: &mut self.tx_priority,
                sink: &mut self.sink,
                now,
            };
            let arrived = ctx.receive(kind, message, &mut self.timed, self.scratch);
            let scratch = Scratch {
                reply: self.scratch,
                event: self.event_scratch,
            };
            ctx.dispatch(arrived, &mut self.timed, backend, self.medium, scratch);
            event = self.finish(now).or(event);
        }
        event
    }

    /// Feed a whole message, for media that do not need [ww_framer] (the framer is not used then).
    pub fn on_message<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        now: Instant,
        kind: u8,
        message: &[u8],
        backend: &mut B,
    ) -> Option<LinkEvent> {
        let mut ctx = Ctx {
            link: &mut self.link,
            tx: &mut self.tx,
            tx_priority: &mut self.tx_priority,
            sink: &mut self.sink,
            now,
        };
        let arrived = ctx.receive(kind, message, &mut self.timed, self.scratch);
        let scratch = Scratch {
            reply: self.scratch,
            event: self.event_scratch,
        };
        ctx.dispatch(arrived, &mut self.timed, backend, self.medium, scratch);
        self.finish(now)
    }

    /// Advance timers: flush accumulated data, send pings, detect a silent host.
    /// Call at least at [Self::poll_timeout], calling more often is harmless.
    pub fn poll(&mut self, now: Instant) -> Option<LinkEvent> {
        self.link.handle_timeout(now);
        self.finish(now)
    }

    /// Runs the requests whose shared time came (API-66): call it next to [Self::poll], and at
    /// [Self::timed_timeout]. A server without [with_timed](Self::with_timed) has none.
    pub fn poll_timed<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        now: Instant,
        backend: &mut B,
    ) -> Option<LinkEvent> {
        // the dispatcher's frame only when it has work
        if self.timed.due() {
            let mut ctx = Ctx {
                link: &mut self.link,
                tx: &mut self.tx,
                tx_priority: &mut self.tx_priority,
                sink: &mut self.sink,
                now,
            };
            let scratch = Scratch {
                reply: self.scratch,
                event: self.event_scratch,
            };
            ctx.dispatch(None, &mut self.timed, backend, self.medium, scratch);
        }
        self.finish(now)
    }

    /// When [Self::poll_timed] needs to be called next, None while no request waits for its time.
    pub fn timed_timeout(&self) -> Option<Instant> {
        self.timed.wake()
    }

    /// Writes out what the link core wants to send, and follows its state.
    fn finish(&mut self, now: Instant) -> Option<LinkEvent> {
        let (mut ctx, scratch) = self.parts(now);
        ctx.drain_transmit(scratch);
        let event = self.link_event();
        self.timed.rearm(now);
        event
    }

    /// The link's state change, if any: what waits for its time came over the link before it, so it goes.
    fn link_event(&mut self) -> Option<LinkEvent> {
        let event = self.link.poll_event();
        if event.is_some() {
            self.timed.clear();
        }
        event
    }

    /// When [Self::poll] needs to be called next, None if only incoming packets matter.
    pub fn poll_timeout(&self) -> Option<Instant> {
        self.link.poll_timeout()
    }

    /// Send stream updates or deferred replies from outside of request handling, e.g., with generated
    /// `stream_data_ser().<name>_send_blocking(&value, &mut server.sink(now))`. Messages share frames within
    /// the accumulation window, a deferred reply (`<method>_send_return_blocking`) to an urgent request goes out at
    /// once (SRV-42); [Sink::flush] sends what was written so far now.
    pub fn sink(&mut self, now: Instant) -> EventWriter<'_, Sink<'_, 'a, P>> {
        EventWriter::new(
            Sink {
                ctx: Ctx {
                    link: &mut self.link,
                    tx: &mut self.tx,
                    tx_priority: &mut self.tx_priority,
                    sink: &mut self.sink,
                    now,
                },
            },
            self.event_scratch,
        )
    }

    /// Send a data message (serialized `ww_client_server::Event`).
    pub fn send(&mut self, now: Instant, message: &[u8]) -> Result<(), SendError> {
        self.parts(now).0.send_message(Priority::NORMAL, message)
    }

    /// Tell the host that the device is going away and send it out right away.
    pub fn disconnect(&mut self, now: Instant, reason: ww_link::DisconnectReason) {
        self.link.disconnect(reason);
        let (mut ctx, scratch) = self.parts(now);
        ctx.drain_transmit(scratch);
    }

    fn parts(&mut self, now: Instant) -> (Ctx<'_, 'a, P>, &mut [u8]) {
        (
            Ctx {
                link: &mut self.link,
                tx: &mut self.tx,
                tx_priority: &mut self.tx_priority,
                sink: &mut self.sink,
                now,
            },
            self.scratch,
        )
    }
}

/// Reply and event scratch buffers.
struct Scratch<'s> {
    reply: &'s mut [u8],
    event: &'s mut [u8],
}

/// Everything but the rx framer and scratch, so that a received message and scratch can be borrowed
/// at the same time.
struct Ctx<'s, 'a, P: PacketSink> {
    link: &'s mut DeviceLink<'a>,
    tx: &'s mut TxFramer<'a, P::Framing>,
    tx_priority: &'s mut Priority,
    sink: &'s mut P,
    now: Instant,
}

impl<'a, P: PacketSink> Ctx<'_, 'a, P> {
    /// Takes a message to the link, and returns the request in it that is to be served now: not one that waits for
    /// its time (API-66), which is answered here.
    fn receive<'m>(
        &mut self,
        kind: u8,
        message: &'m [u8],
        timed: &mut impl TimedRequests,
        scratch: &mut [u8],
    ) -> Option<&'m [u8]> {
        match self.link.handle_message(self.now, kind, message) {
            Some(Received::Data(request)) => {
                match timed.arrived(request, self.link.connection(), scratch) {
                    None => return Some(request),
                    // a request's answer from the queue goes out as its reply would (CLT-50)
                    Some(answer) => self.answer(crate::request_priority(request), answer),
                }
            }
            Some(Received::Loopback { repeat, seq, data }) => {
                for seq in crate::loopback_seqs(repeat, seq) {
                    let Some((kind, bytes)) = crate::loopback_reply(seq, data, scratch) else {
                        break;
                    };
                    if self.write_message(kind, Priority::NORMAL, bytes).is_err() {
                        break;
                    }
                    self.link.on_data_written(self.now);
                }
            }
            None => {}
        }
        None
    }

    /// Serves the request that `arrived`, then the ones whose shared time came. The one call of [Self::serve] lets
    /// it be inlined: the dispatcher's frame is then the only big one on the stack (API-66).
    fn dispatch<B: WireWeaverApiBackend, Q: TimedRequests>(
        &mut self,
        mut arrived: Option<&[u8]>,
        timed: &mut Q,
        backend: &mut B,
        medium: B::Medium,
        scratch: Scratch<'_>,
    ) {
        loop {
            let request = match arrived.take() {
                // without a queue nothing more: the one call of `serve` stays, not a loop around it
                Some(request) if !Q::QUEUES => {
                    return self.serve(request, backend, medium, scratch);
                }
                Some(request) => request,
                None if !self.link.is_up() => break,
                None => match timed.next(scratch.reply) {
                    None => break,
                    // the link's only session changed since: the queue was cleared then, so this is not reached
                    Some(Next::Answer(connection, _) | Next::Run(connection, _))
                        if connection != self.link.connection() =>
                    {
                        continue;
                    }
                    Some(Next::Answer(_, answer)) => {
                        self.answer(Priority::NORMAL, answer);
                        continue;
                    }
                    Some(Next::Run(_, request)) => request,
                },
            };
            let scratch = Scratch {
                reply: &mut *scratch.reply,
                event: &mut *scratch.event,
            };
            self.serve(request, backend, medium, scratch);
        }
    }

    /// Sends what answers a timed request without a handler, nothing when it is empty.
    fn answer(&mut self, priority: Priority, answer: &[u8]) {
        if !answer.is_empty() {
            _ = self.send_message(priority, answer);
            if priority.is_urgent() {
                self.link.flush_now();
            }
        }
    }

    /// Serve one request: the events the backend's handlers send, then the reply.
    fn serve<B: WireWeaverApiBackend>(
        &mut self,
        request: &[u8],
        backend: &mut B,
        medium: B::Medium,
        scratch: Scratch<'_>,
    ) {
        let Scratch {
            reply: scratch,
            event: event_scratch,
        } = scratch;
        let (request, scratch) = crate::into_mount(request, scratch, |request, buf| {
            backend.global_into_mount(request, buf)
        });
        let origin = CallContext::new(0).with_connection(self.link.connection());
        // the events the handlers send go out at once, then the reply
        let mut sink = Sink {
            ctx: self.reborrow(),
        };
        let events = EventBuffer::with_blocking_sink(event_scratch, &mut sink);
        let reply = backend.process_bytes(&origin, &mut events.queue(), medium, request, scratch);
        let refused = events.refused();
        if refused != 0 {
            warn!("{} events of a handler not sent", refused);
        }
        let reply = match reply {
            Ok(reply) => reply,
            Err(e) => {
                error!("process_bytes failed: {:?}", e);
                let Some(reply) = crate::generic_error_reply(request, scratch) else {
                    return;
                };
                reply
            }
        };
        let priority = crate::request_priority(request);
        if !reply.is_empty() {
            let len = reply.len();
            if let Err(SendError::TooBig) = self.send_message(priority, reply) {
                warn!(
                    "reply of {} bytes is over the link's limit of {}, answering with an error",
                    len,
                    self.link.agreed_max_message_len()
                );
                if let Some(error) = crate::over_limit_reply(request, scratch) {
                    _ = self.send_message(priority, error);
                }
            }
        }
        // TODO(SRV-44): serve waiting requests by priority, the highest first
        // the reply to an urgent request goes out at once, the rest within the window (CLT-50)
        if priority.is_urgent() {
            self.link.flush_now();
        }
    }

    fn reborrow(&mut self) -> Ctx<'_, 'a, P> {
        Ctx {
            link: self.link,
            tx: self.tx,
            tx_priority: self.tx_priority,
            sink: self.sink,
            now: self.now,
        }
    }

    fn send_message(&mut self, priority: Priority, message: &[u8]) -> Result<(), SendError> {
        self.link.check_send(message.len())?;
        self.write_message(DeviceLink::data_kind(), priority, message)?;
        self.link.on_data_written(self.now);
        Ok(())
    }

    fn write_message(
        &mut self,
        kind: u8,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), SendError> {
        if P::USES_PRIORITY && priority != *self.tx_priority {
            // a frame carries one priority: what was written goes first
            self.send_frame()?;
            *self.tx_priority = priority;
        }
        loop {
            match self.tx.write(kind, message) {
                Ok(true) => return Ok(()),
                Ok(false) => {
                    if !self.send_frame()? {
                        error!("framing error: cannot progress");
                        return Err(SendError::TooBig);
                    }
                }
                Err(()) => {
                    error!("framing error: message too big");
                    return Err(SendError::TooBig);
                }
            }
        }
    }

    /// The hello in the medium's frozen frame, alone and outside the framer, see `MessageTx::write_hello`.
    fn write_hello(&mut self, hello: &ww_link::Hello) -> Result<(), SendError> {
        use ww_link::Framing;
        let mut buf = [0u8; ww_link::hello::HELLO_FRAME_MAX];
        // a medium without a frozen frame, or packets too short for it: framed, see `MessageTx::write_hello`
        let len = match P::Framing::hello_frame(hello, &mut buf) {
            Some(len) if len <= self.tx.buf().len() => len,
            _ => {
                self.write_message(
                    ww_link::Kind::Hello as u8,
                    CONTROL_PRIORITY,
                    &hello.to_bytes(),
                )?;
                return self.send_frame().map(|_| ());
            }
        };
        self.send_frame()?;
        if self.sink.write_packet(&buf[..len]).is_err() {
            warn!("write failed, transport down");
            self.link.on_transport_down();
            return Err(SendError::Transport);
        }
        Ok(())
    }

    /// Returns false if there was nothing to send.
    fn send_frame(&mut self) -> Result<bool, SendError> {
        let Some((len, out_of_band)) = self.tx.flush_frame() else {
            return Ok(false);
        };
        let priority = if P::USES_PRIORITY {
            *self.tx_priority
        } else {
            Priority::NORMAL
        };
        let meta = FrameMeta {
            out_of_band,
            priority,
        };
        if self.sink.write_frame(&self.tx.buf()[..len], meta).is_err() {
            warn!("write failed, transport down");
            self.link.on_transport_down();
            return Err(SendError::Transport);
        }
        Ok(true)
    }

    fn drain_transmit(&mut self, scratch: &mut [u8]) {
        while let Some(t) = self.link.poll_transmit(self.now, scratch) {
            let r = match t {
                Transmit::NewSession => {
                    self.tx.new_session();
                    Ok(())
                }
                Transmit::Message { kind, bytes } => {
                    self.write_message(kind, CONTROL_PRIORITY, bytes)
                }
                Transmit::Hello(hello) => self.write_hello(&hello),
                Transmit::Flush => self.send_frame().map(|_| ()),
            };
            if r.is_err() {
                break;
            }
        }
    }
}

/// Writes data messages into the framer, obtained with [Server::sink]; the events a backend queued while handling a
/// request are drained into it.
pub struct Sink<'s, 'a, P: PacketSink> {
    ctx: Ctx<'s, 'a, P>,
}

impl<P: PacketSink> Sink<'_, '_, P> {
    pub fn is_up(&self) -> bool {
        self.ctx.link.is_up()
    }

    /// Send a data message (serialized `ww_client_server::Event`). It goes out when a frame is full or
    /// on the next [Server::poll] after the accumulation window.
    pub fn send_message(&mut self, message: &[u8]) -> Result<(), SendError> {
        self.ctx.send_message(Priority::NORMAL, message)
    }

    /// Send what was written so far now instead of on a [Server::poll] after the accumulation window.
    pub fn flush(&mut self) -> Result<(), SendError> {
        self.ctx.send_frame()?;
        self.ctx.link.on_flushed(self.ctx.now);
        Ok(())
    }
}

impl<P: PacketSink> BlockingMessageSink for Sink<'_, '_, P> {
    /// An urgent message goes out at once instead of on a [Server::poll] after the accumulation
    /// window, as an immediate one does (SRV-42).
    fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
        if event
            .connection()
            .is_some_and(|c| !self.ctx.link.is_up() || c != self.ctx.link.connection())
        {
            // a reply to a session that is gone (TR-28)
            return Ok(());
        }
        self.ctx
            .send_message(event.priority(), event.bytes())
            .map_err(|e| {
                warn!("MessageSink::send failed: {:?}", e);
            })?;
        if event.priority().is_urgent() {
            self.flush().map_err(|e| {
                warn!(
                    "MessageSink::send flush of an urgent message failed: {:?}",
                    e
                );
            })?;
        }
        Ok(())
    }
}
