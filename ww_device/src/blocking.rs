//! Glue for devices without an async runtime (bare-metal super-loop, RTIC, interrupt driven USB stacks).
//!
//! Received packets are pushed in with [Server::on_packet] (e.g., from a USB interrupt or a polling
//! loop; [Server::on_frame] with the head bits a CAN identifier carries), time is advanced with
//! [Server::poll], and frames go out through a blocking [PacketSink].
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
//!
//! On a CAN bus the server is made with [Server::on_bus], and frames are pushed in with [Server::on_can_frame]. There it
//! can serve Chorus requests too (`with_chorus`, feature `chorus`), which adds [Server::poll_timed] to the loop, at
//! [Server::timed_timeout].

use core::ops::Range;

use wire_weaver::{
    BlockingMessageSink, CallContext, ConnectionId, EventBuffer, EventWriter, Peer, Priority,
    SerializedEvent, WireWeaverApiBackend,
};
use ww_framer::prefix::FrameCtx;
use ww_link::{CONTROL_PRIORITY, OutOfBand};

use crate::IntoMount;
#[cfg(feature = "chorus")]
use crate::chorus::{
    Bulking, Chorus, ChorusTiming, Discovering, DiscoveryRx, DiscoveryTx, Member, NoDiscovery,
    NodeKey, TimeTx,
};
use crate::chorus::{BusMedium, BusNext, BusReply, BusRequests, InScratch, LaterReplies, NoChorus};
use crate::fmt::{debug, error, warn};
use crate::link::{
    DeviceLink, LinkConfig, LinkEvent, Received, SendError, SessionKey, Transmit, earliest,
};
use crate::time::Instant;
#[cfg(feature = "timed")]
use crate::timed::Timed;
use crate::timed::{Next, NoTimed, TimedRequests};
use crate::transport::{
    Addressed, Destination, FrameKey, FrameMeta, ReceivedFrame, RxFramer, TxFramer,
};

/// Blocking packet (frame) level sink, e.g., USB IN endpoint.
pub trait PacketSink {
    type Error;
    /// How messages are packed into this medium's packets, also for the received ones (e.g., `UsbFraming` from
    /// [ww_link]).
    type Framing: ww_link::Framing;

    /// Whether [write_frame](Self::write_frame) uses [FrameMeta::priority], see
    /// [transport::PacketSink::USES_PRIORITY](crate::transport::PacketSink::USES_PRIORITY).
    const USES_PRIORITY: bool = false;

    /// Whether urgent events from outside of the server can pass a message in progress, see
    /// [MessageTx::URGENT](crate::MessageTx::URGENT).
    const URGENT: bool = false;

    /// Send the next urgent event, if it may go before a frame of `passing`, or whatever its priority with `None`,
    /// between two messages. False when none was taken.
    fn write_urgent(&mut self, passing: Option<Priority>) -> Result<bool, Self::Error> {
        let _ = passing;
        Ok(false)
    }

    /// Notes when the next packet starts on the wire under `mark`, see [MessageTx::mark](crate::MessageTx::mark).
    /// Nothing by default, for media that can't tell.
    fn mark(&mut self, mark: u8) {
        let _ = mark;
    }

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

    /// Whether [write_message](Self::write_message) takes the messages, on a medium that is a stream of bytes: the
    /// server's framer then stays empty, and only the hello goes to [write_packet](Self::write_packet).
    const WHOLE_MESSAGES: bool = false;

    /// Write one message with its head, checksum and tail, never split, blocking as `write_packet` does. `false` when it
    /// is too long for the head; nothing is written then. Called only with [WHOLE_MESSAGES](Self::WHOLE_MESSAGES).
    fn write_message(&mut self, kind: u8, message: &[u8]) -> Result<bool, Self::Error> {
        let _ = (kind, message);
        Ok(false)
    }
}

/// A medium whose writes end in time, which `with_lifecycle` of the blocking [Server] asks for: a host that no longer
/// reads must not hold up the safe state (SRV-118).
///
/// Implement it for the [PacketSink], or for the driver under a [CanSink](crate::can::CanSink) or
/// [BlockingUartSink](crate::uart::BlockingUartSink). It has no default on purpose: a driver that can wait keeps the
/// limit and fails a write that takes longer, one that never waits has an empty body and says why.
pub trait LimitWait {
    /// When a write that still waits has to fail, on the clock that the server's `now` is of, `None` for as long as the
    /// driver likes. It counts for all packets that follow, until the server calls it again: before each of them, for
    /// a hold can end sooner by then. A packet that needs no wait still goes out after `until`.
    fn limit_wait(&mut self, until: Option<Instant>);

    /// The time now on the same clock, asked before and after a write: what the writes take counts against
    /// [SENDS_MAX](crate::lifecycle::SENDS_MAX). `None` for a driver that never waits.
    fn now(&self) -> Option<Instant>;
}

/// A blocking [PacketSink] of a medium that numbers its hosts: `K` is the key of one ([Senders::Host]). Each sink is
/// one for `()`, the only host of a medium with one at a time.
pub trait SwitchTo<K>: PacketSink {
    /// The packets that follow go to `to`.
    fn switch_to(&mut self, to: K);

    /// The session is up with this host, or down (`None`): where urgent events go. Nothing by default.
    fn set_session(&mut self, host: Option<(ConnectionId, K)>) {
        let _ = host;
    }
}

impl<P: PacketSink> SwitchTo<()> for P {
    #[inline(always)]
    fn switch_to(&mut self, _to: ()) {}
}

/// Urgent events sent in one [Server::poll] (TR-35), so that interrupts which push them can't keep it from returning.
const URGENT_MAX: usize = 16;

/// How the senders of a medium are told apart: `()` with one host at a time, a
/// [CanSource](crate::can::CanSource) on CAN.
pub trait Senders {
    /// What a sender's frames are put together by.
    type Key: FrameKey<Session = Self::Host>;
    /// What its session is known by.
    type Host: SessionKey;

    /// See [PacketSource::session_started](crate::transport::PacketSource::session_started).
    fn session_started(&mut self, _sender: Self::Key) {}
}

impl Senders for () {
    type Key = ();
    type Host = ();
}

/// Blocking device server, see the [module docs](self). Same as the async [Server](crate::Server), several media
/// are served by one server per medium, each tagged with [with_medium](Self::with_medium).
///
/// It serves one host at a time. On a medium that numbers its senders ([on_bus](Self::on_bus)) that is the host whose
/// hello came last, and a Chorus node (`with_chorus`) serves the requests of the bus beside it.
///
/// * `S` tells the medium's senders apart, `N` is for how many of them messages split over several frames are put
///   together at a time.
/// * `H` is the Chorus node.
pub struct Server<
    'a,
    P: PacketSink,
    M = (),
    Q = NoTimed,
    H = NoChorus,
    S: Senders = (),
    const N: usize = 1,
