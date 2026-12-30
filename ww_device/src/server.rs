//! Async glue: [LinkTable] + [MessageTx] / [MessageRx] + a user backend. The event loop itself stays in
//! user code, see [Server] for the intended use.

use core::future::{Future, pending, ready};
use core::marker::PhantomData;
use core::mem::MaybeUninit;
use core::ops::Range;
use core::ptr::addr_of_mut;

use core::future::poll_fn;
use embassy_futures::select::{Either, Either4, select, select4};

#[cfg(feature = "safe-levels")]
use crate::link::earliest;
#[cfg(feature = "lifecycle")]
use core::task::Poll;
use wire_weaver::{
    CallContext, ConnectionId, EventBuffer, EventWriter, MessageSink, Peer, Priority,
    SerializedEvent, WireWeaverAsyncApiBackend,
};

#[cfg(feature = "chorus")]
use crate::chorus::Chorus;
use crate::chorus::{BusMedium, BusNext, BusReply, BusRequests, InScratch, LaterReplies, NoChorus};
use crate::fmt::{debug, error, info, warn};
use crate::link::{
    LinkConfig, LinkEvent, LinkTable, Received, SendError, SessionEvent, SessionKey, Transmit,
};
use crate::peers::{NoPeers, PeerCalls, Served, Turn};
use crate::time::Instant;
#[cfg(feature = "timed")]
use crate::timed::Timed;
use crate::timed::{Next, NoTimed, OwnGate, TimedRequests};
use crate::transport::{Destination, MessageRx, MessageTx};
use crate::wakes::{self, End};

/// Time source and timer for [Server].
pub trait Clock {
    fn now(&self) -> Instant;
    fn wait_until(&self, at: Instant) -> impl Future<Output = ()>;
}

/// [Clock] using embassy-time, with the feature `embassy-time`.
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

/// Ready at the first poll once `at` has passed. embassy-time's `Timer` never is: selected on beside something that is
/// always ready, such as a busy server of another medium, it would be dropped each time and never fire (SRV-111).
async fn wait_until<C: Clock>(clock: &C, at: Instant) {
    if clock.now() < at {
        clock.wait_until(at).await;
    }
}

/// How long the replies to one loopback test message hold the task before other servers have their turn (SRV-110). A
/// turn costs some 0.2 ms on a Cortex-M0+ at 64 MHz: 2 % of this.
const LOOPBACK_TURN: core::time::Duration = core::time::Duration::from_millis(10);

/// Messages looked at for a sign of life after a write was given up (SRV-118).
#[cfg(feature = "safe-levels")]
const SIGNS_MAX: u8 = 64;

/// The medium didn't take a write: it failed, took too long, or a hold needed the server first.
#[cfg(any(feature = "lifecycle", feature = "send-limit"))]
struct NotWritten;

/// A `write` to the medium. It fails when a hold needs the server before the medium took it (SRV-118): a host that no
/// longer reads can't hold up the safe state. There is one of these for each kind of write, so all it decides is in
/// [over_time].
#[cfg(feature = "lifecycle")]
async fn before_holds<K: Copy + PartialEq, C: Clock, E, const N: usize>(
    link: &LinkTable<'_, K, N>,
    clock: &C,
    write: impl Future<Output = Result<(), E>>,
) -> Result<(), NotWritten> {
    let limit = link.holds().map(|(holds, link)| WriteLimit {
        holds,
        link,
        start: clock.now(),
    });
    let mut write = core::pin::pin!(write);
    let mut over = core::pin::pin!(PollOutOfLine(over_time(limit, clock)));
    let is_written = poll_fn(|cx| match write.as_mut().poll(cx) {
        Poll::Ready(written) => Poll::Ready(written.is_ok()),
        Poll::Pending => over.as_mut().poll(cx).map(|()| false),
    })
    .await;
    if let Some(limit) = limit {
        limit.holds.sent(limit.link, limit.start, clock.now());
    }
    if is_written { Ok(()) } else { Err(NotWritten) }
}

/// The holds that limit a write, and when it began.
#[cfg(feature = "lifecycle")]
#[derive(Clone, Copy)]
struct WriteLimit {
    holds: &'static dyn crate::lifecycle::HoldTable,
    link: u32,
    start: Instant,
}

/// Ends when a write has to be given up. One for all kinds of writes and all servers with the same clock.
#[cfg(feature = "lifecycle")]
async fn over_time<C: Clock>(limit: Option<WriteLimit>, clock: &C) {
    let Some(WriteLimit { holds, link, start }) = limit else {
        return pending().await;
    };
    loop {
        let seen = holds.changes();
        // asked again after a change: another server can have got a sign of life since
        let end = holds.write_end(link, start).at;
        if end.is_some_and(|end| end <= clock.now()) {
            return;
        }
        let timer = async {
            match end {
                Some(end) => clock.wait_until(end).await,
                None => pending().await,
            }
        };
        let changed = poll_fn(|cx| holds.poll_changed(link, seen, cx));
        select(timer, changed).await;
    }
}

/// A `write` to the medium, which no hold ends.
#[cfg(not(feature = "lifecycle"))]
#[inline(always)]
fn before_holds<K, C, W: Future, const N: usize>(
    _link: &LinkTable<'_, K, N>,
    _clock: &C,
    write: W,
) -> W {
    write
}

#[cfg(not(feature = "send-limit"))]
use before_holds as in_time;

/// A `write` to the medium. It fails when it takes longer than the limit of the server (SRV-122), or when a hold needs
/// the server first.
#[cfg(feature = "send-limit")]
#[inline(always)]
fn in_time<K: Copy + PartialEq, C: Clock, E, const N: usize>(
    link: &LinkTable<'_, K, N>,
    clock: &C,
    write: impl Future<Output = Result<(), E>>,
) -> impl Future<Output = Result<(), NotWritten>> {
    let limit = link.send_limit();
    let write = async move {
        let over = async {
            match limit {
                Some(limit) => clock.wait_until(clock.now() + limit).await,
                None => pending().await,
            }
        };
        match select(write, over).await {
            Either::First(Ok(())) => Ok(()),
            Either::First(Err(_)) | Either::Second(()) => Err(NotWritten),
        }
    };
    before_holds(link, clock, write)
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

    #[cfg(test)]
    pub(crate) fn transport_down() -> Self {
        Self(ReadyKind::TransportDown)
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
    /// Nothing else arrived: a request that waits has its turn (SRV-44)
    Turn,
    /// An event waits that goes out ahead (TR-35)
    Urgent,
    Due,
    /// The action of the whole device goes on (SRV-118)
    #[cfg_attr(not(feature = "safe-levels"), expect(dead_code, reason = "made by it"))]
    Device,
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
/// While a handler waits there, no server of the task goes on. Where levels can be held, [the safe state waits for it
/// too](Self::with_lifecycle).
///
/// On a medium several hosts share (a bus, UDP), one server serves up to `N` of them at once, see
/// [with_sessions](Self::with_sessions) and [LinkTable]: a request's reply goes only to the session it came on (and
/// is dropped once that session is gone), any other event to every session that is up (TR-28).
///
/// On a bus, `with_chorus` (feature `chorus`) gives the server the device's Chorus node: requests on Data1 then run
/// through the same backend, with no session. A device that serves nothing else has no sessions, `N = 0`.
///
/// `with_peers` (feature `client`) adds the boards this one calls itself, over the same medium.
pub struct Server<
    'a,
    Tx: MessageTx,
    Rx: MessageRx,
    C,
    M = (),
    const N: usize = 1,
    Q = NoTimed,
    H = NoChorus,
    P = NoPeers,
> {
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
    /// The Chorus node (CBUS-3)
    bus: H,
    /// The boards this one calls (CLT-14)
    peers: P,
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
            bus: NoChorus,
            peers: NoPeers,
        }
    }
}

