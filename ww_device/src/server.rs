//! Async glue: [LinkTable] + [MessageTx] / [MessageRx] + a user backend. The event loop itself stays in
//! user code, see [Server] for the intended use.

use core::future::{Future, pending};
use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;

use embassy_futures::select::{Either, select};
use wire_weaver::{
    CallContext, EventBuffer, EventWriter, MessageSink, Peer, Priority, SerializedEvent,
    WireWeaverAsyncApiBackend,
};

use crate::fmt::{debug, error, info, warn};
use crate::link::{
    LinkConfig, LinkEvent, LinkTable, Received, SendError, SessionEvent, SessionKey, Transmit,
};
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
///                 // a session's LinkEvent::Up / Down, e.g., to drive an LED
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
///
/// On a medium several hosts share (a bus, UDP), one server serves up to `N` of them at once, see
/// [with_sessions](Self::with_sessions) and [LinkTable]: a request's reply goes only to the session it came on (and
/// is dropped once that session is gone), any other event to every session that is up (TR-28).
pub struct Server<'a, Tx: MessageTx, Rx: MessageRx, C, M = (), const N: usize = 1, Q = NoTimed> {
    link: LinkTable<'a, Rx::Key, N>,
    out: Out<Tx, N>,
    rx: Rx,
    clock: C,
    /// Backend replies and control messages are serialized here
    scratch: &'a mut [u8],
    /// Events sent by handlers and through [Self::sink] are serialized here
    event_scratch: &'a mut [u8],
    medium: M,
    /// Requests that wait for their shared time (API-66), of every session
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
            link: LinkTable::new(config, max_message_len),
            out: Out::new(tx),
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
    Server<'a, Tx, Rx, C, M, 1, Q>
{
    /// Serve up to `N2` hosts at once on a medium that tells them apart ([MessageRx::Key]): a session each, see
    /// [LinkTable]. Before the medium is up.
    pub fn with_sessions<const N2: usize>(self) -> Server<'a, Tx, Rx, C, M, N2, Q> {
        Server {
            link: self.link.with_sessions(),
            out: Out::new(self.out.tx),
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: self.timed,
        }
    }
}

impl<'a, Tx: MessageTx, Rx: MessageRx, C: Clock, M: Copy, const N: usize>
    Server<'a, Tx, Rx, C, M, N>
{
    /// [new](Server::new), [with_medium](Self::with_medium) and [with_sessions](Server::with_sessions) in place:
    /// builds the server in `slot` (a `static`'s `MaybeUninit`, a `StaticCell`'s `uninit()`), its session table
    /// written where it stays, never on the stack on the way. A firmware serving several hosts sets it up this way
    /// (TR-28).
    #[expect(
        clippy::too_many_arguments,
        reason = "what new and with_medium take, written in place"
    )]
    pub fn init<'s>(
        slot: &'s mut MaybeUninit<Self>,
        config: LinkConfig<'a>,
        tx: Tx,
        rx: Rx,
        clock: C,
        scratch: &'a mut [u8],
        event_scratch: &'a mut [u8],
        medium: M,
    ) -> &'s mut Self {
        // every field is written below: a new one fails to compile here until it is
        let _ = |s: Self| {
            let Server {
                link: _,
                out: _,
                rx: _,
                clock: _,
                scratch: _,
                event_scratch: _,
                medium: _,
                timed: _,
            } = s;
        };
        let max_message_len = rx.max_message_len();
        let at = slot.as_mut_ptr();
        // SAFETY: every field written in place, each through its own pointer; `LinkTable::init` writes the whole
        // table
        unsafe {
            LinkTable::init(
                &mut *addr_of_mut!((*at).link).cast::<MaybeUninit<LinkTable<'a, Rx::Key, N>>>(),
                config,
                max_message_len,
            );
            addr_of_mut!((*at).out).write(Out::new(tx));
            addr_of_mut!((*at).rx).write(rx);
            addr_of_mut!((*at).clock).write(clock);
            addr_of_mut!((*at).scratch).write(scratch);
            addr_of_mut!((*at).event_scratch).write(event_scratch);
            addr_of_mut!((*at).medium).write(medium);
            addr_of_mut!((*at).timed).write(NoTimed);
            slot.assume_init_mut()
        }
    }

    /// Takes requests that run at a shared time (API-66) into `queue`, a `static` of the firmware, and runs each when
    /// `shared` says its time came. The sessions share the queue; each request's answer goes to the session it came
    /// on, and goes when that session does. Without a queue such requests are refused.
    ///
    /// A request runs between two others, never inside a handler: one that takes long delays it.
    #[cfg(feature = "timed")]
    pub fn with_timed<F, const SLOTS: usize, const BYTES: usize>(
        self,
        queue: &'a mut ww_client_server::timed::AtQueue<SLOTS, BYTES>,
        shared: F,
    ) -> Server<'a, Tx, Rx, C, M, N, Timed<'a, F, SLOTS, BYTES>>
    where
        F: Fn() -> ww_client_server::timed::SharedTime,
    {
        Server {
            link: self.link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: Timed::new(queue, shared),
        }
    }
}