> {
    rx: RxFramer<'a, P::Framing, S::Key, N>,
    core: Core<'a, P, M, Q, H, S>,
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
            rx: RxFramer::<P::Framing>::new(rx_assembly_buf),
            core: Core {
                link: DeviceLink::new(config, max_message_len),
                out: Out::new(sink, tx_frame_buf),
                source: (),
                scratch,
                event_scratch,
                medium: (),
                timed: NoTimed,
                bus: NoChorus,
            },
        }
    }

    /// A server on a medium that numbers its senders, told apart by `source`: a
    /// [CanSource](crate::can::CanSource)`<()>`, whose frames are pushed in with [on_can_frame](Server::on_can_frame).
    ///
    /// `rx_assembly_buf` holds `N` messages, of as many senders at a time, and one maximum packet; the rest is as for
    /// [new](Self::new).
    ///
    /// Call [on_transport_up](Self::on_transport_up) once the controller is on the bus, and again when
    /// [is_transport_up](Self::is_transport_up) says that a failed write took the medium down.
    pub fn on_bus<S: Senders, const N: usize>(
        config: LinkConfig<'a>,
        sink: P,
        source: S,
        tx_frame_buf: &'a mut [u8],
        rx_assembly_buf: &'a mut [u8],
        scratch: &'a mut [u8],
        event_scratch: &'a mut [u8],
    ) -> Server<'a, P, (), NoTimed, NoChorus, S, N> {
        let slot_len = rx_assembly_buf.len().saturating_sub(tx_frame_buf.len()) / N;
        Server {
            rx: RxFramer::<P::Framing, S::Key, N>::with_slots(rx_assembly_buf, slot_len),
            core: Core {
                link: DeviceLink::keyed(config, slot_len),
                out: Out::new(sink, tx_frame_buf),
                source,
                scratch,
                event_scratch,
                medium: (),
                timed: NoTimed,
                bus: NoChorus,
            },
        }
    }
}

impl<'a, P: PacketSink, M: Copy, Q, H, S: Senders, const N: usize> Server<'a, P, M, Q, H, S, N> {
    /// Tag this server with a medium, it is passed to every handler in `wire_weaver::Context`.
    pub fn with_medium<M2: Copy>(self, medium: M2) -> Server<'a, P, M2, Q, H, S, N> {
        self.change(|_, timed, bus| (medium, timed, bus))
    }

    /// Serves requests by priority (SRV-44) from `queue`, a `static` of the firmware. What is fed in then only takes
    /// them in, and [poll_timed](Self::poll_timed) serves one: call it after everything that was received is fed in,
    /// and at [timed_timeout](Self::timed_timeout), which is due as long as one waits.
    ///
    /// One that doesn't fit makes those before it run at once. Requests of the bus (`with_chorus`) don't wait.
    /// [with_timed](Server::with_timed) comes first.
    #[cfg(feature = "waiting")]
    pub fn with_waiting<const SLOTS: usize, const BYTES: usize>(
        self,
        queue: &'a mut crate::waiting::RequestQueue<SLOTS, BYTES>,
    ) -> Server<'a, P, M, crate::waiting::Waiting<'a, Q, SLOTS, BYTES>, H, S, N>
    where
        Q: TimedRequests,
    {
        self.change(|medium, timed, bus| (medium, crate::waiting::Waiting::new(queue, timed), bus))
    }

    /// Lets programs hold levels of the API (SRV-118) with `holds`, a `static` of the firmware that every server of
    /// the device gets, as `Server::with_lifecycle` of the async server does. Comes after
    /// [with_timed](Server::with_timed) and `with_waiting`.
    ///
    /// Every server with `holds` runs at one priority on one core: while a safe value is written the
    /// [gate](crate::lifecycle::Holds::gate) is open for this write, and a server that preempts it there passes too.
    ///
    /// The safe state needs [poll_timed](Self::poll_timed) at [timed_timeout](Self::timed_timeout), also while the
    /// medium is down. Call it only after everything that was received is fed in: a hold whose time is over ends
    /// there, and a sign of life that still waits would come too late.
    ///
    /// A handler that blocks holds up the safe state. Ask for [timed_timeout](Self::timed_timeout) again whenever the
    /// loop comes around: another server of the device can have got a hold since.
    ///
    /// The sink says how it keeps a write from waiting too long, see [LimitWait].
    #[cfg(feature = "lifecycle")]
    pub fn with_lifecycle(
        self,
        holds: &'static dyn crate::lifecycle::HoldTable,
    ) -> Server<'a, P, M, crate::lifecycle::WithHolds<Q>, H, S, N>
    where
        P: LimitWait,
        Q: TimedRequests,
    {
        let mut server = self.change(|medium, timed, bus| {
            (medium, crate::lifecycle::WithHolds::new(holds, timed), bus)
        });
        let link = server.core.timed.link();
        server.core.link.use_holds(holds, link);
        server.core.out.limit = Some(Limit {
            wait: P::limit_wait,
            now: P::now,
        });
        server
    }

    /// Lets programs arm levels of the API through `ww_arming::Arming` (SRV-122), with `arms`, a `static` of the
    /// firmware that every server of the device gets, as `Server::with_arming` of the async server does. Comes after
    /// [with_timed](Server::with_timed) and `with_waiting`.
    ///
    /// The safe values need [poll_timed](Self::poll_timed) at [timed_timeout](Self::timed_timeout), also while the
    /// medium is down. Call it only after everything that was received is fed in: an arming whose time is over ends
    /// there, and a ping that still waits would come too late. Ask for the timeout again whenever the loop comes around:
    /// another server of the device can have armed a level since.
    ///
    /// [arming](crate::arming) says what else they need: above all, every write to the medium ends in time.
    ///
    /// # Panics
    ///
    /// When more than [SERVERS_MAX](crate::arming::SERVERS_MAX) servers have `arms`.
    #[cfg(feature = "arming")]
    pub fn with_arming<const PLACES: usize>(
        self,
        arms: &'static crate::arming::Arms<PLACES>,
    ) -> Server<'a, P, M, crate::arming::WithArms<Q, PLACES>, H, S, N>
    where
        Q: TimedRequests,
    {
        self.change(|medium, timed, bus| (medium, crate::arming::WithArms::new(arms, timed), bus))
    }

    /// Tells the sink before each write to give it up after `limit` (SRV-122), see [LimitWait]: a host that no longer
    /// reads can't hold up the safe values of an armed level for longer.
    ///
    /// Not needed with a sink that ends its writes itself. One without a clock of its own counts from the `now` that
    /// the server was last given.
    #[cfg(feature = "send-limit")]
    pub fn with_send_limit(mut self, limit: core::time::Duration) -> Self
    where
        P: LimitWait,
    {
        self.core.link.set_send_limit(limit);
        self.core.out.limit = Some(Limit {
            wait: P::limit_wait,
            now: P::now,
        });
        self
    }

    /// The same server with another medium, queue or node.
    fn change<M2, Q2, H2>(
        self,
        change: impl FnOnce(M, Q, H) -> (M2, Q2, H2),
    ) -> Server<'a, P, M2, Q2, H2, S, N> {
        let core = self.core;
        let (medium, timed, bus) = change(core.medium, core.timed, core.bus);
        Server {
            rx: self.rx,
            core: Core {
                link: core.link,
                out: core.out,
                source: core.source,
                scratch: core.scratch,
                event_scratch: core.event_scratch,
                medium,
                timed,
                bus,
            },
        }
    }
}

#[cfg(feature = "timed")]
impl<'a, P: PacketSink, M: Copy, H, S: Senders, const N: usize> Server<'a, P, M, NoTimed, H, S, N> {
    /// Takes requests that run at a shared time (API-66) into `queue`, a `static` of the firmware, and runs each when
    /// `shared` says its time came. Each link has its own queue. Without one such requests are refused.
    ///
    /// A request runs between two others, never inside a handler: one that takes long delays it.
    pub fn with_timed<F, const SLOTS: usize, const BYTES: usize>(
        self,
        queue: &'a mut ww_client_server::timed::AtQueue<SLOTS, BYTES>,
        shared: F,
    ) -> Server<'a, P, M, Timed<'a, F, SLOTS, BYTES>, H, S, N>
    where
        F: Fn() -> ww_client_server::timed::SharedTime,
    {
        self.change(|medium, _, bus| (medium, Timed::new(queue, shared), bus))
    }
}