impl<'a, Tx: MessageTx, Rx: MessageRx, C: Clock, M: Copy, Q: TimedRequests, H>
    Server<'a, Tx, Rx, C, M, 1, Q, H>
{
    /// Serve up to `N2` hosts at once on a medium that tells them apart ([MessageRx::Key]): a session each, see
    /// [LinkTable]. With 0 no host can connect and the code for it is left out: a device that only serves Chorus.
    /// Before the medium is up.
    pub fn with_sessions<const N2: usize>(self) -> Server<'a, Tx, Rx, C, M, N2, Q, H> {
        Server {
            link: self.link.with_sessions(),
            out: Out::new(self.out.tx),
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: self.timed,
            bus: self.bus,
            peers: self.peers,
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
        let scratch = (scratch, event_scratch);
        Self::init_with(
            slot, config, tx, rx, clock, scratch, medium, NoTimed, NoChorus,
        )
    }
}

impl<'a, Tx: MessageTx, Rx: MessageRx, C: Clock, M: Copy, const N: usize, Q, H>
    Server<'a, Tx, Rx, C, M, N, Q, H>
{
    /// [init](Server::init) with what [with_timed](Server::with_timed) and `with_chorus` add: `timed` is a
    /// [Timed] or [NoTimed], `bus` a `Chorus` or [NoChorus]. `scratch` holds both buffers, the
    /// one for events second.
    #[expect(
        clippy::too_many_arguments,
        reason = "what the constructors take, written in place"
    )]
    pub fn init_with<'s>(
        slot: &'s mut MaybeUninit<Self>,
        config: LinkConfig<'a>,
        tx: Tx,
        rx: Rx,
        clock: C,
        scratch: (&'a mut [u8], &'a mut [u8]),
        medium: M,
        timed: Q,
        bus: H,
    ) -> &'s mut Self {
        let parts = (timed, bus, NoPeers);
        Self::init_with_peers(slot, config, tx, rx, clock, scratch, medium, parts)
    }
}

impl<'a, Tx: MessageTx, Rx: MessageRx, C: Clock, M: Copy, const N: usize, Q, H, P>
    Server<'a, Tx, Rx, C, M, N, Q, H, P>
{
    /// [init_with](Server::init_with) with what `with_peers` adds: `timed`, `bus` and `peers` in `parts`, the last a
    /// `client::Peers` or [NoPeers].
    #[expect(
        clippy::too_many_arguments,
        reason = "what the constructors take, written in place"
    )]
    #[inline(always)]
    pub fn init_with_peers<'s>(
        slot: &'s mut MaybeUninit<Self>,
        config: LinkConfig<'a>,
        tx: Tx,
        rx: Rx,
        clock: C,
        scratch: (&'a mut [u8], &'a mut [u8]),
        medium: M,
        parts: (Q, H, P),
    ) -> &'s mut Self {
        let (timed, bus, peers) = parts;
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
                bus: _,
                peers: _,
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
            addr_of_mut!((*at).scratch).write(scratch.0);
            addr_of_mut!((*at).event_scratch).write(scratch.1);
            addr_of_mut!((*at).medium).write(medium);
            addr_of_mut!((*at).timed).write(timed);
            addr_of_mut!((*at).bus).write(bus);
            addr_of_mut!((*at).peers).write(peers);
            slot.assume_init_mut()
        }
    }
}

impl<'a, Tx: MessageTx, Rx: MessageRx, C: Clock, M: Copy, const N: usize, H>
    Server<'a, Tx, Rx, C, M, N, NoTimed, H>
{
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
    ) -> Server<'a, Tx, Rx, C, M, N, Timed<'a, F, SLOTS, BYTES>, H>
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
            bus: self.bus,
            peers: self.peers,
        }
    }
}

impl<'a, Tx: MessageTx, Rx: MessageRx, C: Clock, M: Copy, const N: usize, Q>
    Server<'a, Tx, Rx, C, M, N, Q>
{
    /// Serves the bus with `node`, a `static` of the firmware: requests on Data1 ([ww_link::Kind::Data1]) run through
    /// the same backend as those of the sessions, and need none. `shared` is the clock of requests that wait for a
    /// shared time; a node that takes none (`AT = 0`) never asks for it.
    ///
    /// The medium's source must take the frames to groups (`CanSource::with_groups`). A reply on the bus is at most as
    /// long as the buffer for events, one of a handler that answers later about as long as the node's longest request:
    /// it is put together in a part of the reply buffer, which is that much shorter.
    #[cfg(feature = "chorus")]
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
    ) -> Server<'a, Tx, Rx, C, M, N, Q, Chorus<'a, F, GROUPS, SYNCS, BYTES, AT>>
    where
        Rx::Key: crate::chorus::NodeKey,
        F: Fn() -> ww_client_server::held::SharedTime,
    {
        Server {
            link: self.link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: self.timed,
            bus: Chorus::new(node, shared),
            peers: self.peers,
        }
    }
}

#[cfg(feature = "chorus")]
impl<
    'a,
    Tx: MessageTx + crate::chorus::DiscoveryTx<Rx::Key>,
    Rx: MessageRx + crate::chorus::DiscoveryRx,
    C: Clock,
    M: Copy,
    const N: usize,
    Q,
    F: Fn() -> ww_client_server::held::SharedTime,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    T,
>
    Server<
        'a,
        Tx,
        Rx,
        C,
        M,
        N,
        Q,
        Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, crate::chorus::NoDiscovery, T>,
    >
{
    /// Takes part in discovery (CBUS-2) with `discovery`, a `static` of the firmware: it takes its own messages
    /// before the node, sends heartbeats and replies, and moves the medium's transmit and receive sides to the node
    /// id it has, from the first [handle](Self::handle) on. `Chorus::take_event` hands the firmware what it was told
    /// to do, through [bus_mut](Self::bus_mut).
    pub fn with_discovery<'c>(
        self,
        discovery: &'a mut ww_chorus::discovery::NodeDiscovery<'c>,
    ) -> Server<
        'a,
        Tx,
        Rx,
        C,
        M,
        N,
        Q,
        Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, crate::chorus::Discovering<'a, 'c>, T>,
    > {
        Server {
            link: self.link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: self.timed,
            bus: self.bus.with_discovery(discovery),
            peers: self.peers,
        }
    }
}

/// A [Server] whose Chorus node has a part in the bus's time on several CAN buses, from [Server::with_time_on].
#[cfg(all(feature = "chorus", feature = "redundant"))]
pub type ServerOnBuses<
    'a,
    Tx,
    Rx,
    C,
    M,
    const N: usize,
    Q,
    F,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    D,
    B,
    R,
    const BUSES: usize,
    W,
> = Server<
    'a,
    Tx,
    Rx,
    C,
    M,
    N,
    Q,
    crate::chorus::ChorusTimingOn<'a, F, GROUPS, SYNCS, BYTES, AT, D, B, R, BUSES, W>,
>;

#[cfg(feature = "chorus")]
impl<
    'a,
    Tx: MessageTx + crate::chorus::TimeTx<Rx::Key>,
    Rx: MessageRx,
    C: Clock,
    M: Copy,
    const N: usize,
    Q,
    F: Fn() -> ww_client_server::held::SharedTime,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    D,