impl<'a, Tx: MessageTx, Rx: MessageRx, C: Clock, M: Copy, const N: usize, Q: TimedRequests>
    Server<'a, Tx, Rx, C, M, N, Q>
{
    /// Tag this server with a medium, it is passed to every handler in `wire_weaver::Context`.
    pub fn with_medium<M2: Copy>(self, medium: M2) -> Server<'a, Tx, Rx, C, M2, N, Q> {
        Server {
            link: self.link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium,
            timed: self.timed,
        }
    }

    pub fn medium(&self) -> M {
        self.medium
    }

    pub fn link(&self) -> &LinkTable<'a, Rx::Key, N> {
        &self.link
    }

    /// Whether any session is up.
    pub fn is_up(&self) -> bool {
        self.link.any_up()
    }

    pub fn tx_mut(&mut self) -> &mut Tx {
        &mut self.out.tx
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
        if !self.link.is_transport_up() {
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
}

/// Serving: the transmit side sends to the hosts the receive side tells apart.
impl<
    'a,
    Tx: MessageTx<Key = Rx::Key>,
    Rx: MessageRx<Key: SessionKey>,
    C: Clock,
    M: Copy,
    const N: usize,
    Q: TimedRequests,
> Server<'a, Tx, Rx, C, M, N, Q>
{
    /// Act on what [wait](Self::wait) returned: link setup, requests to the backend, pings, flushes.
    /// Returns a session's link state change, if any; the next one, if several sessions changed at once, comes
    /// with the next call (which [wait](Self::wait) then returns at once).
    pub async fn handle<B: WireWeaverAsyncApiBackend<Medium = M>>(
        &mut self,
        ready: Ready,
        backend: &mut B,
    ) -> Option<SessionEvent> {
        PollOutOfLine(self.handle_inner(ready, backend)).await
    }

    async fn handle_inner<B: WireWeaverAsyncApiBackend<Medium = M>>(
        &mut self,
        ready: Ready,
        backend: &mut B,
    ) -> Option<SessionEvent> {
        let now = self.clock.now();
        let mut request = None;
        let mut received = false;
        match ready.0 {
            ReadyKind::TransportUp => {
                self.rx.reset();
                self.out.tx.reset();
                self.link.on_transport_up(now);
            }
            ReadyKind::TransportDown => {
                warn!("receive failed, transport down");
                self.link.on_transport_down();
                self.timed.clear();
            }
            ReadyKind::Timeout => self.link.handle_timeout(now),
            ReadyKind::Timed => {}
            ReadyKind::Due => return None,
            ReadyKind::Message => {
                received = true;
                if let Some((key, kind, message)) = self.rx.message() {
                    match self.link.handle_message(now, key, kind, message) {
                        Some((slot, Received::Data(data))) => request = Some((slot, key, data)),
                        Some((slot, Received::Loopback { repeat, seq, data })) => {
                            let mut sink = Sink {
                                link: &mut self.link,
                                out: &mut self.out,
                                clock: &self.clock,
                            };
                            sink.loopback(slot, repeat, seq, data, self.scratch).await;
                        }
                        None => {}
                    }
                }
            }
        }
        // the request that arrived, then the ones whose shared time came (API-66): through one call of
        // `process_request`, which this future then holds once
        loop {
            let (slot, peer, next, answer_priority) = match request.take() {
                Some((slot, key, request)) => {
                    let connection = self.link.connection(slot);
                    let next = match self.timed.arrived(request, connection, self.scratch) {
                        None => Next::Run(connection, request),
                        Some(answer) => Next::Answer(connection, answer),
                    };
                    // a request's answer from the queue goes out as its reply would (CLT-50)
                    (slot, key.peer(), next, crate::request_priority(request))
                }
                None if !self.link.any_up() => break,
                None => {
                    let Some(next) = self.timed.next(self.scratch) else {
                        break;
                    };
                    let (Next::Run(connection, _) | Next::Answer(connection, _)) = next;
                    // its session went down since, and its answer with it
                    let Some(slot) = self.link.slot_of(connection) else {
                        continue;
                    };
                    let peer = self.link.key(slot).map_or(Peer::Unknown, |key| key.peer());
                    (slot, peer, next, Priority::NORMAL)
                }
            };
            let mut sink = Sink {
                link: &mut self.link,
                out: &mut self.out,
                clock: &self.clock,
            };
            let (connection, request) = match next {
                Next::Run(connection, request) => (connection, request),
                Next::Answer(_, answer) => {
                    if !answer.is_empty() {
                        let kind = LinkTable::<Rx::Key, N>::data_kind();
                        _ = sink
                            .send_to(Some(slot), kind, answer_priority, answer)
                            .await;
                    }
                    continue;
                }
            };
            // a reply over the link's limit is refused when sent: the call is answered with an error
            let max_message_len = sink.link.agreed_max_message_len(slot);
            let origin = CallContext::new(0)
                .with_peer(peer)
                .with_connection(connection);
            let events =
                EventBuffer::new(&mut *self.event_scratch).max_message_len(max_message_len);
            process_request(
                &events,
                &mut sink,
                backend,
                &origin,
                slot,
                self.medium,
                request,
                self.scratch,
            )
            .await;
            // TODO(SRV-44): serve waiting requests by priority, the highest first
        }
        if received {
            self.rx.consume();
        }
        self.drain_transmit().await;
        let event = self.link.poll_event();
        // what waits for its time came on a session that went down: it goes with it
        if let Some(SessionEvent {
            connection,
            event: LinkEvent::Down(_),
            ..
        }) = event
        {
            self.timed.forget(connection);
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
    pub fn sink(&mut self) -> EventWriter<'_, Sink<'_, 'a, Tx, C, Rx::Key, N>> {
        EventWriter::new(
            Sink {
                link: &mut self.link,
                out: &mut self.out,
                clock: &self.clock,
            },
            self.event_scratch,
        )
    }

    /// Send a data message (serialized `ww_client_server::Event`) to every session that is up.
    pub async fn send(&mut self, message: &[u8]) -> Result<(), SendError> {
        self.sink().sink.send_message(message).await
    }

    /// Tell every host that the device is going away (e.g., rebooting to perform a firmware update)
    /// and send it out right away.
    pub async fn disconnect(&mut self, reason: ww_link::DisconnectReason) {
        self.link.disconnect(reason);
        self.drain_transmit().await;
    }

    /// Write out everything the link core wants to send.
    async fn drain_transmit(&mut self) {
        loop {
            let now = self.clock.now();
            let Some((slot, t)) = self.link.poll_transmit(now, self.scratch) else {
                break;
            };
            let r = match t {
                // flushed already if the transmit side went on to another host since
                Transmit::Flush if !self.out.sends_to(&self.link, slot) => Ok(()),
                Transmit::Flush => self.out.tx.flush().await,
                t => {
                    let mut r = Ok(());
                    if let Some(from) = self.out.flush_before(&self.link, slot) {
                        r = self.out.tx.flush().await;
                        if r.is_ok() {
                            self.link.on_flushed(from, now);
                        }
                    }
                    if r.is_ok() {
                        self.out.switch(&self.link, slot);
                        r = match t {
                            Transmit::NewSession => {
                                self.out.tx.new_session();
                                Ok(())
                            }
                            Transmit::Message { kind, bytes } => {
                                self.out
                                    .tx
                                    .write_message(kind, ww_link::CONTROL_PRIORITY, bytes)
                                    .await
                            }
                            Transmit::Hello(hello) => self.out.tx.write_hello(&hello).await,
                            Transmit::Flush => Ok(()),
                        };
                    }
                    r
                }
            };
            if r.is_err() {
                warn!("write failed, transport down");
                self.link.on_transport_down();
                break;
            }
        }
    }
}

/// The transmit side of a [Server] and the session it sends to.
struct Out<Tx: MessageTx, const N: usize> {
    tx: Tx,
    /// The slot and host the transmit side sends to, `None` before the first message.
    to: Option<(usize, Tx::Key)>,
    /// What the transmit side keeps per host ([MessageTx::switch_to]), of each slot's host while it sends to
    /// another.
    peers: [Tx::PeerState; N],
}

impl<Tx: MessageTx, const N: usize> Out<Tx, N> {
    /// One host at a time and nothing to tell hosts apart by: the transmit side never switches.
    const ONE_HOST: bool = N == 1 && size_of::<Tx::Key>() == 0;

    fn new(tx: Tx) -> Self {
        Out {
            tx,
            to: None,
            peers: [Tx::PeerState::default(); N],
        }
    }

    /// Whether the transmit side sends to the session in `slot`.
    fn sends_to(&self, link: &LinkTable<'_, Tx::Key, N>, slot: usize) -> bool {
        Self::ONE_HOST || (self.to.is_some() && self.to == link.key(slot).map(|key| (slot, key)))
    }

    /// The session whose messages to flush before sending to the one in `slot`, None when the transmit side sends
    /// there already. A plain function next to [switch](Self::switch): its caller awaits the flush, so no future of
    /// its own nests in every sender's (TR-28).
    fn flush_before(&self, link: &LinkTable<'_, Tx::Key, N>, slot: usize) -> Option<usize> {
        if Self::ONE_HOST {
            return None;
        }
        let key = link.key(slot)?;
        match self.to {
            Some((from, to)) if (from, to) != (slot, key) => Some(from),
            _ => None,
        }
    }

    /// Send what follows to the session in `slot`, after flushing [flush_before](Self::flush_before)'s.
    fn switch(&mut self, link: &LinkTable<'_, Tx::Key, N>, slot: usize) {
        if Self::ONE_HOST {
            return;
        }
        let Some(key) = link.key(slot) else {
            return;
        };
        if self.to == Some((slot, key)) {
            return;
        }
        let left = self.tx.switch_to(key, self.peers[slot]);
        if let Some((from, _)) = self.to {
            self.peers[from] = left;
        }
        self.to = Some((slot, key));
    }
}

/// Writes data messages into the framer, obtained with [Server::sink]; the events a backend queued while handling a
/// request are drained into it. A reply goes to the session of its request, dropped once that session is gone; any
/// other event to every session that is up (TR-28).
pub struct Sink<'s, 'a, Tx: MessageTx, C, K, const N: usize> {
    link: &'s mut LinkTable<'a, K, N>,
    out: &'s mut Out<Tx, N>,
    clock: &'s C,
}

impl<Tx: MessageTx<Key = K>, C: Clock, K: Copy + PartialEq, const N: usize>
    Sink<'_, '_, Tx, C, K, N>
{
    /// Whether any session is up.
    pub fn is_up(&self) -> bool {
        self.link.any_up()
    }

    /// Send a data message (serialized `ww_client_server::Event`) to every session that is up. It goes out when a
    /// frame is full or after the accumulation window.
    pub async fn send_message(&mut self, message: &[u8]) -> Result<(), SendError> {
        self.send_to(
            None,
            LinkTable::<K, N>::data_kind(),
            Priority::NORMAL,
            message,
        )
        .await
    }

    /// Send what was written so far now instead of at the end of the accumulation window.
    pub async fn flush(&mut self) -> Result<(), SendError> {
        let Some((slot, _)) = self.out.to else {
            if Out::<Tx, N>::ONE_HOST {
                return self.flush_slot(0).await;
            }
            return Ok(());
        };
        self.flush_slot(slot).await
    }

    /// Send a message of `kind` to the session in `only`, or to every session that is up when None, flushed at once
    /// when its `priority` is urgent. The writes are inline in the loop: a future per session nested in it grew every event's future
    /// (TR-28).
    async fn send_to(
        &mut self,
        only: Option<usize>,
        kind: u8,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), SendError> {
        let mut result = Err(SendError::NotConnected);
        for slot in 0..N {
            // one session is the one asked for, and `check_send` refuses it when down
            if N > 1
                && (only.is_some_and(|only| only != slot)
                    || (only.is_none() && !self.link.is_up(slot)))
            {
                continue;
            }
            if let Err(e) = self.link.check_send(slot, message.len()) {
                // sent to one at least, or why not
                if result.is_err() {
                    result = Err(e);
                }
                continue;
            }
            let now = self.clock.now();
            let mut written = Ok(());
            if let Some(from) = self.out.flush_before(self.link, slot) {
                written = self.out.tx.flush().await;
                if written.is_ok() {
                    self.link.on_flushed(from, now);
                }
            }
            if written.is_ok() {
                self.out.switch(self.link, slot);
                written = self.out.tx.write_message(kind, priority, message).await;
            }
            if written.is_ok() {
                self.link.on_data_written(slot, now);
                if priority.is_urgent() {
                    written = self.out.tx.flush().await;
                    if written.is_ok() {
                        self.link.on_flushed(slot, self.clock.now());
                    }
                }
            }
            if written.is_err() {
                warn!("write failed, transport down");
                self.link.on_transport_down();
                return Err(SendError::Transport);
            }
            result = Ok(());
        }
        result
    }

    async fn flush_slot(&mut self, slot: usize) -> Result<(), SendError> {
        match self.out.tx.flush().await {
            Ok(()) => {
                self.link.on_flushed(slot, self.clock.now());
                Ok(())
            }
            Err(_) => {
                warn!("flush failed, transport down");
                self.link.on_transport_down();
                Err(SendError::Transport)
            }
        }
    }

    async fn loopback(
        &mut self,
        slot: usize,
        repeat: u32,
        seq: u32,
        data: &[u8],
        scratch: &mut [u8],
    ) {
        for seq in crate::loopback_seqs(repeat, seq) {
            let Some((kind, bytes)) = crate::loopback_reply(seq, data, scratch) else {
                return;
            };
            // one over the link's limit is dropped, the next one goes on
            if self
                .send_to(Some(slot), kind, Priority::NORMAL, bytes)
                .await
                == Err(SendError::Transport)
            {
                return;
            }
        }
    }
}

impl<Tx: MessageTx<Key = K>, C: Clock, K: Copy + PartialEq, const N: usize> MessageSink
    for Sink<'_, '_, Tx, C, K, N>
{
    /// An urgent message goes out at once instead of at the end of the accumulation window, as an
    /// immediate one does (SRV-42).
    async fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
        let only = match event.connection() {
            None => None,
            Some(connection) => match self.link.slot_of(connection) {
                Some(slot) => Some(slot),
                None => {
                    debug!("reply to a session that is gone, dropped");
                    return Ok(());
                }
            },
        };
        self.send_to(
            only,
            LinkTable::<K, N>::data_kind(),
            event.priority(),
            event.bytes(),
        )
        .await
        .map_err(|e| {
            warn!("MessageSink::send failed: {:?}", e);
        })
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

/// Serve one request that came on the session in `slot`: the events the backend's handlers send go through `events`
/// to `sink`, then the reply, to that session only.
#[expect(
    clippy::too_many_arguments,
    reason = "one request's state, borrowed field by field"
)]
async fn process_request<
    'e,
    B: WireWeaverAsyncApiBackend,
    Tx: MessageTx<Key = K>,
    C: Clock,
    K,
    const N: usize,
>(
    events: &'e EventBuffer<'e, B::Lock>,
    sink: &mut Sink<'_, '_, Tx, C, K, N>,
    backend: &mut B,
    origin: &CallContext,
    slot: usize,
    medium: B::Medium,
    request: &[u8],
    scratch: &mut [u8],
) where
    K: Copy + PartialEq,
{
    let (request, scratch) = crate::into_mount(request, scratch, |request, buf| {
        backend.global_into_mount(request, buf)
    });
    let mut out = events.queue();
    // pinned where it is built: `serve` would copy a future taken by value
    let reply = {
        let dispatch =
            core::pin::pin!(backend.process_bytes(origin, &mut out, medium, request, scratch));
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
    // the reply to an urgent request goes out at once, the rest within the window (CLT-50)
    let priority = crate::request_priority(request);
    if let Err(SendError::TooBig) = sink
        .send_to(
            Some(slot),
            LinkTable::<Tx::Key, N>::data_kind(),
            priority,
            reply,
        )
        .await
    {
        warn!(
            "reply of {} bytes is over the link's limit of {}, answering with an error",
            len,
            sink.link.agreed_max_message_len(slot)
        );
        if let Some(error) = crate::over_limit_reply(request, scratch) {
            _ = sink
                .send_to(
                    Some(slot),
                    LinkTable::<Tx::Key, N>::data_kind(),
                    priority,
                    error,
                )
                .await;
        }
    }
}