#[cfg(feature = "chorus")]
impl<'a, P: PacketSink, M: Copy, Q, S: Senders<Host: NodeKey>, const N: usize>
    Server<'a, P, M, Q, NoChorus, S, N>
{
    /// Serves requests of the bus (Chorus, CBUS-3) with `node`, a `static` of the firmware, as
    /// `Server::with_chorus` of the async server does. `shared` is the device's shared clock.
    ///
    /// What the node runs or sends at a time of its own needs [poll_timed](Self::poll_timed) at
    /// [timed_timeout](Self::timed_timeout).
    pub fn with_chorus<
        F,
        const GROUPS: usize,
        const SYNCS: usize,
        const BYTES: usize,
        const AT: usize,
    >(
        self,
        node: &'a mut ww_chorus::Node<GROUPS, SYNCS, BYTES, AT>,
        shared: F,
    ) -> Server<'a, P, M, Q, Chorus<'a, F, GROUPS, SYNCS, BYTES, AT>, S, N>
    where
        F: Fn() -> ww_client_server::held::SharedTime,
    {
        self.change(|medium, timed, _| (medium, timed, Chorus::new(node, shared)))
    }
}

#[cfg(feature = "chorus")]
impl<
    'a,
    P: PacketSink + DiscoveryTx<S::Host>,
    M: Copy,
    Q,
    F: Fn() -> ww_client_server::held::SharedTime,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    T,
    S: Senders + DiscoveryRx,
    const N: usize,
> Server<'a, P, M, Q, Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, NoDiscovery, T>, S, N>
{
    /// Takes part in discovery (CBUS-2) with `discovery`, a `static` of the firmware, as `Server::with_discovery` of
    /// the async server does. `Chorus::take_event` hands the firmware what it was told to do, through
    /// [bus_mut](Self::bus_mut).
    pub fn with_discovery<'c>(
        self,
        discovery: &'a mut ww_chorus::discovery::NodeDiscovery<'c>,
    ) -> Server<'a, P, M, Q, Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, Discovering<'a, 'c>, T>, S, N>
    {
        self.change(|medium, timed, bus| (medium, timed, bus.with_discovery(discovery)))
    }
}

#[cfg(feature = "chorus")]
impl<
    'a,
    P: PacketSink + TimeTx<S::Host>,
    M: Copy,
    Q,
    F: Fn() -> ww_client_server::held::SharedTime,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    D,
    S: Senders,
    const N: usize,
> Server<'a, P, M, Q, Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D>, S, N>
{
    /// Takes part in the bus's time (CBUS-5) with `time`, a `static` of the firmware, and `clock`, the shared clock it
    /// steers, as `Server::with_time` of the async server does. The node can be the time leader when its CAN driver
    /// stamps what it sends ([BlockingCanTx::stamps_tx](crate::can::BlockingCanTx::stamps_tx)).
    pub fn with_time<B: ww_chorus::time::BusClock>(
        self,
        time: &'a mut ww_chorus::time::NodeTime,
        clock: B,
    ) -> Server<'a, P, M, Q, ChorusTiming<'a, F, GROUPS, SYNCS, BYTES, AT, D, B>, S, N> {
        self.change(|medium, timed, bus| (medium, timed, bus.with_time(time, clock)))
    }
}

#[cfg(feature = "schedule")]
impl<
    'a,
    P: PacketSink + crate::chorus::SlotTx<S::Host>,
    M: Copy,
    Q,
    F: Fn() -> ww_client_server::held::SharedTime,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    D,
    T: crate::chorus::Time,
    S: Senders,
    const N: usize,
> Server<'a, P, M, Q, Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D, T>, S, N>
{
    /// Sends the node's values in its slots of the bus's schedule (CBUS-23), after `with_time`, as
    /// `Server::with_schedule` of the async server does.
    ///
    /// It doesn't compile with a CAN driver that can't hold frames back
    /// ([BlockingCanTx::IS_SCHEDULED](crate::can::BlockingCanTx::IS_SCHEDULED)).
    pub fn with_schedule<const OWN: usize, K: crate::can::schedule::SlotCounting>(
        self,
        schedule: &'static crate::can::schedule::Schedule<OWN, K>,
    ) -> Server<
        'a,
        P,
        M,
        Q,
        crate::chorus::ChorusSlotted<'a, F, GROUPS, SYNCS, BYTES, AT, D, T, OWN, K>,
        S,
        N,
    > {
        const {
            assert!(
                P::IS_SCHEDULED,
                "the CAN driver holds no frames back: slots need its `CanHold`"
            )
        };
        self.change(|medium, timed, bus| (medium, timed, bus.with_schedule(schedule)))
    }
}

#[cfg(feature = "chorus")]
impl<'a, P: PacketSink, M: Copy, Q, H, S: Senders<Host: NodeKey>, const N: usize>
    Server<'a, P, M, Q, H, S, N>
where
    H: BusRequests<S::Host> + Member,
{
    /// Takes bulk transfers (CBUS-7) with `receiver`, a `static` of the firmware, and `writer`, which puts the chunks
    /// where they belong, as `Server::with_bulk` of the async server does. Comes last, after `with_chorus`,
    /// `with_discovery` and `with_time`. The receive buffer must hold a chunk and 8 bytes more.
    pub fn with_bulk<W: ww_chorus::bulk::BulkWriter, const WORDS: usize>(
        self,
        receiver: &'a mut ww_chorus::bulk::BulkReceiver<WORDS>,
        writer: W,
    ) -> Server<'a, P, M, Q, Bulking<'a, H, W, WORDS>, S, N> {
        self.change(|medium, timed, bus| (medium, timed, Bulking::new(bus, receiver, writer)))
    }
}

impl<'a, P: PacketSink, M: Copy, Q: TimedRequests> Server<'a, P, M, Q> {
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
        let frame = ReceivedFrame {
            len: packet.len(),
            key: (),
            out_of_band,
            gap: false,
        };
        self.on_received(now, packet, frame, Addressed::DEVICE, backend)
    }

    /// Feed a whole message, for media that do not need [ww_framer] (the framer is not used then).
    pub fn on_message<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        now: Instant,
        kind: u8,
        message: &[u8],
        backend: &mut B,
    ) -> Option<LinkEvent> {
        self.core
            .receive(now, (), Addressed::DEVICE, kind, message, backend)
    }
}