> Server<'a, Tx, Rx, C, M, N, Q, Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D>>
{
    /// Takes part in the bus's time (CBUS-5) with `time`, a `static` of the firmware, and `clock`, the shared clock it
    /// serves as `ww_timebase::Clock`: the node steers it by the time leader's syncs, and is the leader itself when its
    /// clock is the best on the bus and its CAN driver stamps what it sends
    /// ([CanTx::stamps_tx](crate::can::CanTx::stamps_tx)).
    pub fn with_time<B: ww_chorus::time::BusClock>(
        self,
        time: &'a mut ww_chorus::time::NodeTime,
        clock: B,
    ) -> Server<
        'a,
        Tx,
        Rx,
        C,
        M,
        N,
        Q,
        crate::chorus::ChorusTiming<'a, F, GROUPS, SYNCS, BYTES, AT, D, B>,
    > {
        Server {
            link: self.link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: self.timed,
            bus: self.bus.with_time(time, clock),
            peers: self.peers,
        }
    }

    /// [Self::with_time] on redundant CAN buses (TR-49): `buses` is what the
    /// [RedundantCan](crate::can::redundant::RedundantCan) of the server got with `with_own_bytes`.
    #[cfg(feature = "redundant")]
    pub fn with_time_on<
        B: ww_chorus::time::BusClock,
        R: embassy_sync::blocking_mutex::raw::RawMutex,
        W: ww_link::can::CanForm,
        const BUSES: usize,
    >(
        self,
        time: &'a mut ww_chorus::time::NodeTime<BUSES>,
        clock: B,
        buses: &'a crate::chorus::BusSyncs<R, BUSES, W>,
    ) -> ServerOnBuses<'a, Tx, Rx, C, M, N, Q, F, GROUPS, SYNCS, BYTES, AT, D, B, R, BUSES, W> {
        Server {
            link: self.link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: self.timed,
            bus: self.bus.with_time_on(time, clock, buses),
            peers: self.peers,
        }
    }
}

/// A [Server] whose node has slots in the schedule of its bus, from [Server::with_schedule].
#[cfg(feature = "schedule")]
pub type ServerSlotted<
    'a,
    Tx,
    Rx,
    C,
    M,
    const N: usize,
    Q,
    F,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    D,
    T,
    const OWN: usize,
    K = crate::can::schedule::NoSlotCounts,
> = Server<
    'a,
    Tx,
    Rx,
    C,
    M,
    N,
    Q,
    crate::chorus::ChorusSlotted<'a, F, GROUPS, SYNCS, BYTES, AT, D, T, OWN, K>,
>;

#[cfg(feature = "schedule")]
impl<
    'a,
    Tx: MessageTx + crate::chorus::SlotTx<Rx::Key>,
    Rx: MessageRx,
    C: Clock,
    M: Copy,
    const N: usize,
    Q,
    F: Fn() -> ww_client_server::held::SharedTime,
    const GROUPS: usize,
    const SYNCS: usize,
    const BYTES: usize,
    const AT: usize,
    D,
    T: crate::chorus::Time,
> Server<'a, Tx, Rx, C, M, N, Q, Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D, T>>
{
    /// Sends the node's values in its slots of the bus's schedule (CBUS-23), after `with_time`: `schedule` is a `static`
    /// of the firmware, and its timer interrupt runs beside the server. The clock of `with_time` is the
    /// [SlotClock](crate::can::schedule::SlotClock) of `schedule`.
    ///
    /// It doesn't compile with a CAN driver that can't hold frames back
    /// ([CanTx::IS_SCHEDULED](crate::can::CanTx::IS_SCHEDULED)).
    pub fn with_schedule<const OWN: usize, K: crate::can::schedule::SlotCounting>(
        self,
        schedule: &'static crate::can::schedule::Schedule<OWN, K>,
    ) -> ServerSlotted<'a, Tx, Rx, C, M, N, Q, F, GROUPS, SYNCS, BYTES, AT, D, T, OWN, K> {
        const {
            assert!(
                Tx::IS_SCHEDULED,
                "the CAN driver holds no frames back: slots need its `CanHold`"
            )
        };
        Server {
            link: self.link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: self.timed,
            bus: self.bus.with_schedule(schedule),
            peers: self.peers,
        }
    }
}

#[cfg(feature = "chorus")]
impl<
    'a,
    Tx: MessageTx,
    Rx: MessageRx,
    C: Clock,
    M: Copy,
    const N: usize,
    Q,
    H: BusRequests<Rx::Key> + crate::chorus::Member,
> Server<'a, Tx, Rx, C, M, N, Q, H>
{
    /// Takes bulk transfers (CBUS-7), such as firmware images, with `receiver`, a `static` of the firmware, and
    /// `writer`, which puts the chunks where they belong. Comes last, after [with_chorus](Self::with_chorus),
    /// `with_discovery` and `with_time`: `Bulking::chorus` of [bus_mut](Self::bus_mut) is then the node.
    ///
    /// The receive buffer must hold a chunk and 8 bytes more.
    pub fn with_bulk<W: ww_chorus::bulk::BulkWriter, const WORDS: usize>(
        self,
        receiver: &'a mut ww_chorus::bulk::BulkReceiver<WORDS>,
        writer: W,
    ) -> Server<'a, Tx, Rx, C, M, N, Q, crate::chorus::Bulking<'a, H, W, WORDS>> {
        Server {
            link: self.link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: self.timed,
            bus: crate::chorus::Bulking::new(self.bus, receiver, writer),
            peers: self.peers,
        }
    }

    /// Asks other nodes of the bus (CLT-130) for the tasks that use `line`, a [BusCaller](crate::chorus::caller::BusCaller),
    /// and hears what others publish into `listeners`, each a [Published](crate::chorus::caller::Published). All are
    /// `static`s of the firmware. Comes after [with_chorus](Self::with_chorus), `with_discovery` and `with_time`.
    ///
    /// `event_scratch` must hold the longest request.
    #[cfg(feature = "client")]
    pub fn with_caller(
        self,
        line: &'a dyn crate::chorus::caller::BusLine,
        listeners: &'a [&'a dyn crate::chorus::caller::Listener],
    ) -> Server<'a, Tx, Rx, C, M, N, Q, crate::chorus::caller::Calling<'a, H>> {
        Server {
            link: self.link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: self.timed,
            bus: crate::chorus::caller::Calling::new(self.bus, line, listeners),
            peers: self.peers,
        }
    }
}

impl<
    'a,
    Tx: MessageTx,
    Rx: MessageRx,
    C: Clock,
    M: Copy,
    const N: usize,
    Q: TimedRequests,
    H: BusRequests<Rx::Key>,
