//! Async glue: [DeviceLink] + [MessageTx] / [MessageRx] + a user backend. The event loop itself stays in
//! user code, see [Server] for the intended use.

use core::future::{Future, pending};

use embassy_futures::select::{Either, select};
use wire_weaver::{
    EventBuffer, EventWriter, MessageSink, SerializedEvent, WireWeaverAsyncApiBackend,
};

use crate::fmt::{error, info, warn};
use crate::link::{DeviceLink, LinkConfig, LinkEvent, Phase, Received, SendError, Transmit};
use crate::time::Instant;
#[cfg(feature = "timed")]
use crate::timed::Timed;
use crate::timed::{Next, NoTimed, TimedRequests};
use crate::transport::{MessageRx, MessageTx};

/// Time source and timer for [Server].
pub trait Clock {
    fn now(&self) -> Instant;
    fn wait_until(&self, at: Instant) -> impl Future<Output = ()>;
}

/// [Clock] using embassy-time.
#[cfg(feature = "embassy-time")]
#[derive(Copy, Clone, Default)]
pub struct EmbassyClock;

#[cfg(feature = "embassy-time")]
impl Clock for EmbassyClock {
    fn now(&self) -> Instant {
        Instant::from_micros(embassy_time::Instant::now().as_micros())
    }

    async fn wait_until(&self, at: Instant) {
        embassy_time::Timer::at(embassy_time::Instant::from_micros(at.as_micros())).await
    }
}

/// What [Server::wait] observed, to be passed to [Server::handle].
#[must_use = "pass to Server::handle()"]
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Ready(ReadyKind);

impl Ready {
    /// The time given to [Server::wait_until] came: nothing for the link, time for the user's own work due then
    /// (`poll_properties` at its `next_wake`). [Server::handle] does nothing with it.
    pub fn is_due(&self) -> bool {
        matches!(self.0, ReadyKind::Due)
    }
}

#[derive(Copy, Clone, Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
enum ReadyKind {
    TransportUp,
    TransportDown,
    Message,
    Timeout,
    /// A request's shared time came
    Timed,
    Due,
}

/// Device side event loop building block.
///
/// The loop lives in user code, so that any other async source can be selected on alongside:
/// ```ignore
/// loop {
///     match select3(server.wait(), uart_rx.wait(), ticker.next()).await {
///         Either3::First(ready) => {
///             if let Some(event) = server.handle(ready, &mut state).await {
///                 // LinkEvent::Up / Down, e.g., to drive an LED
///             }
///         }
///         Either3::Second(chunk) => {
///             _ = stream_data_ser().uart_rx_send(&chunk, &mut server.sink()).await;
///         }
///         Either3::Third(_) => { /* periodic stream updates through server.sink() */ }
///     }
/// }
/// ```
/// [wait](Self::wait) is cancel-safe and only waits; [handle](Self::handle) does all the work and
/// should run to completion (it writes to the medium). If nothing else needs to be selected on,
/// [run](Self::run) is the whole loop.
///
/// Writes are awaited inline, so while a backend handler or a sink write awaits, nothing is received.
/// This is fine, as the host always reads independently of writing, but backend handlers should not
/// block for long — use deferred replies instead.
///
/// A device with several media (e.g., USB and CAN) runs one server per medium, each tagged with
/// [with_medium](Self::with_medium), and selects on all of their `wait()`s, passing the same backend to `handle()`.
pub struct Server<'a, Tx, Rx, C, M = (), Q = NoTimed> {
    link: DeviceLink<'a>,
    tx: Tx,
    rx: Rx,
    clock: C,
    /// Backend replies and control messages are serialized here
    scratch: &'a mut [u8],
    /// Events sent by handlers and through [Self::sink] are serialized here
    event_scratch: &'a mut [u8],
    medium: M,
    timed: Q,
}

impl<'a, Tx: MessageTx, Rx: MessageRx, C: Clock> Server<'a, Tx, Rx, C> {
    /// `scratch` is used to serialize replies, `event_scratch` to serialize events sent from handlers or through
    /// [sink](Self::sink) (stream updates, deferred replies), so they limit their size, together with the link's
    /// message limit; a `no_alloc = false` server sends longer replies from a growable buffer. While a request is
    /// served, a handler's event waits until the one before it went to the sink (`wire_weaver::EventBuffer::serve`).
    pub fn new(
        config: LinkConfig<'a>,
        tx: Tx,
        rx: Rx,
        clock: C,
        scratch: &'a mut [u8],
        event_scratch: &'a mut [u8],
    ) -> Self {
        let max_message_len = rx.max_message_len();
        Server {
            link: DeviceLink::new(config, max_message_len),
            tx,
            rx,
            clock,
            scratch,
            event_scratch,
            medium: (),
            timed: NoTimed,
        }
    }
}