impl<'a, P, M, Q, H, S, const N: usize> Server<'a, P, M, Q, H, S, N>
where
    P: SwitchTo<S::Host>,
    M: Copy,
    Q: TimedRequests,
    H: BusRequests<S::Host> + BusMedium<S::Host, P, S>,
    S: Senders,
{
    pub fn medium(&self) -> M {
        self.core.medium
    }

    pub fn link(&self) -> &DeviceLink<'a, S::Host> {
        &self.core.link
    }

    pub fn is_up(&self) -> bool {
        self.core.link.is_up()
    }

    /// Whether the medium is usable: from [on_transport_up](Self::on_transport_up) until
    /// [on_transport_down](Self::on_transport_down) or a write that failed. Nothing is served or sent while it is not.
    pub fn is_transport_up(&self) -> bool {
        self.core.link.is_transport_up()
    }

    pub fn sink_mut(&mut self) -> &mut P {
        &mut self.core.out.sink
    }

    /// What tells the medium's senders apart, e.g. for the frames a CAN controller lost
    /// ([count_rx_lost](crate::can::CanSource::count_rx_lost)).
    pub fn source_mut(&mut self) -> &mut S {
        &mut self.core.source
    }

    /// The Chorus node, given with `with_chorus`.
    pub fn bus_mut(&mut self) -> &mut H {
        &mut self.core.bus
    }

    /// Medium became usable (e.g., USB configured by the host).
    pub fn on_transport_up(&mut self, now: Instant) {
        self.rx.reset();
        self.core.out.framer.reset();
        self.core.link.on_transport_up(now);
        if H::SERVES {
            self.core.bus.clear();
            // discovery puts the node's address on the medium before anything goes out
            self.core.transmit_bus(now);
            self.core.rearm_bus(now);
        }
    }

    /// Medium went down.
    pub fn on_transport_down(&mut self) -> Option<LinkEvent> {
        self.core.link.on_transport_down();
        self.core.bus.clear();
        self.core.link_event()
    }

    /// Feed a frame of the sender in `frame`, `packet` being its bytes, sent to `addressed`: all messages it completes
    /// are processed right away.
    pub(crate) fn on_received<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        now: Instant,
        packet: &[u8],
        frame: ReceivedFrame<S::Key, OutOfBand<P::Framing>>,
        addressed: Addressed,
        backend: &mut B,
    ) -> Option<LinkEvent> {
        use ww_link::Framing;
        let ReceivedFrame {
            len,
            key,
            out_of_band,
            gap,
        } = frame;
        let packet = packet.get(..len)?;
        // every packet is checked for a hello before the framer sees it, see `FramedRx`
        if let Some(hello) = P::Framing::find_hello(packet) {
            self.rx.restart(key);
            self.source_mut().session_started(key);
            let kind = ww_link::Kind::Hello as u8;
            let hello = hello.to_bytes();
            return self
                .core
                .receive(now, key.session(), addressed, kind, &hello, backend);
        }
        if gap {
            self.rx.abort(key);
        }
        if self.rx.stage_with(key, out_of_band, packet).is_err() {
            // only possible if a sender sent a message larger than advertised
            warn!("rx assembly buffer overflow, dropping partial message");
            self.rx.reset();
            _ = self.rx.stage_with(key, out_of_band, packet);
        }
        let mut event = None;
        loop {
            self.rx.reassemble();
            let Some((key, kind, message)) = self.rx.keyed_message() else {
                break;
            };
            let host = key.session();
            let change = self
                .core
                .receive(now, host, addressed, kind, message, backend);
            event = change.or(event);
            // a medium without a hello frame of its own (CAN) sends it as any other message
            if kind == ww_link::Kind::Hello as u8 {
                self.source_mut().session_started(key);
            }
        }
        event
    }

    /// Advance timers: flush accumulated data, send pings, detect a silent host.
    /// Call at least at [Self::poll_timeout], calling more often is harmless.
    pub fn poll(&mut self, now: Instant) -> Option<LinkEvent> {
        self.core.link.handle_timeout(now);
        self.core.finish(now)
    }

    /// Runs the requests whose shared time came (API-66), those of the bus too, one that waits for its turn
    /// (`with_waiting`), and sends what a Chorus node has to say by itself: call it next to [Self::poll], and at
    /// [Self::timed_timeout]. A server without `with_timed`, `with_waiting` and `with_chorus` has nothing of these.
    ///
    /// With `with_lifecycle` it also ends the holds whose time is over, and goes on with the safe states.
    pub fn poll_timed<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        now: Instant,
        backend: &mut B,
    ) -> Option<LinkEvent> {
        if Q::HOLDS {
            self.core.timed.expire(now, false);
        }
        // the dispatcher's frame only when it has work
        if Q::TURNS && self.core.timed.waits() {
            self.core.run(now, Arrived::Turn, backend);
        } else if self.core.is_due(now) {
            self.core.run(now, Arrived::Nothing, backend);
        }
        self.core.finish(now)
    }

    /// When [Self::poll_timed] needs to be called next, None while nothing waits for its time. Long past when a
    /// request waits for its turn.
    pub fn timed_timeout(&self) -> Option<Instant> {
        if Q::TURNS && self.core.timed.waits() {
            return Some(Instant::from_micros(0));
        }
        earliest(self.core.timed.wake(), self.core.bus_wake())
    }

    /// When [Self::poll] needs to be called next, None if only incoming packets matter.
    pub fn poll_timeout(&self) -> Option<Instant> {
        self.core.link.poll_timeout()
    }

    /// Send stream updates or deferred replies from outside of request handling, e.g., with generated
    /// `stream_data_ser().<name>_send_blocking(&value, &mut server.sink(now))`. Messages share frames within
    /// the accumulation window, a deferred reply (`<method>_send_return_blocking`) to an urgent request goes out at
    /// once (SRV-42), as one to a request of the bus does; [Sink::flush] sends what was written so far now.
    pub fn sink(
        &mut self,
        now: Instant,
    ) -> EventWriter<'_, Sink<'_, 'a, P, S::Host, H::Later<'_>>> {
        let core = &mut self.core;
        let (_, later) = H::split(core.scratch, core.bus.answers());
        let ctx = Ctx {
            link: &mut core.link,
            out: &mut core.out,
            now,
        };
        EventWriter::new(Sink { ctx, later }, core.event_scratch)
    }

    /// Send a data message (serialized `ww_client_server::Event`).
    pub fn send(&mut self, now: Instant, message: &[u8]) -> Result<(), SendError> {
        let (mut ctx, _) = self.core.parts(now);
        ctx.send_message(Priority::NORMAL, message)
    }

    /// Tell the host that the device is going away and send it out right away.
    pub fn disconnect(&mut self, now: Instant, reason: ww_link::DisconnectReason) {
        self.core.link.disconnect(reason);
        let (mut ctx, scratch) = self.core.parts(now);
        ctx.drain_transmit(scratch);
    }
}

/// What happens to the whole device (SRV-118).
#[cfg(feature = "lifecycle")]
impl<'a, P, M, Q, H, S, const N: usize> Server<'a, P, M, crate::lifecycle::WithHolds<Q>, H, S, N>
where
    P: SwitchTo<S::Host>,
    M: Copy,
    Q: TimedRequests,
    H: BusRequests<S::Host> + BusMedium<S::Host, P, S>,
    S: Senders,
{
    /// The device started: writes the `start` values of every level, a parent's before its children's. Call it on one
    /// of the device's servers, before the loop and before any medium is up.
    ///
    /// Until then the levels are open. After [on_going_down](Self::on_going_down) without a restart (an update that
    /// failed) it opens them again.
    pub fn on_device_start<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        now: Instant,
        start: wire_weaver::lifecycle::Start,
        backend: &mut B,
    ) {
        let event = wire_weaver::lifecycle::Event::Start(start);
        self.device_action(event, || now, backend);
    }

    /// The device is about to restart or lose power: ends every hold, brings every level to its safe state, and
    /// returns when that is done, at the latest at the limits of their steps, which it spins for on `now`, the
    /// device's clock. Call it on one of the device's servers, before [disconnect](Self::disconnect) and the reset.
    ///
    /// The levels stay closed until [on_device_start](Self::on_device_start).
    pub fn on_going_down<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        why: wire_weaver::lifecycle::GoingDown,
        now: impl Fn() -> Instant,
        backend: &mut B,
    ) {
        let event = wire_weaver::lifecycle::Event::GoingDown(why);
        self.device_action(event, now, backend);
    }
}