> Server<'a, Tx, Rx, C, M, N, Q, H>
{
    /// Serves requests by priority (SRV-44) from `queue`, a `static` of the firmware: what already arrived is taken
    /// into it first, so the medium's receive buffer is free while a handler runs. The sessions share the queue.
    ///
    /// One that doesn't fit stays with the medium, which then takes in nothing more, until those before it had their
    /// turn. Requests of the bus (`with_chorus`) don't wait. [with_timed](Server::with_timed) comes first.
    #[cfg(feature = "waiting")]
    pub fn with_waiting<const SLOTS: usize, const BYTES: usize>(
        self,
        queue: &'a mut crate::waiting::RequestQueue<SLOTS, BYTES>,
    ) -> Server<'a, Tx, Rx, C, M, N, crate::waiting::Waiting<'a, Q, SLOTS, BYTES>, H> {
        Server {
            link: self.link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: crate::waiting::Waiting::new(queue, self.timed),
            bus: self.bus,
            peers: self.peers,
        }
    }

    /// Lets programs hold levels of the API (SRV-118) with `holds`, a `static` of the firmware that every server of
    /// the device gets. Comes after [with_timed](Server::with_timed) and `with_waiting`. The backend's
    /// `levels()` has to hand out the generated server; without it every hold is refused.
    ///
    /// The host of a session that has a hold is never put out for another one: with every session held, a new host
    /// isn't served. The safe state needs only the loop of [wait](Server::wait) and [handle](Server::handle), no
    /// session and no medium.
    ///
    /// Every server with `holds` runs at one priority on one core: while a safe value is written the
    /// [gate](crate::lifecycle::Holds::gate) is open for this write, and a server that preempts it there passes too.
    ///
    /// A handler that waits holds up the safe state. Another server ends the hold instead, but only one in a task of
    /// its own, with a backend of its own. Servers in one task, or that share a backend behind a lock, wait with it:
    /// see "When a server is stuck" of [lifecycle](crate::lifecycle), also for the code.
    ///
    /// Call [on_device_start](Server::on_device_start) before the loop.
    ///
    /// # Panics
    ///
    /// When more async servers have `holds` than its `SERVERS`, 4 unless [Holds](crate::lifecycle::Holds) says
    /// otherwise: one too many would never be woken for a hold.
    #[cfg(feature = "lifecycle")]
    pub fn with_lifecycle(
        self,
        holds: &'static dyn crate::lifecycle::HoldTable,
    ) -> Server<'a, Tx, Rx, C, M, N, crate::lifecycle::WithHolds<Q>, H> {
        let timed = crate::lifecycle::WithHolds::new(holds, self.timed);
        holds.wake_task_of(timed.link());
        let mut link = self.link;
        link.use_holds(holds, timed.link());
        Server {
            link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed,
            bus: self.bus,
            peers: self.peers,
        }
    }

    /// Lets programs arm levels of the API through `ww_arming::Arming` (SRV-122), with `arms`, a `static` of the
    /// firmware that every server of the device gets. Comes after [with_timed](Server::with_timed) and `with_waiting`.
    /// The backend's `levels()` has to hand out the generated server; without it every arming is refused.
    ///
    /// The safe values need only the loop of [wait](Server::wait) and [handle](Server::handle), no session and no
    /// medium. [arming](crate::arming) says what else they need: above all, every write to the medium ends in time.
    ///
    /// Call [on_device_start](Server::on_device_start) before the loop.
    ///
    /// # Panics
    ///
    /// When more than [SERVERS_MAX](crate::arming::SERVERS_MAX) servers have `arms`.
    #[cfg(feature = "arming")]
    pub fn with_arming<const PLACES: usize>(
        self,
        arms: &'static crate::arming::Arms<PLACES>,
    ) -> Server<'a, Tx, Rx, C, M, N, crate::arming::WithArms<Q, PLACES>, H> {
        Server {
            link: self.link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: crate::arming::WithArms::new(arms, self.timed),
            bus: self.bus,
            peers: self.peers,
        }
    }

    /// Gives up a write to the medium that takes longer than `limit`, and takes the medium as down then (SRV-122). A
    /// host that no longer reads can't hold up the safe values of an armed level for longer.
    ///
    /// Not needed on a medium that ends its writes itself.
    #[cfg(feature = "send-limit")]
    pub fn with_send_limit(mut self, limit: core::time::Duration) -> Self {
        self.link.set_send_limit(limit);
        self
    }

    /// Tag this server with a medium, it is passed to every handler in `wire_weaver::Context`.
    pub fn with_medium<M2: Copy>(self, medium: M2) -> Server<'a, Tx, Rx, C, M2, N, Q, H> {
        Server {
            link: self.link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium,
            timed: self.timed,
            bus: self.bus,
            peers: self.peers,
        }
    }

    /// Calls `peers` too, over the medium it serves: a [Peer](crate::client::Peer) each, `static`s of the firmware.
    /// Comes last, after everything else is set.
    ///
    /// ```ignore
    /// let mut server = server.with_peers([THERMO.at(NodeId::new(12), thermo_client::link_config(random_u64))]);
    /// ```
    ///
    /// The server's loop then keeps their links and sends the requests of every task. A handler can't await a call,
    /// for this loop would have to send it: make the method `deferred` and answer from a task.
    ///
    /// The other board can send while this one does, and the loop doesn't read meanwhile. On CAN the driver has to
    /// keep the frames in an interrupt: those of one request and one answer for each request in flight.
    ///
    /// A method that calls its caller back before it answers needs a request in flight that is free on both boards, see
    /// [with_in_flight_max](crate::client::PeerLink::with_in_flight_max).
    ///
    /// # Panics
    ///
    /// When the medium can't receive the messages of link setup, [crate::client::LINK_MESSAGE_LEN_MAX] bytes.
    #[cfg(feature = "client")]
    pub fn with_peers<'p, const SLOTS: usize, const PEERS: usize, R>(
        self,
        peers: [crate::client::PeerLink<'p, Tx::Key, SLOTS, R>; PEERS],
    ) -> ServerWithPeers<'a, 'p, Tx, Rx, C, M, N, Q, H, SLOTS, PEERS, R>
    where
        R: crate::client::RouteList<'p>,
    {
        assert!(
            self.rx.max_message_len() >= crate::client::LINK_MESSAGE_LEN_MAX,
            "a server with peers receives the messages of link setup"
        );
        Server {
            link: self.link,
            out: self.out,
            rx: self.rx,
            clock: self.clock,
            scratch: self.scratch,
            event_scratch: self.event_scratch,
            medium: self.medium,
            timed: self.timed,
            bus: self.bus,
            peers: crate::client::Peers::new(peers),
        }
    }
}

/// A [Server] that calls `PEERS` boards itself, see [with_peers](Server::with_peers).
#[cfg(feature = "client")]
pub type ServerWithPeers<
    'a,
    'p,
    Tx,
    Rx,
    C,
    M,
    const N: usize,
    Q,
    H,
    const SLOTS: usize,
    const PEERS: usize,
    R = crate::client::NoRoutes,
> = Server<
    'a,
    Tx,
    Rx,
    C,
    M,
    N,
    Q,
    H,
    crate::client::Peers<'p, <Tx as MessageTx>::Key, <Tx as MessageTx>::PeerState, SLOTS, PEERS, R>,
>;

impl<
    'a,
    Tx: MessageTx,
    Rx: MessageRx,
    C: Clock,
    M: Copy,
    const N: usize,
    Q: TimedRequests,
    H: BusRequests<Rx::Key>,
    P: PeerCalls<Tx::Key, Tx::PeerState>,