impl<'a, Tx: MessageTx, Rx: MessageRx, C: Clock, M: Copy, Q: TimedRequests>
    Server<'a, Tx, Rx, C, M, Q>
{
    /// Tag this server with a medium, it is passed to every handler in `wire_weaver::Context`.
    pub fn with_medium<M2: Copy>(self, medium: M2) -> Server<'a, Tx, Rx, C, M2, Q> {
        Server {
            link: self.link,
            tx: self.tx,
            rx: self.rx,
            clock: self.clock,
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
    ) -> Server<'a, Tx, Rx, C, M, Timed<'a, F, SLOTS, BYTES>>
    where
        F: Fn() -> ww_client_server::timed::SharedTime,
    {
        Server {
            link: self.link,
            tx: self.tx,
            rx: self.rx,
            clock: self.clock,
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

    pub fn tx_mut(&mut self) -> &mut Tx {
        &mut self.tx
    }

    pub fn rx_mut(&mut self) -> &mut Rx {
        &mut self.rx
    }

    /// Wait for something to [handle](Self::handle): a received message, a timer or the medium
    /// going up or down. Cancel-safe.
    pub async fn wait(&mut self) -> Ready {
        self.wait_until(None).await
    }

    /// [wait](Self::wait), and also return when `at` comes ([Ready::is_due]): the device's next own deadline, e.g.
    /// `ObserveState::next_wake` (SRV-25), so its event loop sleeps until something is due instead of waking on a
    /// fixed tick. `None` waits as [wait](Self::wait) does. Cancel-safe.
    pub async fn wait_until(&mut self, at: Option<Instant>) -> Ready {
        if self.link.wants_transmit() {
            // e.g., after Self::disconnect() was called outside of handle()
            return Ready(ReadyKind::Timeout);
        }
        let clock = &self.clock;
        let due = async {
            match at {
                Some(at) => clock.wait_until(at).await,
                None => pending().await,
            }
        };
        if self.link.phase() == Phase::Down {
            return match select(self.rx.wait_connected(), due).await {
                Either::First(()) => Ready(ReadyKind::TransportUp),
                Either::Second(()) => Ready(ReadyKind::Due),
            };
        }
        // the link's own deadline first when several are the same
        let mut timer_at = self.link.poll_timeout();
        let mut kind = ReadyKind::Timeout;
        for (other, other_kind) in [(self.timed.wake(), ReadyKind::Timed), (at, ReadyKind::Due)] {
            if other.is_some_and(|at| timer_at.is_none_or(|first| at < first)) {
                timer_at = other;
                kind = other_kind;
            }
        }
        let timer = async {
            match timer_at {
                Some(at) => clock.wait_until(at).await,
                None => pending().await,
            }
        };
        match select(self.rx.wait_message(), timer).await {
            Either::First(Ok(())) => Ready(ReadyKind::Message),
            Either::First(Err(_)) => Ready(ReadyKind::TransportDown),
            Either::Second(()) => Ready(kind),
        }
    }

    /// Now on the server's clock, e.g. for `ObserveState::next_wake` and `poll_properties`.
    pub fn now(&self) -> Instant {
        self.clock.now()
    }

    /// Act on what [wait](Self::wait) returned: link setup, requests to the backend, pings, flushes.
    /// Returns a link state change, if any.
    pub async fn handle<B: WireWeaverAsyncApiBackend<Medium = M>>(
        &mut self,
        ready: Ready,
        backend: &mut B,
    ) -> Option<LinkEvent> {
        PollOutOfLine(self.handle_inner(ready, backend)).await
    }

    async fn handle_inner<B: WireWeaverAsyncApiBackend<Medium = M>>(
        &mut self,
        ready: Ready,
        backend: &mut B,
    ) -> Option<LinkEvent> {
        let now = self.clock.now();
        let mut request = None;
        let mut received = false;
        match ready.0 {
            ReadyKind::TransportUp => {
                self.rx.reset();
                self.tx.reset();
                self.link.on_transport_up(now);
            }
            ReadyKind::TransportDown => {
                warn!("receive failed, transport down");
                self.link.on_transport_down();
            }
            ReadyKind::Timeout => self.link.handle_timeout(now),
            ReadyKind::Timed => {}
            ReadyKind::Due => return None,
            ReadyKind::Message => {
                received = true;
                let message = self.rx.message();
                match message.and_then(|(kind, m)| self.link.handle_message(now, kind, m)) {
                    Some(Received::Data(data)) => request = Some(data),
                    Some(Received::Loopback { repeat, seq, data }) => {
                        let mut sink = Sink {
                            link: &mut self.link,
                            tx: &mut self.tx,
                            clock: &self.clock,
                        };
                        sink.loopback(repeat, seq, data, self.scratch).await;
                    }
                    None => {}
                }
            }
        }
        // the request that arrived, then the ones whose shared time came (API-66): through one call of
        // `process_request`, which this future then holds once
        loop {
            let next = match request.take() {
                Some(request) => match self.timed.arrived(request, self.scratch) {
                    None => Next::Run(request),
                    Some(answer) => Next::Answer(answer),
                },
                None if !self.link.is_up() => break,
                None => match self.timed.next(self.scratch) {
                    Some(next) => next,
                    None => break,
                },
            };
            let max_message_len = self.link.agreed_max_message_len();
            let mut sink = Sink {
                link: &mut self.link,
                tx: &mut self.tx,
                clock: &self.clock,
            };
            let request = match next {
                Next::Run(request) => request,
                Next::Answer(answer) => {
                    if !answer.is_empty() {
                        _ = sink.send_message(answer).await;
                    }
                    continue;
                }
            };
            // a reply over the link's limit is refused when sent: the call is answered with an error
            let events =
                EventBuffer::new(&mut *self.event_scratch).max_message_len(max_message_len);
            process_request(
                &events,
                &mut sink,
                backend,
                self.medium,
                request,
                self.scratch,
            )
            .await;
            // TODO(SRV-44): serve waiting requests by priority, the highest first
            // the reply to an urgent request goes out at once, the rest within the window (CLT-50)
            if crate::request_priority(request).is_urgent() {
                self.link.flush_now();
            }
        }
        if received {
            self.rx.consume();
        }
        self.drain_transmit().await;
        let event = self.link.poll_event();
        if event.is_some() {
            self.timed.clear();
        }
        self.timed.rearm(self.clock.now());
        event
    }

    /// Wait and handle forever, for devices that have nothing else to select on.
    pub async fn run<B: WireWeaverAsyncApiBackend<Medium = M>>(&mut self, backend: &mut B) -> ! {
        loop {
            let ready = self.wait().await;
            if let Some(event) = self.handle(ready, backend).await {
                info!("{:?}", event);
            }
        }
    }

    /// Send stream updates or deferred replies from outside of [handle](Self::handle), e.g., with generated
    /// `stream_data_ser().<name>_send(&value, &mut server.sink())`. Messages share frames within the
    /// accumulation window, a deferred reply (`<method>_send_return`) to an urgent request goes out at once (SRV-42);
    /// [Sink::flush] sends what was written so far now.
    pub fn sink(&mut self) -> EventWriter<'_, Sink<'_, 'a, Tx, C>> {
        EventWriter::new(
            Sink {
                link: &mut self.link,
                tx: &mut self.tx,
                clock: &self.clock,
            },
            self.event_scratch,
        )
    }

    /// Send a data message (serialized `ww_client_server::Event`).
    pub async fn send(&mut self, message: &[u8]) -> Result<(), SendError> {
        self.sink().sink.send_message(message).await
    }

    /// Tell the host that the device is going away (e.g., rebooting to perform a firmware update)
    /// and send it out right away.
    pub async fn disconnect(&mut self, reason: ww_link::DisconnectReason) {
        self.link.disconnect(reason);
        self.drain_transmit().await;
    }

    /// Write out everything the link core wants to send.
    async fn drain_transmit(&mut self) {
        loop {
            let now = self.clock.now();
            let Some(t) = self.link.poll_transmit(now, self.scratch) else {
                break;
            };
            let r = match t {
                Transmit::NewSession => {
                    self.tx.new_session();
                    Ok(())
                }
                Transmit::Message { kind, bytes } => self.tx.write_message(kind, bytes).await,
                Transmit::Hello(hello) => self.tx.write_hello(&hello).await,
                Transmit::Flush => self.tx.flush().await,
            };
            if r.is_err() {
                warn!("write failed, transport down");
                self.link.on_transport_down();
                break;
            }
        }
    }
}

/// Writes data messages into the framer, obtained with [Server::sink]; the events a backend queued while handling a
/// request are drained into it.
pub struct Sink<'s, 'a, Tx, C> {
    link: &'s mut DeviceLink<'a>,
    tx: &'s mut Tx,
    clock: &'s C,
}

impl<Tx: MessageTx, C: Clock> Sink<'_, '_, Tx, C> {
    pub fn is_up(&self) -> bool {
        self.link.is_up()
    }

    /// Send a data message (serialized `ww_client_server::Event`). It goes out when a frame is full or
    /// after the accumulation window.
    pub async fn send_message(&mut self, message: &[u8]) -> Result<(), SendError> {
        self.link.check_send(message.len())?;
        match self
            .tx
            .write_message(DeviceLink::data_kind(), message)
            .await
        {
            Ok(()) => {
                self.link.on_data_written(self.clock.now());
                Ok(())
            }
            Err(_) => {
                warn!("write failed, transport down");
                self.link.on_transport_down();
                Err(SendError::Transport)
            }
        }
    }

    /// Send what was written so far now instead of at the end of the accumulation window.
    pub async fn flush(&mut self) -> Result<(), SendError> {
        match self.tx.flush().await {
            Ok(()) => {
                self.link.on_flushed(self.clock.now());
                Ok(())
            }
            Err(_) => {
                warn!("flush failed, transport down");
                self.link.on_transport_down();
                Err(SendError::Transport)
            }
        }
    }

    async fn loopback(&mut self, repeat: u32, seq: u32, data: &[u8], scratch: &mut [u8]) {
        for seq in crate::loopback_seqs(repeat, seq) {
            let Some((kind, bytes)) = crate::loopback_reply(seq, data, scratch) else {
                return;
            };
            if self.tx.write_message(kind, bytes).await.is_err() {
                self.link.on_transport_down();
                return;
            }
            self.link.on_data_written(self.clock.now());
        }
    }
}

impl<Tx: MessageTx, C: Clock> MessageSink for Sink<'_, '_, Tx, C> {
    /// An urgent message goes out at once instead of at the end of the accumulation window, as an
    /// immediate one does (SRV-42).
    async fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
        self.send_message(event.bytes()).await.map_err(|e| {
            warn!("MessageSink::send failed: {:?}", e);
        })?;
        if event.priority().is_urgent() {
            self.flush().await.map_err(|e| {
                warn!(
                    "MessageSink::send flush of an urgent message failed: {:?}",
                    e
                );
            })?;
        }
        Ok(())
    }
}