/// What happens to the whole device, with armed levels (SRV-122).
#[cfg(feature = "arming")]
impl<'a, P, M, Q, H, S, const N: usize, const PLACES: usize>
    Server<'a, P, M, crate::arming::WithArms<Q, PLACES>, H, S, N>
where
    P: SwitchTo<S::Host>,
    M: Copy,
    Q: TimedRequests,
    H: BusRequests<S::Host> + BusMedium<S::Host, P, S>,
    S: Senders,
{
    /// The device started: writes the `start` values of every level. Call it on one of the device's servers, before
    /// the loop and before any medium is up.
    ///
    /// Until then the levels are open. After [on_going_down](Self::on_going_down) without a restart (an update that
    /// failed) it opens them again.
    pub fn on_device_start<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        now: Instant,
        start: wire_weaver::lifecycle::Start,
        backend: &mut B,
    ) {
        let event = wire_weaver::lifecycle::Event::Start(start);
        self.device_action(event, || now, backend);
    }

    /// The device is about to restart or lose power: ends every arming, writes the safe values of every level, and
    /// returns when that is done, at the latest at the limits of their steps, which it spins for on `now`, the
    /// device's clock. Call it on one of the device's servers, before [disconnect](Self::disconnect) and the reset.
    ///
    /// The levels stay closed until [on_device_start](Self::on_device_start).
    pub fn on_going_down<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        why: wire_weaver::lifecycle::GoingDown,
        now: impl Fn() -> Instant,
        backend: &mut B,
    ) {
        let event = wire_weaver::lifecycle::Event::GoingDown(why);
        self.device_action(event, now, backend);
    }
}

#[cfg(feature = "safe-levels")]
impl<'a, P, M, Q, H, S, const N: usize> Server<'a, P, M, Q, H, S, N>
where
    P: SwitchTo<S::Host>,
    M: Copy,
    Q: TimedRequests,
    H: BusRequests<S::Host> + BusMedium<S::Host, P, S>,
    S: Senders,
{
    fn device_action<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        event: wire_weaver::lifecycle::Event,
        clock: impl Fn() -> Instant,
        backend: &mut B,
    ) {
        self.core.timed.begin(event, clock(), backend.levels());
        while let Some(at) = self.core.timed.device_wake() {
            let now = clock();
            if at <= now {
                self.core.run(now, Arrived::Device, backend);
            }
        }
    }
}

/// A [Server] without its rx framer, so that a received message can be borrowed from that one while it is served.
struct Core<'a, P: PacketSink, M, Q, H, S: Senders> {
    link: DeviceLink<'a, S::Host>,
    out: Out<'a, P, S::Host>,
    source: S,
    scratch: &'a mut [u8],
    event_scratch: &'a mut [u8],
    medium: M,
    timed: Q,
    bus: H,
}

impl<'a, P, M, Q, H, S> Core<'a, P, M, Q, H, S>
where
    P: SwitchTo<S::Host>,
    M: Copy,
    Q: TimedRequests,
    H: BusRequests<S::Host> + BusMedium<S::Host, P, S>,
    S: Senders,
{
    /// Takes a message of `host` and serves what it asks for.
    fn receive<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        now: Instant,
        host: S::Host,
        addressed: Addressed,
        kind: u8,
        message: &[u8],
        backend: &mut B,
    ) -> Option<LinkEvent> {
        if Q::HOLDS {
            if !self.link.is_transport_up() {
                // a write was given up: a sign of life that arrived before still counts
                self.timed
                    .sign(kind, message, now, backend.levels(), self.scratch);
            }
            self.answer_dropped(now);
        }
        // ends: each turn takes one out of the queue
        while Q::TURNS && self.timed.turn_before(kind, message) {
            self.run(now, Arrived::Turn, backend);
        }
        let is_call = kind == ww_link::Kind::Data1 as u8;
        let of_bus = H::SERVES && (is_call || matches!(addressed.to, Destination::Group(_)));
        let arrived = if H::SERVES && is_call {
            // no session: the caller needn't have one (CBUS-3)
            if !self.link.is_transport_up() {
                warn!("message received while transport is down, ignoring");
                return None;
            }
            let reply = self
                .bus
                .receive(now, host, addressed, message, self.event_scratch);
            reply.map_or(Arrived::Nothing, |reply| {
                Arrived::Reply(InScratch::new(reply))
            })
        } else if of_bus {
            debug!("a message of kind {} to a group, dropped", kind);
            Arrived::Nothing
        } else {
            #[cfg(feature = "safe-levels")]
            if Q::HOLDS {
                let holds = self.timed.holds_on(self.link.connection());
                self.link.set_holds(holds);
            }
            let mut ctx = Ctx {
                link: &mut self.link,
                out: &mut self.out,
                now,
            };
            ctx.receive(host, kind, message, &mut self.timed, backend, self.scratch)
                .map_or(Arrived::Nothing, Arrived::Request)
        };
        // a ping of a program is answered by now: it comes often, and doesn't need the dispatcher's frame (SRV-122)
        let is_served = Q::HOLDS && !of_bus && matches!(arrived, Arrived::Nothing);
        if !is_served || self.is_due(now) {
            self.run(now, arrived, backend);
        }
        if Q::HOLDS {
            self.timed.expire(now, true);
        }
        self.finish(now)
    }

    /// Whether [run](Self::run) has something to do though nothing arrived: the way of a level to its safe values, or
    /// a request whose time came. One that waits for its turn doesn't count.
    fn is_due(&self, now: Instant) -> bool {
        let is_over = |wake: Option<Instant>| wake.is_some_and(|wake| wake <= now);
        Q::HOLDS && is_over(self.timed.wake()) || self.timed.due() || is_over(self.bus_wake())
    }

    /// Answers the requests that waited for a level whose hold ended: they never run (SRV-118).
    fn answer_dropped(&mut self, now: Instant) {
        let mut ctx = Ctx {
            link: &mut self.link,
            out: &mut self.out,
            now,
        };
        ctx.answer_dropped(
            &mut self.timed,
            &mut self.bus,
            self.scratch,
            self.event_scratch,
        );
    }

    /// Serves what `arrived`, then the requests of the bus and the ones whose shared time came.
    fn run<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        now: Instant,
        arrived: Arrived<'_, S::Host>,
        backend: &mut B,
    ) {
        // the safe values go before the answers, see `dispatch`
        if Q::HOLDS && !matches!(arrived, Arrived::Nothing | Arrived::Device) {
            self.answer_dropped(now);
        }
        let mut ctx = Ctx {
            link: &mut self.link,
            out: &mut self.out,
            now,
        };
        let scratch = Scratch {
            reply: self.scratch,
            event: self.event_scratch,
        };
        ctx.dispatch(
            arrived,
            &mut self.timed,
            &mut self.bus,
            backend,
            self.medium,
            scratch,
        );
    }

    /// Writes out what the Chorus node and the link core want to send, and follows the link's state.
    fn finish(&mut self, now: Instant) -> Option<LinkEvent> {
        self.transmit_bus(now);
        let (mut ctx, scratch) = self.parts(now);
        if P::URGENT && !ctx.link.is_up() {
            // before the link's own frames, which urgent events would go ahead of
            ctx.out.sink.set_session(None);
        }
        ctx.drain_transmit(scratch);
        if P::URGENT {
            ctx.send_urgent();
        }
        let event = self.link_event();
        self.timed.rearm(now);
        self.rearm_bus(now);
        event
    }

    /// What the node sends by itself: the bus's time (CBUS-5), heartbeats, its call for an id, replies (CBUS-2).
    fn transmit_bus(&mut self, now: Instant) {
        if !H::SENDS {
            return;
        }
        while self.link.is_transport_up() {
            let sink = &mut self.out.sink;
            let Some(message) =
                self.bus
                    .poll_transmit(now, sink, &mut self.source, self.event_scratch)
            else {
                return;
            };
            let mut ctx = Ctx {
                link: &mut self.link,
                out: &mut self.out,
                now,
            };
            ctx.send_reply(message);
        }
    }

    /// Works out when the node has something to do next. Without the medium it does nothing, and what waited for its
    /// time is forgotten.
    fn rearm_bus(&mut self, now: Instant) {
        if !H::SERVES {
            return;
        }
        if self.link.is_transport_up() {
            self.bus.rearm(now);
        } else {
            self.bus.clear();
        }
    }

    /// When the node has something to do next.
    fn bus_wake(&self) -> Option<Instant> {
        if H::SERVES && self.link.is_transport_up() {
            self.bus.wake()
        } else {
            None
        }
    }

    /// The link's state change, if any: what waits for its time came over the link before it, so it goes.
    fn link_event(&mut self) -> Option<LinkEvent> {
        let event = self.link.poll_event();
        if event.is_some() {
            self.timed.clear();
        }
        event
    }

    fn parts(&mut self, now: Instant) -> (Ctx<'_, 'a, P, S::Host>, &mut [u8]) {
        (
            Ctx {
                link: &mut self.link,
                out: &mut self.out,
                now,
            },
            self.scratch,
        )
    }
}