> Server<'a, Tx, Rx, C, M, N, Q, H, P>
{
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

    /// The server's Chorus node, given with `with_chorus`.
    pub fn bus_mut(&mut self) -> &mut H {
        &mut self.bus
    }

    /// The boards this one calls, given with `with_peers`.
    pub fn peers(&self) -> &P {
        &self.peers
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
        // read before the time of the next one: a change in between is not missed
        let seen = self.timed.changes();
        if !self.link.is_transport_up() {
            // a write outside of `handle` can have found out
            if P::CALLS {
                self.peers.transport_down(clock.now());
            }
            // a hold ends without the medium too (SRV-118)
            #[cfg(feature = "safe-levels")]
            let holds = if Q::HOLDS { self.timed.wake() } else { None };
            #[cfg(feature = "safe-levels")]
            let first = earliest(at, holds);
            #[cfg(not(feature = "safe-levels"))]
            let first = at;
            let due = async {
                match first {
                    Some(at) => wait_until(clock, at).await,
                    None => pending().await,
                }
            };
            let due = self.timed.or_changed(seen, due);
            return match select(self.rx.wait_connected(), due).await {
                Either::First(()) => Ready(ReadyKind::TransportUp),
                // one of the holds, or a change of them before `at` came
                #[cfg(feature = "safe-levels")]
                Either::Second(())
                    if Q::HOLDS
                        && at.is_none_or(|at| {
                            holds.is_some_and(|holds| holds <= at) || clock.now() < at
                        }) =>
                {
                    Ready(ReadyKind::Timed)
                }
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
        // a node's requests need no session, so its deadline stands apart from the link's
        if H::SERVES
            && let Some(at) = self.bus.wake()
            && timer_at.is_none_or(|first| at < first)
        {
            timer_at = Some(at);
            kind = ReadyKind::Timed;
        }
        if P::CALLS
            && let Some(at) = self.peers.poll_timeout()
            && timer_at.is_none_or(|first| at < first)
        {
            timer_at = Some(at);
            kind = ReadyKind::Timed;
        }
        let timer = async {
            match timer_at {
                Some(at) => wait_until(clock, at).await,
                None => pending().await,
            }
        };
        let turns = Q::TURNS && self.timed.waits();
        // asked after the medium: what already arrived is taken in before the next request is chosen
        let turn = async {
            if turns {
                ready(()).await
            } else {
                pending().await
            }
        };
        // a call that a task made is sent in the same round
        let turn = self.bus.or_changed(self.peers.or_changed(turn));
        let turn = self.timed.or_changed(seen, turn);
        let urgent = self.out.tx.wait_urgent();
        let mut each = core::pin::pin!(select4(self.rx.wait_message(), timer, turn, urgent));
        let mut is_first = true;
        let ended = poll_fn(|cx| {
            let polled = each.as_mut().poll(cx);
            let end = match &polled {
                core::task::Poll::Pending => None,
                core::task::Poll::Ready(Either4::First(Ok(()))) => Some(End::Message),
                core::task::Poll::Ready(Either4::First(Err(_))) => Some(End::TransportDown),
                core::task::Poll::Ready(Either4::Second(())) => Some(match kind {
                    ReadyKind::Timed => End::Timed,
                    ReadyKind::Due => End::Due,
                    _ => End::Link,
                }),
                core::task::Poll::Ready(Either4::Third(())) => Some(End::Turn),
                core::task::Poll::Ready(Either4::Fourth(())) => Some(End::Urgent),
            };
            wakes::polled(is_first, end);
            is_first = false;
            polled
        })
        .await;
        match ended {
            Either4::First(Ok(())) => Ready(ReadyKind::Message),
            Either4::First(Err(_)) => Ready(ReadyKind::TransportDown),
            Either4::Second(()) => Ready(kind),
            Either4::Third(()) => Ready(ReadyKind::Turn),
            Either4::Fourth(()) => Ready(ReadyKind::Urgent),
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
    H: BusRequests<Rx::Key> + BusMedium<Rx::Key, Tx, Rx>,
    P: PeerCalls<Tx::Key, Tx::PeerState>,
> Server<'a, Tx, Rx, C, M, N, Q, H, P>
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
        #[cfg(feature = "safe-levels")]
        let was_up = self.link.is_transport_up();
        let mut request = None;
        // the bus's reply to send next, in `event_scratch`: one place sends them all, for its code is inlined
        let mut bus_reply = None;
        let mut received = false;
        // one request that waits has its turn in this round
        let mut turn = false;
        match ready.0 {
            ReadyKind::TransportUp => {
                self.rx.reset();
                self.out.tx.reset();
                self.out.loopback_sent = 0;
                self.link.on_transport_up(now);
                self.bus.clear();
                self.peers.transport_up(now, self.rx.max_message_len());
            }
            ReadyKind::TransportDown => {
                warn!("receive failed, transport down");
                self.link.on_transport_down();
                self.timed.clear();
                self.bus.clear();
                if Q::HOLDS {
                    self.timed.expire(now, false);
                }
            }
            ReadyKind::Timeout => self.link.handle_timeout(now),
            // the receive side had nothing at that time: no sign of life waits there
            ReadyKind::Timed if Q::HOLDS => self.timed.expire(now, false),
            ReadyKind::Timed | ReadyKind::Urgent | ReadyKind::Device => {}
            ReadyKind::Turn => turn = true,
            ReadyKind::Due => return None,
            // the message stays with the receive side until those before it had their turn
            ReadyKind::Message
                if Q::TURNS
                    && self.rx.message().is_some_and(|(_, kind, message)| {
                        self.timed.turn_before(kind, message)
                    }) =>
            {
                turn = true;
            }
            ReadyKind::Message => {
                received = true;
                if let Some((key, kind, message)) = self.rx.message() {
                    // so that messages which don't wait can't hold back those that do
                    turn = kind != ww_link::Kind::Data0 as u8;
                    let addressed = self.rx.addressed();
                    #[cfg(feature = "safe-levels")]
                    if Q::HOLDS && kind == ww_link::Kind::Hello as u8 {
                        for slot in 0..N {
                            let holds = self.timed.holds_on(self.link.connection(slot));
                            self.link.set_holds(slot, holds);
                        }
                    }
                    if H::SERVES && kind == ww_link::Kind::Data1 as u8 {
                        // no session: the caller needn't have one (CBUS-3)
                        let reply =
                            self.bus
                                .receive(now, key, addressed, message, self.event_scratch);
                        bus_reply = reply.map(InScratch::new);
                    } else if H::SERVES && matches!(addressed.to, Destination::Group(_)) {
                        debug!("a message of kind {} to a group, dropped", kind);
                    } else if P::CALLS && self.peers.receive(now, key, kind, message) {
                        // of a board this one calls, for one of its calls
                    } else {
                        let sent = core::mem::take(&mut self.out.loopback_sent);
                        match self.link.handle_message(now, key, kind, message) {
                            Some((slot, Received::Data(data))) => request = Some((slot, key, data)),
                            Some((slot, Received::Loopback { repeat, seq, data })) => {
                                let mut sink = Sink {
                                    link: &mut self.link,
                                    out: &mut self.out,
                                    clock: &self.clock,
                                    later: NoChorus,
                                };
                                let seqs = crate::loopback_seqs_from(repeat, seq, sent);
                                let turn = sink.loopback(slot, seqs, data, self.scratch).await;
                                if let Some(more) = turn {
                                    // the message stays with the receive side, the next wait returns for it
                                    self.out.loopback_sent = sent + more;
                                    received = false;
                                }
                            }
                            None => {}
                        }
                    }
                }
            }
        }
        // the request that arrived, those of the bus, then the ones whose shared time came (API-66): through one
        // call of `process_request`, which this future then holds once
        #[cfg(feature = "safe-levels")]
        let mut up = (was_up || self.link.is_transport_up())
            && !matches!(ready.0, ReadyKind::TransportDown | ReadyKind::Device);
        loop {
            #[cfg(feature = "safe-levels")]
            if Q::HOLDS && up && !self.link.is_transport_up() {
                // a write was given up, maybe for a hold whose sign of life is here already: look before it ends
                up = false;
                (request, bus_reply) = (None, None);
                if core::mem::take(&mut received) {
                    self.rx.consume();
                }
                self.take_signs(backend);
                self.timed.expire(self.clock.now(), false);
            }
            if H::SERVES
                && let Some(reply) = bus_reply.take()
            {
                let reply = reply.of(self.event_scratch);
                let sent = send_reply(&mut self.link, &mut self.out, &self.clock, reply);
                PollOutOfLine(sent).await;
            }
            // asked here, for a request of the bus borrows it while it runs
            let answers = self.bus.answers();
            let mut own = None;
            let step = if Q::HOLDS
                && let Some(write) = self.timed.own_write(
                    self.clock.now(),
                    backend.levels(),
                    H::split(self.scratch, answers).0,
                ) {
                // its request is in `scratch`, taken from there below
                own = Some((write, self.timed.gate()));
                Step::Run(None, CallContext::local(), &[])
            } else if Q::HOLDS
                && let Some((dropped, answer)) = self
                    .timed
                    .next_dropped(&mut |gone| self.bus.forget_if(gone), self.scratch)
            {
                // it waited for a level whose hold ended: before anything else is kept or runs
                match self.link.slot_of(dropped.connection) {
                    Some(slot) => Step::Answer(slot, dropped.priority, answer),
                    None => {
                        let reply = self.bus.dropped(dropped, answer, self.event_scratch);
                        bus_reply = reply.map(InScratch::new);
                        continue;
                    }
                }
            } else if let Some((slot, key, request)) = request.take() {
                let connection = self.link.connection(slot);
                let held = if Q::HOLDS {
                    let levels = backend.levels();
                    self.timed
                        .hold_arrived(request, connection, now, levels, self.scratch)
                } else {
                    None
                };
                let answer = match held {
                    None => self.timed.arrived(request, connection, self.scratch),
                    held => held,
                };
                match answer {
                    None if Q::TURNS && self.timed.keep(request, connection) => continue,
                    None => Step::session(slot, key.peer(), connection, request),
                    // a request's answer from the queue goes out as its reply would (CLT-50)
                    Some(answer) => Step::Answer(slot, crate::request_priority(request), answer),
                }
            } else if matches!(ready.0, ReadyKind::Device) {
                return None;
            } else if let Some(next) = self.bus.next(self.event_scratch) {
                match next {
                    BusNext::Run(origin, request) => Step::Run(None, origin, request),
                    BusNext::Reply(reply) => {
                        bus_reply = Some(InScratch::new(reply));
                        continue;
                    }
                }
            } else if Q::TURNS && core::mem::take(&mut turn) {
                let Some((connection, request)) = self.timed.next_turn() else {
                    continue;
                };
                // its session went down since, and its reply with it
                let Some(slot) = self.link.slot_of(connection) else {
                    continue;
                };
                let peer = self.link.key(slot).map_or(Peer::Unknown, |key| key.peer());
                Step::session(slot, peer, connection, request)
            } else {
                if !self.link.any_up() {
                    break;
                }
                let Some(next) = self.timed.next(self.scratch) else {
                    break;
                };
                let (Next::Run(connection, _) | Next::Answer(connection, _)) = next;
                // its session went down since, and its answer with it
                let Some(slot) = self.link.slot_of(connection) else {
                    continue;
                };
                match next {
                    Next::Run(_, request) => {
                        let peer = self.link.key(slot).map_or(Peer::Unknown, |key| key.peer());
                        Step::session(slot, peer, connection, request)
                    }
                    Next::Answer(_, answer) => Step::Answer(slot, Priority::NORMAL, answer),
                }
            };
            let (slot, origin, request) = match step {
                Step::Run(slot, origin, request) => (slot, origin, request),
                Step::Answer(slot, priority, answer) => {
                    if !answer.is_empty() {
                        let mut sink = Sink {
                            link: &mut self.link,
                            out: &mut self.out,
                            clock: &self.clock,
                            later: NoChorus,
                        };
                        let kind = LinkTable::<Rx::Key, N>::data_kind();
                        _ = sink.send_to(Some(slot), kind, priority, answer).await;
                    }
                    continue;
                }
            };
            // a reply over the link's limit is refused when sent: the call is answered with an error
            let max_message_len = match slot {
                Some(slot) => self.link.agreed_max_message_len(slot),
                None => self.link.max_message_len(),
            };
            let (scratch, later) = H::split(self.scratch, answers);
            let (request, scratch) = match own {
                Some((write, _)) => {
                    let (own_request, scratch) = scratch.split_at_mut(write.request_len());
                    (&*own_request, scratch)
                }
                None => (request, scratch),
            };
            let mut sink = Sink {
                link: &mut self.link,
                out: &mut self.out,
                clock: &self.clock,
                later,
            };
            let events =
                EventBuffer::new(&mut *self.event_scratch).max_message_len(max_message_len);
            let served = process_request(
                &events,
                &mut sink,
                backend,
                &origin,
                slot,
                self.medium,
                request,
                scratch,
            );
            let reply = PollOutOfLine(Own::<Q, _> {
                gate: own.map_or(OwnGate::default(), |(_, gate)| gate),
                served,
                holds: PhantomData,
            })
            .await;
            // it holds a part of `scratch`
            drop(sink);
            if Q::HOLDS
                && let Some((write, _)) = own
            {
                let (request, rest) = self.scratch.split_at(write.request_len());
                let reply = rest.get(reply).unwrap_or_default();
                self.timed.written(write, request, reply);
                continue;
            }
            if H::SERVES && slot.is_none() {
                let reply = self.scratch.get(reply).unwrap_or_default();
                let reply = self.bus.answered(reply, self.event_scratch);
                bus_reply = reply.map(InScratch::new);
            }
        }
        if received {
            self.rx.consume();
        }
        if Q::HOLDS && matches!(ready.0, ReadyKind::Message) {
            self.timed.expire(self.clock.now(), true);
        }
        // what the node sends by itself: the bus's time (CBUS-5), heartbeats, its call for an id, replies (CBUS-2)
        if H::SENDS && (!Q::HOLDS || self.link.is_transport_up()) {
            let now = self.clock.now();
            while let Some(message) =
                self.bus
                    .poll_transmit(now, &mut self.out.tx, &mut self.rx, self.event_scratch)
            {
                let sent = send_reply(&mut self.link, &mut self.out, &self.clock, message);
                PollOutOfLine(sent).await;
            }
        }
        if Tx::URGENT {
            // before the link's own frames, which urgent events would go ahead of
            for slot in (0..N).filter(|slot| !self.link.is_up(*slot)) {
                self.out.tx.set_session(slot, None);
            }
        }
        P::finish(self).await;
        if Tx::URGENT {
            self.send_urgent().await;
        }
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
        self.bus.rearm(self.clock.now());
        event
    }

    /// Takes the signs of life that the receive side still has, after the link went down.
    #[cfg(feature = "safe-levels")]
    fn take_signs<B: WireWeaverAsyncApiBackend>(&mut self, backend: &mut B) {
        for _ in 0..SIGNS_MAX {
            let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
            // the next `wait` registers its own waker
            let arrived = core::pin::pin!(self.rx.wait_message()).poll(&mut cx);
            if !matches!(arrived, core::task::Poll::Ready(Ok(()))) {
                return;
            }
            if let Some((_, kind, message)) = self.rx.message() {
                let now = self.clock.now();
                self.timed
                    .sign(kind, message, now, backend.levels(), self.scratch);
            }
            self.rx.consume();
        }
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
    pub fn sink(&mut self) -> EventWriter<'_, Sink<'_, 'a, Tx, C, Rx::Key, N, H::Later<'_>>> {
        EventWriter::new(
            Sink {
                link: &mut self.link,
                out: &mut self.out,
                clock: &self.clock,
                later: H::split(self.scratch, self.bus.answers()).1,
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

    /// Tell the transmit side whose sessions are up, and send one event that goes out ahead (TR-35): what waits next
    /// ends the next [wait](Self::wait).
    async fn send_urgent(&mut self) {
        for slot in 0..N {
            let host = self.link.key(slot).filter(|_| self.link.is_up(slot));
            let connection = self.link.connection(slot);
            self.out
                .tx
                .set_session(slot, host.map(|host| (connection, host)));
        }
        if !self.link.is_transport_up() {
            return;
        }
        let write = self.out.tx.write_urgent();
        if in_time(&self.link, &self.clock, write).await.is_err() {
            warn!("write failed, transport down");
            self.link.on_transport_down();
        }
    }

    /// Does what the links to the boards this one calls need, and sends the calls of the tasks.
    async fn call_peers(&mut self) {
        let now = self.clock.now();
        if !self.link.is_transport_up() {
            self.peers.transport_down(now);
            return;
        }
        if !self.peers.advance(now) {
            return;
        }
        // what a session's host is still to get goes first, then the transmit side sends to none, as in `send_reply`
        let mut written = Ok(());
        let from = match self.out.to {
            Some((slot, _)) => Some(slot),
            None => Out::<Tx, N>::ONE_HOST.then_some(0),
        };
        if let Some(slot) = from {
            written = in_time(&self.link, &self.clock, self.out.tx.flush()).await;
            if written.is_ok() {
                self.link.on_flushed(slot, now);
            }
        }
        if written.is_ok() {
            if let Some((slot, host)) = self.out.to.take() {
                self.out.peers[slot] = self.out.tx.switch_to(host, Tx::PeerState::default());
            }
            let keys = core::array::from_fn::<_, N, _>(|slot| self.link.key(slot));
            let served = Served {
                keys: &keys,
                states: &mut self.out.peers,
            };
            let calls = self
                .peers
                .transmit(&self.clock, &mut self.out.tx, self.scratch, served);
            written = in_time(&self.link, &self.clock, calls).await;
        }
        if written.is_err() {
            warn!("write failed, transport down");
            self.link.on_transport_down();
            self.peers.transport_down(self.clock.now());
        }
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
                Transmit::Flush => in_time(&self.link, &self.clock, self.out.tx.flush()).await,
                t => {
                    let mut r = Ok(());
                    if let Some(from) = self.out.flush_before(&self.link, slot) {
                        r = in_time(&self.link, &self.clock, self.out.tx.flush()).await;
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
                                let priority = ww_link::CONTROL_PRIORITY;
                                let write = self.out.tx.write_message(kind, priority, bytes);
                                in_time(&self.link, &self.clock, write).await
                            }
                            Transmit::Hello(hello) => {
                                let write = self.out.tx.write_hello(&hello);
                                in_time(&self.link, &self.clock, write).await
                            }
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
    /// Replies already sent to the loopback test message the receive side still holds (SRV-110)
    loopback_sent: u32,
}

impl<Tx: MessageTx, const N: usize> Out<Tx, N> {
    /// One host at a time and nothing to tell hosts apart by: the transmit side never switches.
    const ONE_HOST: bool = N == 1 && size_of::<Tx::Key>() == 0;

    fn new(tx: Tx) -> Self {
        Out {
            tx,
            to: None,
            peers: [Tx::PeerState::default(); N],
            loopback_sent: 0,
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
/// other event to every session that is up (TR-28). `L` sends what answers a request of the bus later (CBUS-3).
pub struct Sink<'s, 'a, Tx: MessageTx, C, K, const N: usize, L = NoChorus> {
    link: &'s mut LinkTable<'a, K, N>,
    out: &'s mut Out<Tx, N>,
    clock: &'s C,
    later: L,
}

impl<Tx: MessageTx<Key = K>, C: Clock, K: Copy + PartialEq, const N: usize, L>
    Sink<'_, '_, Tx, C, K, N, L>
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
            let now = self.clock.now();
            let checked = self.link.check_send(slot, message.len());
            if let Err(e) = checked.and_then(|()| self.link.check_time(now)) {
                // sent to one at least, or why not
                if result.is_err() {
                    result = Err(e);
                }
                continue;
            }
            let mut written = Ok(());
            if let Some(from) = self.out.flush_before(self.link, slot) {
                written = in_time(self.link, self.clock, self.out.tx.flush()).await;
                if written.is_ok() {
                    self.link.on_flushed(from, now);
                }
            }
            if written.is_ok() {
                self.out.switch(self.link, slot);
                let write = self.out.tx.write_message(kind, priority, message);
                written = in_time(self.link, self.clock, write).await;
            }
            if written.is_ok() {
                self.link.on_data_written(slot, now);
                if priority.is_urgent() {
                    written = in_time(self.link, self.clock, self.out.tx.flush()).await;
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
        match in_time(self.link, self.clock, self.out.tx.flush()).await {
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

    /// Sends the replies of `seqs` for as long as [LOOPBACK_TURN], one at least. Returns how many it sent when some are
    /// left, so that other servers of the same task have their turn between a test's long batches (SRV-110).
    async fn loopback(
        &mut self,
        slot: usize,
        seqs: impl Iterator<Item = u32>,
        data: &[u8],
        scratch: &mut [u8],
    ) -> Option<u32> {
        let start = self.clock.now();
        for (sent, seq) in (0u32..).zip(seqs) {
            if sent > 0 && self.clock.now().saturating_duration_since(start) >= LOOPBACK_TURN {
                return Some(sent);
            }
            let (kind, bytes) = crate::loopback_reply(seq, data, scratch)?;
            // one over the link's limit is dropped, the next one goes on
            if self
                .send_to(Some(slot), kind, Priority::NORMAL, bytes)
                .await
                == Err(SendError::Transport)
            {
                return None;
            }
        }
        None
    }
}

impl<Tx: MessageTx<Key = K>, C: Clock, K: Copy + PartialEq, const N: usize, L: LaterReplies<K>>
    MessageSink for Sink<'_, '_, Tx, C, K, N, L>
{
    /// An urgent message goes out at once instead of at the end of the accumulation window, as an
    /// immediate one does (SRV-42).
    async fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
        let only = match event.connection() {
            None => None,
            Some(connection) => match self.link.slot_of(connection) {
                Some(slot) => Some(slot),
                None => {
                    if L::SERVES
                        && let Some(reply) =
                            self.later
                                .reply(connection, event.priority(), event.bytes())
                    {
                        PollOutOfLine(send_reply(self.link, self.out, self.clock, reply)).await;
                        return Ok(());
                    }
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
            if e == SendError::TooBig {
                warn!(
                    "event of {} bytes is over the link's limit, dropped; for observed properties give \
                     `poll_properties` a shorter `buf`",
                    event.bytes().len()
                );
            }
        })
    }

    fn max_message_len(&self) -> usize {
        self.link.longest_message()
    }
}

/// What a round of [Server::handle] does next.
enum Step<'q, 's> {
    /// Run a request of the session in the slot, `None` for one of the bus.
    Run(Option<usize>, CallContext, &'q [u8]),
    /// Send the timed queue's answer to the session in the slot.
    Answer(usize, Priority, &'s [u8]),
}

impl<'q> Step<'q, '_> {
    fn session(slot: usize, peer: Peer, connection: ConnectionId, request: &'q [u8]) -> Self {
        let origin = CallContext::new(0)
            .with_peer(peer)
            .with_connection(connection);
        Step::Run(Some(slot), origin, request)
    }
}

/// Sends a node its reply at once, after flushing what a session's host is still to get. The bus has no session, so
/// the transmit side then sends to none.
async fn send_reply<Tx: MessageTx<Key = K>, C: Clock, K: Copy + PartialEq, const N: usize>(
    link: &mut LinkTable<'_, K, N>,
    out: &mut Out<Tx, N>,
    clock: &C,
    reply: BusReply<'_, K>,
) {
    #[cfg(feature = "lifecycle")]
    if link.check_time(clock.now()).is_err() {
        return;
    }
    let mut written = Ok(());
    if let Some((slot, _)) = out.to {
        written = in_time(link, clock, out.tx.flush()).await;
        if written.is_ok() {
            link.on_flushed(slot, clock.now());
        }
    }
    if written.is_ok() {
        let left = out.tx.switch_to(reply.to, Tx::PeerState::default());
        if let Some((slot, _)) = out.to.take() {
            out.peers[slot] = left;
        }
        if let Some(mark) = reply.mark {
            // the frame it starts is the next one: nothing else waits in the framer
            out.tx.mark(mark);
        }
        let kind = ww_link::Kind::Data1 as u8;
        let write = out.tx.write_message(kind, reply.priority, reply.message);
        written = in_time(link, clock, write).await;
    }
    if written.is_ok() {
        written = in_time(link, clock, out.tx.flush()).await;
    }
    if written.is_err() {
        warn!("write failed, transport down");
        link.on_transport_down();
    }
}

/// What happens to the whole device (SRV-118).
#[cfg(feature = "lifecycle")]
impl<
    'a,
    Tx: MessageTx<Key = Rx::Key>,
    Rx: MessageRx<Key: SessionKey>,
    C: Clock,
    M: Copy,
    const N: usize,
    Q: TimedRequests,
    H: BusRequests<Rx::Key> + BusMedium<Rx::Key, Tx, Rx>,
    P: PeerCalls<Tx::Key, Tx::PeerState>,
> Server<'a, Tx, Rx, C, M, N, crate::lifecycle::WithHolds<Q>, H, P>
{
    /// The device started: writes the `start` values of every level, a parent's before its children's, and returns
    /// when they are written. Call it on one of the device's servers, before the loop and before any medium is up.
    ///
    /// Until then the levels are open. After [on_going_down](Self::on_going_down) without a restart (an update that
    /// failed) it opens them again.
    pub async fn on_device_start<B: WireWeaverAsyncApiBackend<Medium = M>>(
        &mut self,
        start: wire_weaver::lifecycle::Start,
        backend: &mut B,
    ) {
        let event = wire_weaver::lifecycle::Event::Start(start);
        self.device_action(event, backend).await;
    }

    /// The device is about to restart or lose power: ends every hold, brings every level to its safe state, and
    /// returns when that is done, at the latest at the limits of their steps. Call it on one of the device's servers,
    /// before [disconnect](Self::disconnect) and the reset.
    ///
    /// Nothing is received meanwhile, and the levels stay closed until
    /// [on_device_start](Self::on_device_start).
    pub async fn on_going_down<B: WireWeaverAsyncApiBackend<Medium = M>>(
        &mut self,
        why: wire_weaver::lifecycle::GoingDown,
        backend: &mut B,
    ) {
        let event = wire_weaver::lifecycle::Event::GoingDown(why);
        self.device_action(event, backend).await;
    }
}

/// What happens to the whole device, with armed levels (SRV-122).
#[cfg(feature = "arming")]
impl<
    'a,
    Tx: MessageTx<Key = Rx::Key>,
    Rx: MessageRx<Key: SessionKey>,
    C: Clock,
    M: Copy,
    const N: usize,
    const PLACES: usize,
    Q: TimedRequests,
    H: BusRequests<Rx::Key> + BusMedium<Rx::Key, Tx, Rx>,
    P: PeerCalls<Tx::Key, Tx::PeerState>,
> Server<'a, Tx, Rx, C, M, N, crate::arming::WithArms<Q, PLACES>, H, P>
{
    /// The device started: writes the `start` values of every level, and returns when they are written. Call it on one
    /// of the device's servers, before the loop and before any medium is up.
    ///
    /// Until then the levels are open. After [on_going_down](Self::on_going_down) without a restart (an update that
    /// failed) it opens them again.
    pub async fn on_device_start<B: WireWeaverAsyncApiBackend<Medium = M>>(
        &mut self,
        start: wire_weaver::lifecycle::Start,
        backend: &mut B,
    ) {
        let event = wire_weaver::lifecycle::Event::Start(start);
        self.device_action(event, backend).await;
    }

    /// The device is about to restart or lose power: ends every arming, writes the safe values of every level, and
    /// returns when that is done, at the latest at the limits of their steps. Call it on one of the device's servers,
    /// before [disconnect](Self::disconnect) and the reset.
    ///
    /// Nothing is received meanwhile, and the levels stay closed until
    /// [on_device_start](Self::on_device_start).
    pub async fn on_going_down<B: WireWeaverAsyncApiBackend<Medium = M>>(
        &mut self,
        why: wire_weaver::lifecycle::GoingDown,
        backend: &mut B,
    ) {
        let event = wire_weaver::lifecycle::Event::GoingDown(why);
        self.device_action(event, backend).await;
    }
}

#[cfg(feature = "safe-levels")]
impl<
    'a,
    Tx: MessageTx<Key = Rx::Key>,
    Rx: MessageRx<Key: SessionKey>,
    C: Clock,
    M: Copy,
    const N: usize,
    Q: TimedRequests,
    H: BusRequests<Rx::Key> + BusMedium<Rx::Key, Tx, Rx>,
    P: PeerCalls<Tx::Key, Tx::PeerState>,
> Server<'a, Tx, Rx, C, M, N, Q, H, P>
{
    async fn device_action<B: WireWeaverAsyncApiBackend<Medium = M>>(
        &mut self,
        event: wire_weaver::lifecycle::Event,
        backend: &mut B,
    ) {
        self.timed.begin(event, self.clock.now(), backend.levels());
        while let Some(at) = self.timed.device_wake() {
            wait_until(&self.clock, at).await;
            _ = self.handle(Ready(ReadyKind::Device), backend).await;
        }
    }
}

impl<
    'a,
    Tx: MessageTx<Key = Rx::Key>,
    Rx: MessageRx<Key: SessionKey>,
    C: Clock,
    M: Copy,
    const N: usize,
    Q: TimedRequests,
    H: BusRequests<Rx::Key> + BusMedium<Rx::Key, Tx, Rx>,
    P: PeerCalls<Tx::Key, Tx::PeerState>,
> Turn for Server<'a, Tx, Rx, C, M, N, Q, H, P>
{
    #[inline(always)]
    fn drain(&mut self) -> impl Future<Output = ()> {
        self.drain_transmit()
    }

    async fn urgent(&mut self) {
        if Tx::URGENT {
            self.send_urgent().await;
        }
    }

    fn calls(&mut self) -> impl Future<Output = ()> {
        PollOutOfLine(self.call_peers())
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

/// A request that is served, a write of the holds themselves with `gate`: closed levels take it (SRV-118). The gate is
/// told at each poll and never in between, for other tasks run then.
struct Own<Q, F> {
    gate: OwnGate,
    served: F,
    holds: PhantomData<fn() -> Q>,
}

impl<Q: TimedRequests, F: Future> Future for Own<Q, F> {
    type Output = F::Output;

    #[inline(always)]
    fn poll(
        self: core::pin::Pin<&mut Self>,
        cx: &mut core::task::Context<'_>,
    ) -> core::task::Poll<F::Output> {
        let gate = self.gate;
        if Q::HOLDS {
            gate.set_own(true);
        }
        // SAFETY: the field is pinned whenever `self` is, and never moved out
        let polled = unsafe { self.map_unchecked_mut(|s| &mut s.served) }.poll(cx);
        if Q::HOLDS {
            gate.set_own(false);
        }
        polled
    }
}

/// Serve one request that came on the session in `slot`: the events the backend's handlers send go through `events`
/// to `sink`, then the reply, to that session only. With no slot it is a request of the bus, whose reply is left
/// in `scratch`: this returns where, an empty range when there is none.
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
    L: LaterReplies<K>,
>(
    events: &'e EventBuffer<'e, B::Lock>,
    sink: &mut Sink<'_, '_, Tx, C, K, N, L>,
    backend: &mut B,
    origin: &CallContext,
    slot: Option<usize>,
    medium: B::Medium,
    request: &[u8],
    scratch: &mut [u8],
) -> Range<usize>
where
    K: Copy + PartialEq,
{
    let (base, size) = (scratch.as_ptr() as usize, scratch.len());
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
                return 0..0;
            };
            reply
        }
    };
    if reply.is_empty() {
        return 0..0;
    }
    let Some(slot) = slot else {
        return crate::sub_range(base, size, reply).map_or(0..0, |(at, len)| at..at + len);
    };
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
    0..0
}