/// A future polled by a function of its own: the caller's state machine (a firmware's server task, with
/// everything else it selects on) doesn't take in [Server::handle]'s, the dispatcher's root with it. Inlined there,
/// LLVM went on to inline what both call (`poll_properties`, the writers) and the task grew by 6 KB in Portwright
/// (SRV-55).
struct PollOutOfLine<F>(F);

impl<F: Future> Future for PollOutOfLine<F> {
    type Output = F::Output;

    #[inline(never)]
    fn poll(
        self: core::pin::Pin<&mut Self>,
        cx: &mut core::task::Context<'_>,
    ) -> core::task::Poll<F::Output> {
        // SAFETY: the field is pinned whenever `self` is, and never moved out
        unsafe { self.map_unchecked_mut(|s| &mut s.0) }.poll(cx)
    }
}

/// Serve one request: the events the backend's handlers send go through `events` to `sink`, then the reply.
async fn process_request<'e, B: WireWeaverAsyncApiBackend, Tx: MessageTx, C: Clock>(
    events: &'e EventBuffer<'e, B::Lock>,
    sink: &mut Sink<'_, '_, Tx, C>,
    backend: &mut B,
    medium: B::Medium,
    request: &[u8],
    scratch: &mut [u8],
) {
    let (request, scratch) = crate::into_mount(request, scratch, |request, buf| {
        backend.global_into_mount(request, buf)
    });
    let mut out = events.queue();
    // pinned where it is built: `serve` would copy a future taken by value
    let reply = {
        let dispatch = core::pin::pin!(backend.process_bytes(&mut out, medium, request, scratch));
        events.serve(dispatch, &mut *sink).await
    };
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
    if reply.is_empty() {
        return;
    }
    let len = reply.len();
    if let Err(SendError::TooBig) = sink.send_message(reply).await {
        warn!(
            "reply of {} bytes is over the link's limit of {}, answering with an error",
            len,
            sink.link.agreed_max_message_len()
        );
        if let Some(error) = crate::over_limit_reply(request, scratch) {
            _ = sink.send_message(error).await;
        }
    }
}