/// The methods of [LimitWait], for a server whose sink need not have them without holds.
#[cfg(any(feature = "lifecycle", feature = "send-limit"))]
struct Limit<P> {
    wait: fn(&mut P, Option<Instant>),
    now: fn(&P) -> Option<Instant>,
}

/// The transmit side of a [Server], and the host it sends to.
struct Out<'a, P: PacketSink, K> {
    framer: TxFramer<'a, P::Framing>,
    /// The priority of the frame being filled, for a sink that [uses it](PacketSink::USES_PRIORITY).
    priority: Priority,
    sink: P,
    /// The host packets go to, `None` before the first message and after one for the bus. A medium with one host at
    /// a time never switches.
    to: Option<K>,
    /// The frame count of the session, while packets go elsewhere.
    host: FrameCtx,
    /// [LimitWait] of the sink, once the server has holds or a limit of its own.
    #[cfg(any(feature = "lifecycle", feature = "send-limit"))]
    limit: Option<Limit<P>>,
}

impl<'a, P: PacketSink, K> Out<'a, P, K> {
    fn new(sink: P, frame_buf: &'a mut [u8]) -> Self {
        Out {
            framer: TxFramer::<P::Framing>::new(frame_buf),
            priority: Priority::NORMAL,
            sink,
            to: None,
            host: FrameCtx::default(),
            #[cfg(any(feature = "lifecycle", feature = "send-limit"))]
            limit: None,
        }
    }
}

/// Reply and event scratch buffers.
struct Scratch<'s> {
    reply: &'s mut [u8],
    event: &'s mut [u8],
}

/// What a received message left to do.
enum Arrived<'m, K> {
    Nothing,
    /// Nothing, and only the action of the whole device goes on (SRV-118).
    #[cfg_attr(
        not(feature = "safe-levels"),
        expect(dead_code, reason = "of the holds")
    )]
    Device,
    /// A request of the session.
    Request(&'m [u8]),
    /// The request whose turn it is, of those that wait (SRV-44).
    Turn,
    /// A reply for the bus, in the event scratch.
    Reply(InScratch<K>),
}

/// A request to serve.
struct Call<'r> {
    origin: CallContext,
    request: &'r [u8],
    /// Its reply stays in the scratch: of the bus (CBUS-3), whose node takes it, or a write of the holds.
    reply_stays: bool,
}

/// Everything but the rx framer and scratch, so that a received message and scratch can be borrowed
/// at the same time.
struct Ctx<'s, 'a, P: PacketSink, K> {
    link: &'s mut DeviceLink<'a, K>,
    out: &'s mut Out<'a, P, K>,
    now: Instant,
}

impl<'a, P: SwitchTo<K>, K: SessionKey> Ctx<'_, 'a, P, K> {
    /// Takes a message to the link, and returns the request in it that is to be served now: not one that waits for
    /// its time (API-66), which is answered here.
    fn receive<'m, B: WireWeaverApiBackend, Q: TimedRequests>(
        &mut self,
        host: K,
        kind: u8,
        message: &'m [u8],
        timed: &mut Q,
        backend: &mut B,
        scratch: &mut [u8],
    ) -> Option<&'m [u8]> {
        match self.link.handle_message_from(self.now, host, kind, message) {
            Some(Received::Data(request)) => {
                if Q::HOLDS
                    && let Some(answer) = timed.hold_arrived(
                        request,
                        self.link.connection(),
                        self.now,
                        backend.levels(),
                        scratch,
                    )
                {
                    self.answer(crate::request_priority(request), answer);
                    return None;
                }
                match timed.arrived(request, self.link.connection(), scratch) {
                    None if timed.keep(request, self.link.connection()) => {}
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
                    if self.write_to_host(kind, Priority::NORMAL, bytes).is_err() {
                        break;
                    }
                    self.link.on_data_written(self.now);
                }
            }
            None => {}
        }
        None
    }

    /// Serves what `arrived`, then the requests of the bus and the ones whose shared time came. The one call of
    /// [Self::serve] lets it be inlined: the dispatcher's frame is then the only big one on the stack (API-66).
    fn dispatch<B: WireWeaverApiBackend, Q: TimedRequests, H: BusRequests<K>>(
        &mut self,
        mut arrived: Arrived<'_, K>,
        timed: &mut Q,
        bus: &mut H,
        backend: &mut B,
        medium: B::Medium,
        scratch: Scratch<'_>,
    ) {
        // asked here, for a request of the bus borrows it while it runs
        let answers = bus.answers();
        let of_device = Q::HOLDS && matches!(arrived, Arrived::Device);
        loop {
            // a write of the holds, whose request is at the start of the reply scratch
            let mut own = None;
            let call = match core::mem::replace(&mut arrived, Arrived::Nothing) {
                Arrived::Reply(reply) => {
                    self.send_reply(reply.of(scratch.event));
                    continue;
                }
                // without a queue and a node nothing more: the one call of `serve` stays, not a loop around it
                Arrived::Request(request) if !Q::QUEUES && !H::SERVES && !Q::HOLDS => {
                    let call = self.of_session(request);
                    self.serve::<B, Q, H>(call, backend, medium, scratch, answers);
                    return;
                }
                Arrived::Request(request) => self.of_session(request),
                Arrived::Turn => match timed.next_turn() {
                    Some((connection, request))
                        if self.link.is_up() && connection == self.link.connection() =>
                    {
                        self.of_session(request)
                    }
                    // none, or its session is gone
                    _ => continue,
                },
                Arrived::Nothing | Arrived::Device => {
                    if Q::HOLDS
                        && let Some(write) =
                            timed.own_write(self.now, backend.levels(), scratch.reply)
                    {
                        own = Some((write, timed.gate()));
                        Call {
                            origin: CallContext::local(),
                            request: &[],
                            reply_stays: true,
                        }
                    } else if Q::HOLDS && {
                        // an action can have ended just now, and what waited for its level is due
                        self.answer_dropped(timed, bus, scratch.reply, scratch.event);
                        of_device
                    } {
                        break;
                    } else if let Some(next) = bus.next(scratch.event) {
                        match next {
                            BusNext::Run(origin, request) => Call {
                                origin,
                                request,
                                reply_stays: true,
                            },
                            BusNext::Reply(reply) => {
                                arrived = Arrived::Reply(InScratch::new(reply));
                                continue;
                            }
                        }
                    } else {
                        if !self.link.is_up() {
                            break;
                        }
                        match timed.next(scratch.reply) {
                            None => break,
                            // the link's only session changed since: the queue was cleared then, so this is not
                            // reached
                            Some(Next::Answer(connection, _) | Next::Run(connection, _))
                                if connection != self.link.connection() =>
                            {
                                continue;
                            }
                            Some(Next::Answer(_, answer)) => {
                                self.answer(Priority::NORMAL, answer);
                                continue;
                            }
                            Some(Next::Run(_, request)) => self.of_session(request),
                        }
                    }
                }
            };
            let of_bus = call.reply_stays;
            let own_len = own.map_or(0, |(write, _)| write.request_len());
            let (own_request, reply) = scratch.reply.split_at_mut(own_len);
            let call = Call {
                request: if own.is_some() {
                    own_request
                } else {
                    call.request
                },
                ..call
            };
            let parts = Scratch {
                reply,
                event: &mut *scratch.event,
            };
            // closed levels take the holds' own writes, and nothing else runs in between
            if let Some((_, gate)) = own {
                gate.set_own(true);
            }
            let reply = self.serve::<B, Q, H>(call, backend, medium, parts, answers);
            if let Some((_, gate)) = own {
                gate.set_own(false);
            }
            if let Some((write, _)) = own {
                let (request, rest) = scratch.reply.split_at(write.request_len());
                timed.written(write, request, rest.get(reply).unwrap_or_default());
                continue;
            }
            if H::SERVES && of_bus {
                let reply = scratch.reply.get(reply).unwrap_or_default();
                if let Some(reply) = bus.answered(reply, scratch.event) {
                    arrived = Arrived::Reply(InScratch::new(reply));
                }
            }
        }
    }

    /// Answers the requests that waited for a level whose hold ended, those of the bus too: they never run (SRV-118).
    fn answer_dropped<Q: TimedRequests, H: BusRequests<K>>(
        &mut self,
        timed: &mut Q,
        bus: &mut H,
        scratch: &mut [u8],
        event_scratch: &mut [u8],
    ) {
        while let Some((dropped, answer)) =
            timed.next_dropped(&mut |gone| bus.forget_if(gone), scratch)
        {
            if self.link.is_up() && self.link.connection() == dropped.connection {
                self.answer(dropped.priority, answer);
            } else if let Some(reply) = bus.dropped(dropped, answer, event_scratch) {
                self.send_reply(reply);
            }
        }
    }

    /// The call of a request of the current session.
    fn of_session<'r>(&self, request: &'r [u8]) -> Call<'r> {
        let peer = self.link.host().map_or(Peer::Unknown, |host| host.peer());
        Call {
            origin: CallContext::new(0)
                .with_peer(peer)
                .with_connection(self.link.connection()),
            request,
            reply_stays: false,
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

    /// Serve one request: the events the backend's handlers send, then the reply. Returns where the reply to a
    /// request of the bus, or to a write of the holds, is in the reply scratch. `answers` is [BusRequests::answers].
    fn serve<B: WireWeaverApiBackend, Q: TimedRequests, H: BusRequests<K>>(
        &mut self,
        call: Call<'_>,
        backend: &mut B,
        medium: B::Medium,
        scratch: Scratch<'_>,
        answers: bool,
    ) -> Range<usize> {
        let Scratch {
            reply: scratch,
            event: event_scratch,
        } = scratch;
        let (base, size) = (scratch.as_ptr() as usize, scratch.len());
        let (scratch, later) = H::split(scratch, answers);
        let IntoMount {
            request,
            scratch,
            is_too_long,
        } = crate::into_mount(call.request, scratch, |request, buf| {
            backend.global_into_mount(request, buf)
        });
        // the events the handlers send go out at once, then the reply
        let reply = if is_too_long {
            Ok(crate::too_long_for_mount_reply(request, scratch))
        } else {
            let mut sink = Sink {
                ctx: self.reborrow(),
                later,
            };
            let events = EventBuffer::with_blocking_sink(event_scratch, &mut sink);
            let reply =
                backend.process_bytes(&call.origin, &mut events.queue(), medium, request, scratch);
            let refused = events.refused();
            if refused != 0 {
                warn!("{} events of a handler not sent", refused);
            }
            reply
        };
        let reply = match reply {
            Ok(reply) => reply,
            Err(e) => {
                error!("process_bytes failed: {:?}", e);
                let Some(reply) = crate::generic_error_reply(request, scratch) else {
                    return 0..0;
                };
                reply
            }
        };
        if (H::SERVES || Q::HOLDS) && call.reply_stays {
            return crate::sub_range(base, size, reply).map_or(0..0, |(at, len)| at..at + len);
        }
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
        // the reply to an urgent request goes out at once, the rest within the window (CLT-50)
        if priority.is_urgent() {
            self.link.flush_now();
        }
        0..0
    }

    fn reborrow(&mut self) -> Ctx<'_, 'a, P, K> {
        Ctx {
            link: self.link,
            out: self.out,
            now: self.now,
        }
    }

    fn send_message(&mut self, priority: Priority, message: &[u8]) -> Result<(), SendError> {
        self.link.check_send(message.len())?;
        self.link.check_time(self.now)?;
        self.write_to_host(DeviceLink::data_kind(), priority, message)?;
        self.link.on_data_written(self.now);
        Ok(())
    }

    /// Sends a node its reply at once, after flushing what the session's host is still to get. The bus has no
    /// session, so packets then go to none.
    fn send_reply(&mut self, reply: BusReply<'_, K>) {
        if self.link.is_transport_up() && self.link.check_time(self.now).is_ok() {
            // a write that failed took the transport down
            _ = self.write_reply(reply);
        }
    }

    fn write_reply(&mut self, reply: BusReply<'_, K>) -> Result<(), SendError> {
        if self.out.to.is_some() {
            self.send_frame()?;
            self.link.on_flushed(self.now);
            self.out.host = self.out.framer.frame_ctx();
            self.out.to = None;
        }
        self.out.framer.continue_at(FrameCtx::default());
        self.out.sink.switch_to(reply.to);
        if let Some(mark) = reply.mark {
            // the frame it starts is the next one: nothing else waits in the framer
            self.out.sink.mark(mark);
        }
        self.write_message(ww_link::Kind::Data1 as u8, reply.priority, reply.message)?;
        self.send_frame().map(|_| ())
    }

    /// Sends what follows to the session's host, on a medium that numbers its hosts.
    fn switch_to_host(&mut self) -> Result<(), SendError> {
        if size_of::<K>() == 0 {
            return Ok(());
        }
        let Some(host) = self.link.host() else {
            return Ok(());
        };
        if self.out.to == Some(host) {
            return Ok(());
        }
        if self.out.to.is_some() {
            // the host of the session before is still to get this
            self.send_frame()?;
            self.out.host = self.out.framer.frame_ctx();
        }
        self.out.framer.continue_at(self.out.host);
        self.out.sink.switch_to(host);
        self.out.to = Some(host);
        Ok(())
    }

    fn write_to_host(
        &mut self,
        kind: u8,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), SendError> {
        self.switch_to_host()?;
        self.write_message(kind, priority, message)
    }

    fn write_message(
        &mut self,
        kind: u8,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), SendError> {
        if P::USES_PRIORITY && priority != self.out.priority {
            // a frame carries one priority: what was written goes first
            self.send_frame()?;
            self.out.priority = priority;
        }
        if P::WHOLE_MESSAGES {
            return self.write_whole(kind, message);
        }
        loop {
            match self.out.framer.write(kind, message) {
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

    /// A message to a medium that takes it as it is, past the framer.
    #[inline(always)]
    fn write_whole(&mut self, kind: u8, message: &[u8]) -> Result<(), SendError> {
        let start = self.limit_wait();
        let written = self.out.sink.write_message(kind, message);
        self.waited(start);
        match written {
            Ok(true) => Ok(()),
            Ok(false) => {
                error!("framing error: message too big");
                Err(SendError::TooBig)
            }
            Err(_) => {
                warn!("write failed, transport down");
                self.link.on_transport_down();
                Err(SendError::Transport)
            }
        }
    }

    /// The hello in the medium's frozen frame, alone and outside the framer, see `MessageTx::write_hello`.
    fn write_hello(&mut self, hello: &ww_link::Hello) -> Result<(), SendError> {
        use ww_link::Framing;
        let mut buf = [0u8; ww_link::hello::HELLO_FRAME_MAX];
        // a medium without a frozen frame, or packets too short for it: framed, see `MessageTx::write_hello`
        let len = match P::Framing::hello_frame(hello, &mut buf) {
            Some(len) if len <= self.out.framer.buf().len() => len,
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
        let start = self.limit_wait();
        let written = self.out.sink.write_packet(&buf[..len]);
        self.waited(start);
        if written.is_err() {
            warn!("write failed, transport down");
            self.link.on_transport_down();
            return Err(SendError::Transport);
        }
        Ok(())
    }

    /// Tells the medium until when it may block before a hold needs the server (SRV-118). What it returns goes to
    /// [waited](Self::waited) after the write.
    #[inline(always)]
    fn limit_wait(&mut self) -> Option<Instant> {
        #[cfg(feature = "send-limit")]
        if let Some(limit) = &self.out.limit
            && let Some(time) = self.link.send_limit()
        {
            let start = (limit.now)(&self.out.sink);
            let now = start.unwrap_or(self.now);
            let end = Some(now + time);
            #[cfg(feature = "lifecycle")]
            let end = match self.link.holds() {
                Some((holds, link)) => crate::link::earliest(end, holds.write_end(link, now).at),
                None => end,
            };
            (limit.wait)(&mut self.out.sink, end);
            return start;
        }
        #[cfg(feature = "lifecycle")]
        if let Some(limit) = &self.out.limit
            && let Some((holds, link)) = self.link.holds()
        {
            let start = (limit.now)(&self.out.sink);
            let end = holds.write_end(link, start.unwrap_or(self.now));
            (limit.wait)(&mut self.out.sink, end.at);
            return start;
        }
        None
    }

    /// The write that began at `_start` is over.
    #[inline(always)]
    fn waited(&mut self, _start: Option<Instant>) {
        #[cfg(feature = "lifecycle")]
        if let Some(start) = _start
            && let Some(limit) = &self.out.limit
            && let Some(end) = (limit.now)(&self.out.sink)
            && let Some((holds, link)) = self.link.holds()
        {
            holds.sent(link, start, end);
        }
    }

    /// Returns false if there was nothing to send.
    fn send_frame(&mut self) -> Result<bool, SendError> {
        let start = self.limit_wait();
        let out = &mut *self.out;
        let Some((len, out_of_band)) = out.framer.flush_frame() else {
            return Ok(false);
        };
        let priority = if P::USES_PRIORITY {
            out.priority
        } else {
            Priority::NORMAL
        };
        let meta = FrameMeta {
            out_of_band,
            priority,
        };
        let frame = &out.framer.buf()[..len];
        // one per frame, so that the message in progress gets to its end (TR-35)
        let ahead = if P::URGENT {
            out.sink.write_urgent(Some(priority)).map(|_| ())
        } else {
            Ok(())
        };
        let written = ahead.and_then(|()| out.sink.write_frame(frame, meta));
        self.waited(start);
        if written.is_err() {
            warn!("write failed, transport down");
            self.link.on_transport_down();
            return Err(SendError::Transport);
        }
        Ok(true)
    }

    /// Tells the sink whose session is up, and sends the events that go out ahead (TR-35).
    fn send_urgent(&mut self) {
        let host = self.link.host().filter(|_| self.link.is_up());
        let connection = self.link.connection();
        self.out
            .sink
            .set_session(host.map(|host| (connection, host)));
        for _ in 0..URGENT_MAX {
            if !self.link.is_transport_up() {
                return;
            }
            let start = self.limit_wait();
            let written = self.out.sink.write_urgent(None);
            self.waited(start);
            match written {
                Ok(true) => {}
                Ok(false) => return,
                Err(_) => {
                    warn!("write failed, transport down");
                    self.link.on_transport_down();
                }
            }
        }
    }

    fn drain_transmit(&mut self, scratch: &mut [u8]) {
        while let Some(t) = self.link.poll_transmit(self.now, scratch) {
            if self.transmit(t).is_err() {
                break;
            }
        }
    }

    fn transmit(&mut self, transmit: Transmit<'_>) -> Result<(), SendError> {
        self.switch_to_host()?;
        match transmit {
            Transmit::NewSession => {
                self.out.framer.new_session();
                Ok(())
            }
            Transmit::Message { kind, bytes } => self.write_message(kind, CONTROL_PRIORITY, bytes),
            Transmit::Hello(hello) => self.write_hello(&hello),
            Transmit::Flush => self.send_frame().map(|_| ()),
        }
    }
}

/// Writes data messages into the framer, obtained with [Server::sink]; the events a backend queued while handling a
/// request are drained into it. `L` sends what answers a request of the bus later (CBUS-3).
pub struct Sink<'s, 'a, P: PacketSink, K = (), L = NoChorus> {
    ctx: Ctx<'s, 'a, P, K>,
    later: L,
}

impl<P: SwitchTo<K>, K: SessionKey, L> Sink<'_, '_, P, K, L> {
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

impl<P: SwitchTo<K>, K: SessionKey, L: LaterReplies<K>> BlockingMessageSink
    for Sink<'_, '_, P, K, L>
{
    /// An urgent message goes out at once instead of on a [Server::poll] after the accumulation
    /// window, as an immediate one does (SRV-42).
    fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
        if let Some(connection) = event.connection()
            && (!self.ctx.link.is_up() || connection != self.ctx.link.connection())
        {
            if L::SERVES
                && let Some(reply) = self
                    .later
                    .reply(connection, event.priority(), event.bytes())
            {
                self.ctx.send_reply(reply);
            }
            // else a reply to a session that is gone (TR-28)
            return Ok(());
        }
        self.ctx
            .send_message(event.priority(), event.bytes())
            .map_err(|e| {
                warn!("MessageSink::send failed: {:?}", e);
                if e == SendError::TooBig {
                    warn!(
                        "event of {} bytes is over the link's limit, dropped; for observed properties give \
                         `poll_properties` a shorter `buf`",
                        event.bytes().len()
                    );
                }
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

    fn max_message_len(&self) -> usize {
        self.ctx.link.table().longest_message()
    }

    fn is_gone(&self, connection: ConnectionId) -> bool {
        self.ctx.link.table().is_gone(connection)
    }
}
