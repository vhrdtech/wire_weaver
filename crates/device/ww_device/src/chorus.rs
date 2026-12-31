//! Requests of the bus (Chorus, CBUS-3) on a [Server](crate::Server): what the server asks its node, and the node
//! itself (`Chorus`, feature `chorus`). A server without one ([NoChorus], the default) has no code for it and drops
//! such messages.
//!
//! They need no session: a message on Data1 goes to the node, which makes requests of it for the same backend that
//! serves the sessions, and each reply goes to the node that asked.
//!
//! A node that takes part in discovery (CBUS-2) has its `NodeDiscovery` in the server too (`with_discovery`): it
//! takes its own messages before the node, sends heartbeats, and sets the node's address on the medium.
//!
//! A node that follows the bus's time, or gives it (CBUS-5), has its `NodeTime` there as well (`with_time`), with the
//! shared clock it steers.
//!
//! On several redundant CAN buses (feature `redundant`, TR-49) that time needs what each bus tells: `with_time_on`, with
//! a `BusSyncs` that the `RedundantCan` has too.
//!
//! A node that takes bulk transfers (CBUS-7) gets its `BulkReceiver` and the writer of its storage with `with_bulk`.

use crate::link::SessionKey;
use crate::time::Instant;
use crate::timed::Unanswered;
use crate::transport::Addressed;
use wire_weaver::{CallContext, ConnectionId, NodeId, Priority};

/// The key of a medium that numbers its nodes: whom a node's reply goes to.
pub trait NodeKey: SessionKey {
    /// The key of `node`, `None` for an id the medium doesn't have.
    fn from_node(node: NodeId) -> Option<Self>;

    /// The node's id, or the address a node without one sends from.
    fn node(self) -> NodeId;

    /// Whether it is a node id: `false` for the address of a node without one.
    fn is_node(self) -> bool;
}

impl NodeKey for ww_link::can::CanNodeId {
    fn from_node(node: NodeId) -> Option<Self> {
        u8::try_from(node.0).ok().and_then(Self::new)
    }

    fn node(self) -> NodeId {
        NodeId(u16::from(self.get()))
    }

    fn is_node(self) -> bool {
        true
    }
}

/// A node id, or the address a node without one sends from (CBUS-2). Replies go to node ids only: on CAN an anonymous
/// source shares its address with a group's destination.
impl NodeKey for ww_link::can::SourceId {
    fn from_node(node: NodeId) -> Option<Self> {
        ww_link::can::CanNodeId::from_node(node).map(Self::Node)
    }

    fn node(self) -> NodeId {
        NodeId(u16::from(self.get()))
    }

    fn is_node(self) -> bool {
        matches!(self, Self::Node(_))
    }
}

/// A message to send on Data1.
#[derive(Copy, Clone, Debug)]
pub struct BusReply<'b, K> {
    pub to: K,
    pub priority: Priority,
    pub message: &'b [u8],
    /// The medium notes under it when the frame starts on the wire ([mark](crate::MessageTx::mark)): the bus's time.
    pub mark: Option<u8>,
}

/// A [BusReply] written at the start of a buffer, without borrowing it.
pub(crate) struct InScratch<K> {
    to: K,
    priority: Priority,
    len: usize,
}

impl<K> InScratch<K> {
    pub(crate) fn new(reply: BusReply<'_, K>) -> Self {
        InScratch {
            to: reply.to,
            priority: reply.priority,
            len: reply.message.len(),
        }
    }

    pub(crate) fn of(self, scratch: &[u8]) -> BusReply<'_, K> {
        BusReply {
            to: self.to,
            priority: self.priority,
            message: scratch.get(..self.len).unwrap_or_default(),
            mark: None,
        }
    }
}

/// What [BusRequests::next] hands out.
pub enum BusNext<'q, 'b, K> {
    /// A request for the dispatcher.
    Run(CallContext, &'q [u8]),
    /// A reply to send: the request was dropped.
    Reply(BusReply<'b, K>),
}

/// What a server asks about the requests of the bus. Implemented by [NoChorus] and `Chorus`, sealed.
///
/// A reply is written at the start of `out`: the server keeps its length only.
pub trait BusRequests<K>: sealed::Sealed {
    /// Whether there is a node at all: without, a server leaves out the code for it.
    const SERVES: bool;

    /// Turns what handlers answer later into replies.
    type Later<'s>: LaterReplies<K>;

    /// The part of `scratch` the server's replies go in, and the part for [Self::Later], which replies only when the
    /// node [answers](Self::answers).
    fn split(scratch: &mut [u8], answers: bool) -> (&mut [u8], Self::Later<'_>);

    /// Whether the node answers requests: not without a node id. It changes only when a message arrives and when the
    /// node [sends](BusMedium::poll_transmit), never while requests run.
    fn answers(&self) -> bool;

    /// Takes a message, and returns a reply that needs no handler. What it makes the node run comes from
    /// [next](Self::next). `now` is the server's own clock.
    fn receive<'b>(
        &mut self,
        now: Instant,
        from: K,
        addressed: Addressed,
        message: &[u8],
        out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>>;

    /// The next request to run: of the message received last, then those whose shared time came.
    fn next<'q, 'b>(&'q mut self, out: &'b mut [u8]) -> Option<BusNext<'q, 'b, K>>;

    /// Takes the server's answer to the last request, and returns the reply for the bus.
    fn answered<'b>(&mut self, event: &[u8], out: &'b mut [u8]) -> Option<BusReply<'b, K>>;

    /// Works out [wake](Self::wake) again, `now` being the server's own clock.
    fn rearm(&mut self, now: Instant);

    /// When to ask for the [next](Self::next) one, on the server's own clock.
    fn wake(&self) -> Option<Instant>;

    /// Ends with `other`, or once a task of this node has something to send.
    #[inline(always)]
    fn or_changed(&self, other: impl Future<Output = ()>) -> impl Future<Output = ()> {
        other
    }

    /// Forgets every request that waits: the medium is gone.
    fn clear(&mut self);

    /// Takes out one request that waits for its time and that `gone` names by its bytes, `None` once none is left
    /// (SRV-122).
    #[inline(always)]
    fn forget_if(&mut self, _gone: &dyn Fn(&[u8]) -> bool) -> Option<Unanswered> {
        None
    }

    /// The reply for the bus in `event`, the answer to a request that [forget_if](Self::forget_if) took out.
    #[inline(always)]
    fn dropped<'b>(
        &mut self,
        _request: Unanswered,
        _event: &[u8],
        _out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>> {
        None
    }
}

/// Turns the event of a handler that answers a request of the bus later into its reply, sealed as [BusRequests] is.
/// The default does nothing: it has no room for one.
pub trait LaterReplies<K>: Default + sealed::Sealed {
    /// [BusRequests::SERVES].
    const SERVES: bool;

    /// The reply for the bus in `event`, when `connection` is that of one of its nodes.
    fn reply(
        &mut self,
        connection: ConnectionId,
        priority: Priority,
        event: &[u8],
    ) -> Option<BusReply<'_, K>>;
}

/// What a server's bus does with the medium itself: discovery (CBUS-2) and the bus's time (CBUS-5) send from the node's
/// own address and to every node. Sealed as [BusRequests] is; only a `Chorus` with one of them has code for it.
///
/// `Tx` and `Rx` are the medium's two sides and `K` its key, those of the async [Server](crate::Server) or the sink and
/// the senders of the blocking one.
pub trait BusMedium<K, Tx, Rx>: sealed::Sealed {
    /// Whether it sends anything of its own: without, a server leaves out the code for it.
    const SENDS: bool;

    /// The next message to send, at the start of `out`, `now` being the server's own clock. What changed the
    /// node's address goes to `tx` and `rx` first, so that the message goes out from the new one.
    fn poll_transmit<'b>(
        &mut self,
        now: Instant,
        tx: &mut Tx,
        rx: &mut Rx,
        out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>>;
}

impl<K, Tx, Rx> BusMedium<K, Tx, Rx> for NoChorus {
    const SENDS: bool = false;

    #[inline(always)]
    fn poll_transmit<'b>(
        &mut self,
        _now: Instant,
        _tx: &mut Tx,
        _rx: &mut Rx,
        _out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>> {
        None
    }
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::NoChorus {}
    #[cfg(feature = "chorus")]
    impl<F, const G: usize, const S: usize, const B: usize, const AT: usize, D, T> Sealed
        for super::Chorus<'_, F, G, S, B, AT, D, T>
    {
    }
    #[cfg(feature = "chorus")]
    impl Sealed for super::Later<'_> {}
    #[cfg(feature = "chorus")]
    impl Sealed for super::NoDiscovery {}
    #[cfg(feature = "chorus")]
    impl<N> Sealed for super::Discovering<'_, '_, N> {}
    #[cfg(feature = "chorus")]
    impl<N> Sealed for super::DiscoveryOnly<'_, '_, N> {}
    #[cfg(feature = "chorus")]
    impl Sealed for super::NoTime {}
    #[cfg(feature = "chorus")]
    impl<C> Sealed for super::Timing<'_, C> {}
}

/// No Chorus node: the server's default.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoChorus;

impl<K> BusRequests<K> for NoChorus {
    const SERVES: bool = false;
    type Later<'s> = NoChorus;

    #[inline(always)]
    fn split(scratch: &mut [u8], _answers: bool) -> (&mut [u8], NoChorus) {
        (scratch, NoChorus)
    }

    #[inline(always)]
    fn answers(&self) -> bool {
        true
    }

    #[inline(always)]
    fn receive<'b>(
        &mut self,
        _now: Instant,
        _from: K,
        _addressed: Addressed,
        _message: &[u8],
        _out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>> {
        None
    }

    #[inline(always)]
    fn next<'q, 'b>(&'q mut self, _out: &'b mut [u8]) -> Option<BusNext<'q, 'b, K>> {
        None
    }

    #[inline(always)]
    fn answered<'b>(&mut self, _event: &[u8], _out: &'b mut [u8]) -> Option<BusReply<'b, K>> {
        None
    }

    #[inline(always)]
    fn rearm(&mut self, _now: Instant) {}

    #[inline(always)]
    fn wake(&self) -> Option<Instant> {
        None
    }

    #[inline(always)]
    fn clear(&mut self) {}
}

impl<K> LaterReplies<K> for NoChorus {
    const SERVES: bool = false;

    #[inline(always)]
    fn reply(
        &mut self,
        _connection: ConnectionId,
        _priority: Priority,
        _event: &[u8],
    ) -> Option<BusReply<'_, K>> {
        None
    }
}

#[cfg(feature = "chorus")]
pub use node::{
    Chorus, ChorusTiming, Discovering, Discovery, DiscoveryMedium, DiscoveryOnly, DiscoveryRx,
    DiscoveryTx, Later, NoDiscovery, NoTime, Time, TimeMedium, TimeTx, Timing,
};

#[cfg(feature = "chorus")]
mod bulk;
#[cfg(feature = "chorus")]
pub use bulk::{Bulking, Member};

#[cfg(all(feature = "chorus", feature = "redundant"))]
mod buses;
#[cfg(all(feature = "chorus", feature = "redundant"))]
pub use buses::{BusSyncs, ChorusTimingOn, TimingOn};

#[cfg(all(feature = "chorus", feature = "client"))]
pub mod caller;

#[cfg(feature = "schedule")]
mod slotted;
#[cfg(feature = "schedule")]
pub use slotted::{ChorusSlotted, SlotTx, Slotted};

#[cfg(feature = "chorus")]
mod node {
    use super::{
        BusMedium, BusNext, BusReply, BusRequests, InScratch, LaterReplies, NoChorus, NodeKey,
        sealed,
    };
    use crate::can::TxStamp;
    use crate::time::Instant;
    use crate::timed::Unanswered;
    use crate::transport::{Addressed, Destination};
    use wire_weaver::shrink_wrap::UNib32;
    use wire_weaver::{ConnectionId, Priority};
    use ww_chorus::discovery::{
        self, AnyNode, Event, KeptId, NodeDiscovery, NodeKind, PseudoId, Source, Taken,
    };
    use ww_chorus::time::{BusClock, Candidate, NodeTime, SYNC_PRIORITY};
    use ww_chorus::ww_chorus_api::{NodeId, UidHash};
    use ww_chorus::{Answer, Due, GroupId, Node, Received, requester, translate};
    use ww_client_server::held::SharedTime;
    use ww_client_server::ww_si::origins::DeviceMicros;

    const _: () = assert!(
        SYNC_PRIORITY.level() == crate::can::hold::SLOT_PRIORITY.level(),
        "the sync and the slots share a transfer count"
    );

    /// What a reply on the bus has around the value: its kind, the seq and the kind of an error.
    const REPLY_HEAD: usize = 8;

    /// A server's Chorus node and the shared clock its times are on, given with `with_chorus`, its part in
    /// discovery, given with `with_discovery` ([NoDiscovery] until then), and in the bus's time, given with `with_time`
    /// ([NoTime] until then).
    pub struct Chorus<
        'a,
        F,
        const GROUPS: usize = { ww_chorus::GROUPS_DEFAULT },
        const SYNCS: usize = { ww_chorus::SYNCS_DEFAULT },
        const BYTES: usize = { ww_chorus::BYTES_DEFAULT },
        const AT: usize = 0,
        D = NoDiscovery,
        T = NoTime,
    > {
        node: &'a mut Node<GROUPS, SYNCS, BYTES, AT>,
        shared: F,
        wake: Option<Instant>,
        discovery: D,
        time: T,
    }

    impl<
        'a,
        F: Fn() -> SharedTime,
        const GROUPS: usize,
        const SYNCS: usize,
        const BYTES: usize,
        const AT: usize,
    > Chorus<'a, F, GROUPS, SYNCS, BYTES, AT>
    {
        /// `node`, a `static` of the firmware, with what waited in it forgotten.
        pub fn new(node: &'a mut Node<GROUPS, SYNCS, BYTES, AT>, shared: F) -> Self {
            node.clear();
            Chorus {
                node,
                shared,
                wake: None,
                discovery: NoDiscovery,
                time: NoTime,
            }
        }
    }

    impl<'a, F, const GROUPS: usize, const SYNCS: usize, const BYTES: usize, const AT: usize, T>
        Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, NoDiscovery, T>
    {
        /// Takes part in discovery with `discovery`, a `static` of the firmware.
        pub fn with_discovery<'c>(
            self,
            discovery: &'a mut NodeDiscovery<'c>,
        ) -> Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, Discovering<'a, 'c>, T> {
            Chorus {
                node: self.node,
                shared: self.shared,
                // the first `handle` puts the node's address on the medium and sends what is due
                wake: Some(Instant::from_micros(0)),
                discovery: Discovering::new(discovery),
                time: self.time,
            }
        }
    }

    impl<'a, F, const GROUPS: usize, const SYNCS: usize, const BYTES: usize, const AT: usize, D>
        Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D>
    {
        /// Follows the bus's time with `time`, a `static` of the firmware, and `clock`, or gives it to the others.
        pub fn with_time<C: BusClock>(
            self,
            time: &'a mut NodeTime,
            clock: C,
        ) -> Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D, Timing<'a, C>> {
            self.with_time_part(Timing { time, clock })
        }

        pub(super) fn with_time_part<T>(
            self,
            time: T,
        ) -> Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D, T> {
            Chorus {
                node: self.node,
                shared: self.shared,
                // the first `handle` starts to listen for a time leader
                wake: Some(Instant::from_micros(0)),
                discovery: self.discovery,
                time,
            }
        }
    }

    impl<
        F,
        const GROUPS: usize,
        const SYNCS: usize,
        const BYTES: usize,
        const AT: usize,
        D,
        C: BusClock,
    > Chorus<'_, F, GROUPS, SYNCS, BYTES, AT, D, Timing<'_, C>>
    {
        /// The node's part in the bus's time, to set its cable delay or see whom it follows.
        pub fn time(&mut self) -> &mut NodeTime {
            self.time.time
        }
    }

    impl<'a, F, const GROUPS: usize, const SYNCS: usize, const BYTES: usize, const AT: usize, D, T>
        Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D, T>
    {
        /// The node, to join a group or read what it counted.
        pub fn node(&mut self) -> &mut Node<GROUPS, SYNCS, BYTES, AT> {
            self.node
        }

        #[cfg(any(feature = "redundant", feature = "schedule"))]
        pub(super) fn time_part(&mut self) -> &mut T {
            &mut self.time
        }

        /// With another part in the bus's time, made of this one.
        #[cfg(feature = "schedule")]
        pub(super) fn map_time<N>(
            self,
            map: impl FnOnce(T) -> N,
        ) -> Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D, N> {
            Chorus {
                node: self.node,
                shared: self.shared,
                wake: self.wake,
                discovery: self.discovery,
                time: map(self.time),
            }
        }
    }

    impl<
        F,
        const GROUPS: usize,
        const SYNCS: usize,
        const BYTES: usize,
        const AT: usize,
        D: Discovery,
        T,
    > Chorus<'_, F, GROUPS, SYNCS, BYTES, AT, D, T>
    {
        /// Whether the node has an id to answer from.
        ///
        /// A board without one, silent after an id conflict too, still runs the requests to all and to its groups: a
        /// stop to everybody must reach it, and those don't depend on its id. It answers none of them.
        fn has_id(&self) -> bool {
            !D::SERVES || self.discovery.node().is_some()
        }

        /// `answer` as the message to send, `None` when the node has no id to answer from.
        fn reply<'b, K: NodeKey>(&self, answer: Answer<'b>) -> Option<BusReply<'b, K>> {
            if !self.has_id() {
                return None;
            }
            Some(BusReply {
                to: K::from_node(answer.to)?,
                priority: answer.priority,
                message: answer.message,
                mark: None,
            })
        }
    }

    impl<'c, F, const GROUPS: usize, const SYNCS: usize, const BYTES: usize, const AT: usize, T>
        Chorus<'_, F, GROUPS, SYNCS, BYTES, AT, Discovering<'_, 'c>, T>
    {
        /// The node's discovery, to set the health and mode its heartbeat tells.
        pub fn discovery(&mut self) -> &mut NodeDiscovery<'c> {
            self.discovery.discovery
        }

        /// What discovery told the node to do since the last call. A new node id comes first: the firmware keeps it
        /// over reboots, the server moves the node to it on the medium. An id conflict is for the fault lamp, which
        /// follows [NodeDiscovery::conflict]. A bit rate is the firmware's to set in
        /// the CAN controller, and in its settings only for [Event::SetBitRate]. [Event::OwnIdHeard] comes last and is
        /// for a counter or a log. Asked after each `handle`.
        pub fn take_event(&mut self) -> Option<Event> {
            self.discovery.take_event()
        }
    }

    /// A server's part in discovery (CBUS-2): [NoDiscovery] or [Discovering]. Sealed.
    pub trait Discovery: sealed::Sealed {
        /// Whether there is one: without, a server leaves out the code for it.
        const SERVES: bool;

        /// Whether discovery takes the message `from` sent, `now` being the server's clock.
        fn receive(
            &mut self,
            now: Instant,
            from: Source,
            message: &[u8],
            shared: impl FnOnce() -> SharedTime,
        ) -> bool;

        /// The node id in use, `None` without one.
        fn node(&self) -> Option<NodeId>;

        /// The hash of the unique id its heartbeats tell, `None` without heartbeats.
        fn uid_hash(&self) -> Option<UidHash>;

        /// When discovery has something to send or do next, on the server's clock.
        fn wake(&self, now: Instant, shared: SharedTime) -> Option<Instant>;
    }

    /// No discovery: the node's id is fixed in the firmware.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct NoDiscovery;

    impl Discovery for NoDiscovery {
        const SERVES: bool = false;

        #[inline(always)]
        fn receive(
            &mut self,
            _now: Instant,
            _from: Source,
            _message: &[u8],
            _shared: impl FnOnce() -> SharedTime,
        ) -> bool {
            false
        }

        #[inline(always)]
        fn node(&self) -> Option<NodeId> {
            None
        }

        #[inline(always)]
        fn uid_hash(&self) -> Option<UidHash> {
            None
        }

        #[inline(always)]
        fn wake(&self, _now: Instant, _shared: SharedTime) -> Option<Instant> {
            None
        }
    }

    /// A node's [NodeDiscovery] in its server, with what it told the node and the firmware hasn't taken yet.
    pub struct Discovering<'a, 'c, N = AnyNode> {
        discovery: &'a mut NodeDiscovery<'c, N>,
        /// Where the medium sends from, `None` before the first poll
        source: Option<Source>,
        node: Option<Option<KeptId>>,
        conflict: Option<NodeId>,
        own_id_heard: Option<NodeId>,
        bit_rate: Option<Event>,
    }

    impl<'a, 'c, N: NodeKind> Discovering<'a, 'c, N> {
        fn new(discovery: &'a mut NodeDiscovery<'c, N>) -> Self {
            Discovering {
                discovery,
                source: None,
                node: None,
                conflict: None,
                own_id_heard: None,
                bit_rate: None,
            }
        }

        fn take_event(&mut self) -> Option<Event> {
            (self.node.take().map(Event::NodeId))
                .or_else(|| self.conflict.take().map(Event::IdConflict))
                .or_else(|| self.bit_rate.take())
                .or_else(|| self.own_id_heard.take().map(Event::OwnIdHeard))
        }

        fn keep(&mut self, event: Event) {
            match event {
                Event::NodeId(node) => {
                    self.node = Some(node);
                    self.conflict = None;
                    self.own_id_heard = None;
                }
                Event::IdConflict(node) => self.conflict = Some(node),
                Event::OwnIdHeard(node) => self.own_id_heard = Some(node),
                // the last one stands: a kept bit rate is taken too, and a return undoes a trial
                Event::SetBitRate(_) | Event::TryBitRate(_) | Event::ReturnBitRate => {
                    self.bit_rate = Some(event);
                }
            }
        }
    }

    impl<N: NodeKind> Discovery for Discovering<'_, '_, N> {
        const SERVES: bool = true;

        fn receive(
            &mut self,
            now: Instant,
            from: Source,
            message: &[u8],
            shared: impl FnOnce() -> SharedTime,
        ) -> bool {
            match self.discovery.receive(micros(now), from, message, shared) {
                Taken::NotMine => false,
                Taken::Mine(event) => {
                    if let Some(event) = event {
                        self.keep(event);
                    }
                    true
                }
            }
        }

        fn node(&self) -> Option<NodeId> {
            self.discovery.node()
        }

        fn uid_hash(&self) -> Option<UidHash> {
            Some(self.discovery.uid_hash())
        }

        fn wake(&self, now: Instant, shared: SharedTime) -> Option<Instant> {
            let send = Instant::from_micros(self.discovery.poll_at().raw());
            let switch = self.discovery.sleep(micros(now), shared);
            let switch = switch.map(|sleep| after(now, sleep.get()));
            Some(switch.map_or(send, |switch| switch.min(send)))
        }
    }

    /// `sleep` microseconds after `now`, without the 64-bit division that a `Duration` of them takes.
    fn after(now: Instant, sleep: u64) -> Instant {
        Instant::from_micros(now.as_micros().saturating_add(sleep))
    }

    pub(super) fn micros(now: Instant) -> DeviceMicros<u64> {
        DeviceMicros::from_raw(now.as_micros())
    }

    /// The transmit side of a medium whose nodes discovery (CBUS-2) gives their addresses: CAN.
    pub trait DiscoveryTx<K> {
        /// The key of messages to `to`, `None` for an address the medium doesn't have.
        fn key_of(to: discovery::Destination) -> Option<K>;

        /// Messages go out from `source` from now on.
        fn set_source(&mut self, source: Source);
    }

    /// The receive side of a medium whose nodes discovery (CBUS-2) gives their addresses: CAN.
    pub trait DiscoveryRx {
        /// Keeps the messages to `node` from now on, or only those to every node with `None`.
        fn set_own(&mut self, node: Option<NodeId>);
    }

    /// A server's part in the bus's time (CBUS-5): [NoTime], [Timing] or `TimingOn` on several buses. Sealed.
    pub trait Time: sealed::Sealed {
        /// Whether there is one: without, a server leaves out the code for it.
        const SERVES: bool;

        /// Whether `message` was a sync, taken. `stamp` is when its frame started on the wire.
        fn receive(
            &mut self,
            now: Instant,
            from: Source,
            stamp: Option<Instant>,
            message: &[u8],
        ) -> bool;

        /// When there is something to send or ask for next, on the server's clock.
        fn wake(&self, now: Instant) -> Option<Instant>;

        /// Tells the node's rank in each group, before each [TimeMedium::poll_transmit]: it can change at any time.
        #[inline(always)]
        fn set_members(&mut self, _rank_of: impl Fn(GroupId) -> Option<u8>) {}

        /// The node id by discovery changed, or may have: nothing goes out with another one from now on. Never called
        /// without discovery.
        #[inline(always)]
        fn set_id(&mut self, _id: Option<NodeId>) {}
    }

    /// No part in the bus's time: the shared clock has its own source.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct NoTime;

    impl Time for NoTime {
        const SERVES: bool = false;

        #[inline(always)]
        fn receive(
            &mut self,
            _now: Instant,
            _from: Source,
            _stamp: Option<Instant>,
            _message: &[u8],
        ) -> bool {
            false
        }

        #[inline(always)]
        fn wake(&self, _now: Instant) -> Option<Instant> {
            None
        }
    }

    /// A [Chorus] with a part in the bus's time: it steers the shared clock `C`.
    pub type ChorusTiming<
        'a,
        F,
        const GROUPS: usize,
        const SYNCS: usize,
        const BYTES: usize,
        const AT: usize,
        D,
        C,
    > = Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D, Timing<'a, C>>;

    /// A node's [NodeTime] in its server, with the shared clock it steers.
    pub struct Timing<'a, C> {
        time: &'a mut NodeTime,
        clock: C,
    }

    #[cfg(feature = "schedule")]
    impl<C> Timing<'_, C> {
        pub(super) fn node_time(&mut self) -> &mut NodeTime {
            self.time
        }
    }

    impl<C: BusClock> Time for Timing<'_, C> {
        const SERVES: bool = true;

        fn receive(
            &mut self,
            now: Instant,
            from: Source,
            stamp: Option<Instant>,
            message: &[u8],
        ) -> bool {
            self.time.receive(
                micros(now),
                from,
                stamp.map(micros),
                message,
                &mut self.clock,
            )
        }

        fn wake(&self, now: Instant) -> Option<Instant> {
            Some(Instant::from_micros(self.time.poll_at(micros(now)).raw()))
        }
    }

    /// The transmit side of a medium that can tell when a frame started on the wire: CAN.
    pub trait TimeTx<K> {
        /// The key of messages to every node, `None` on a medium without one.
        fn every_node() -> Option<K>;

        /// The id messages go out from, when the node can be the time leader: `None` without an id, and from a driver
        /// that doesn't stamp what it sends.
        fn time_source(&mut self) -> Option<wire_weaver::NodeId>;

        /// The next marked frame ([mark](crate::MessageTx::mark)) that went out since the last call.
        fn take_tx_stamp(&mut self) -> Option<TxStamp>;
    }

    /// What [Discovery] sends, on a medium that can move the node to another address. Sealed.
    pub trait DiscoveryMedium<K, Tx, Rx>: Discovery {
        /// [BusMedium::poll_transmit].
        fn poll_transmit<'b>(
            &mut self,
            now: Instant,
            shared: impl FnOnce() -> SharedTime,
            tx: &mut Tx,
            rx: &mut Rx,
            out: &'b mut [u8],
        ) -> Option<BusReply<'b, K>>;
    }

    impl<K, Tx, Rx> DiscoveryMedium<K, Tx, Rx> for NoDiscovery {
        #[inline(always)]
        fn poll_transmit<'b>(
            &mut self,
            _now: Instant,
            _shared: impl FnOnce() -> SharedTime,
            _tx: &mut Tx,
            _rx: &mut Rx,
            _out: &'b mut [u8],
        ) -> Option<BusReply<'b, K>> {
            None
        }
    }

    /// Heartbeats, the allocator's call of a node without an id, and replies to discovery's requests.
    impl<K, Tx: DiscoveryTx<K>, Rx: DiscoveryRx, N: NodeKind> DiscoveryMedium<K, Tx, Rx>
        for Discovering<'_, '_, N>
    {
        fn poll_transmit<'b>(
            &mut self,
            now: Instant,
            shared: impl FnOnce() -> SharedTime,
            tx: &mut Tx,
            rx: &mut Rx,
            out: &'b mut [u8],
        ) -> Option<BusReply<'b, K>> {
            if let Some(event) = self.discovery.due(micros(now), shared()) {
                self.keep(event);
            }
            let transmit = self.discovery.poll_transmit(micros(now), out);
            // a poll ends the listening before a fixed id: the medium follows before the message goes out
            let source = self.discovery.source();
            if self.source != Some(source) {
                self.source = Some(source);
                tx.set_source(source);
                rx.set_own(self.discovery.node());
            }
            let transmit = transmit?;
            // CAN has a key for every destination of discovery: all, the allocator and the node ids that asked. On a
            // medium without one, this message is dropped and ends the round. Nothing else is lost: what is still due
            // keeps `wake` in the past, so the next round starts at once.
            Some(BusReply {
                to: Tx::key_of(transmit.destination)?,
                priority: Priority::NORMAL,
                message: transmit.bytes,
                mark: None,
            })
        }
    }

    pub(super) fn candidate(node: wire_weaver::NodeId, uid_hash: Option<UidHash>) -> Candidate {
        Candidate {
            node: NodeId(UNib32(u32::from(node.0))),
            uid_hash,
        }
    }

    /// What [Time] sends, on a medium that can tell when a frame started. Sealed.
    pub trait TimeMedium<K, Tx>: Time {
        /// [BusMedium::poll_transmit]. `uid_hash` is what the node's heartbeats tell of its unique id.
        fn poll_transmit<'b>(
            &mut self,
            now: Instant,
            uid_hash: Option<UidHash>,
            tx: &mut Tx,
            out: &'b mut [u8],
        ) -> Option<BusReply<'b, K>>;
    }

    impl<K, Tx> TimeMedium<K, Tx> for NoTime {
        #[inline(always)]
        fn poll_transmit<'b>(
            &mut self,
            _now: Instant,
            _uid_hash: Option<UidHash>,
            _tx: &mut Tx,
            _out: &'b mut [u8],
        ) -> Option<BusReply<'b, K>> {
            None
        }
    }

    impl<K, Tx: TimeTx<K>, C: BusClock> TimeMedium<K, Tx> for Timing<'_, C> {
        fn poll_transmit<'b>(
            &mut self,
            now: Instant,
            uid_hash: Option<UidHash>,
            tx: &mut Tx,
            out: &'b mut [u8],
        ) -> Option<BusReply<'b, K>> {
            while let Some(stamp) = tx.take_tx_stamp() {
                self.time
                    .started(stamp.mark, micros(stamp.started), &self.clock);
            }
            let own = tx.time_source();
            let own = own.map(|node| candidate(node, uid_hash));
            let sync = self
                .time
                .poll_transmit(micros(now), own, &mut self.clock, out)?;
            Some(BusReply {
                to: Tx::every_node()?,
                priority: SYNC_PRIORITY,
                message: sync.bytes,
                mark: Some(sync.mark),
            })
        }
    }

    impl<
        K: NodeKey,
        F: Fn() -> SharedTime,
        const GROUPS: usize,
        const SYNCS: usize,
        const BYTES: usize,
        const AT: usize,
        D: Discovery,
        T: Time,
    > BusRequests<K> for Chorus<'_, F, GROUPS, SYNCS, BYTES, AT, D, T>
    {
        const SERVES: bool = true;
        type Later<'s> = Later<'s>;

        fn split(scratch: &mut [u8], answers: bool) -> (&mut [u8], Later<'_>) {
            let later = (BYTES + REPLY_HEAD).min(scratch.len() / 2);
            let (reply, later) = scratch.split_at_mut(scratch.len() - later);
            (reply, Later(answers.then_some(later)))
        }

        fn answers(&self) -> bool {
            self.has_id()
        }

        fn receive<'b>(
            &mut self,
            now: Instant,
            from: K,
            addressed: Addressed,
            message: &[u8],
            out: &'b mut [u8],
        ) -> Option<BusReply<'b, K>> {
            if D::SERVES || T::SERVES {
                let source = source_of(from);
                if self.time.receive(now, source, addressed.stamp, message) {
                    return None;
                }
                let shared = || (self.shared)();
                let had = self.discovery.node();
                let taken = self.discovery.receive(now, source, message, shared);
                if had.is_some() && self.discovery.node() != had {
                    // Requests to the old id that wait would run on a board that no longer has it. Those to all and
                    // to its groups stay, see `has_id`. Only a message takes an id away, so this comes before the next
                    // `due`. A staged value stays, it is the board's and not the id's. A deferred answer goes out from
                    // the new id, where its requester no longer expects it, or not at all without one.
                    self.node.forget_own();
                    self.time.set_id(self.discovery.node());
                }
                if taken {
                    return None;
                }
            }
            let received = Received {
                from: from.node(),
                to: match addressed.to {
                    Destination::Device => ww_chorus::Destination::Node,
                    Destination::Group(group) => ww_chorus::Destination::Group(GroupId(group)),
                    Destination::All => ww_chorus::Destination::All,
                },
                priority: addressed.priority,
                message,
            };
            let answer = if from.is_node() {
                self.node.receive(&received, &self.shared, out)
            } else {
                self.node.receive_anonymous(&received, &self.shared, out)
            }?;
            self.reply(answer)
        }

        fn next<'q, 'b>(&'q mut self, out: &'b mut [u8]) -> Option<BusNext<'q, 'b, K>> {
            if AT != 0 && !self.node.has_work() {
                let refused = loop {
                    match self.node.due((self.shared)(), &mut *out) {
                        Due::Nothing => return None,
                        // without a reply to send, the next one that is due has its turn
                        Due::Refused(answer) => {
                            if let Some(reply) = self.reply(answer) {
                                break Some(InScratch::new(reply));
                            }
                        }
                        Due::Run => break None,
                    }
                };
                if let Some(refused) = refused {
                    return Some(BusNext::Reply(refused.of(out)));
                }
            }
            let (origin, request) = self.node.next_request()?;
            Some(BusNext::Run(origin, request))
        }

        fn answered<'b>(&mut self, event: &[u8], out: &'b mut [u8]) -> Option<BusReply<'b, K>> {
            let answer = self.node.answered(event, out)?;
            self.reply(answer)
        }

        fn rearm(&mut self, now: Instant) {
            let mut wake = None;
            if AT != 0 {
                let sleep = self.node.sleep((self.shared)());
                wake = sleep.map(|sleep| after(now, sleep.get()));
            }
            if D::SERVES
                && let Some(other) = self.discovery.wake(now, (self.shared)())
            {
                wake = Some(wake.map_or(other, |wake: Instant| wake.min(other)));
            }
            if T::SERVES
                && let Some(other) = self.time.wake(now)
            {
                wake = Some(wake.map_or(other, |wake: Instant| wake.min(other)));
            }
            self.wake = wake;
        }

        fn wake(&self) -> Option<Instant> {
            if AT == 0 && !D::SERVES && !T::SERVES {
                return None;
            }
            self.wake
        }

        fn clear(&mut self) {
            self.node.clear();
            self.wake = None;
        }

        fn forget_if(&mut self, gone: &dyn Fn(&[u8]) -> bool) -> Option<Unanswered> {
            let (connection, waiting) = self.node.forget_if(gone)?;
            Some(Unanswered {
                connection,
                seq: waiting.seq,
                priority: waiting.priority,
            })
        }

        fn dropped<'b>(
            &mut self,
            request: Unanswered,
            event: &[u8],
            out: &'b mut [u8],
        ) -> Option<BusReply<'b, K>> {
            let to = requester(request.connection)?;
            let message = translate(event, out)?;
            self.reply(Answer {
                to,
                priority: request.priority,
                message,
            })
        }
    }

    /// The bus's time first, then what discovery has to say.
    impl<
        K,
        Tx,
        Rx,
        F: Fn() -> SharedTime,
        const GROUPS: usize,
        const SYNCS: usize,
        const BYTES: usize,
        const AT: usize,
        D: DiscoveryMedium<K, Tx, Rx>,
        T: TimeMedium<K, Tx>,
    > BusMedium<K, Tx, Rx> for Chorus<'_, F, GROUPS, SYNCS, BYTES, AT, D, T>
    {
        const SENDS: bool = D::SERVES || T::SERVES;

        fn poll_transmit<'b>(
            &mut self,
            now: Instant,
            tx: &mut Tx,
            rx: &mut Rx,
            out: &'b mut [u8],
        ) -> Option<BusReply<'b, K>> {
            if T::SERVES {
                let node = &*self.node;
                self.time.set_members(|group| node.rank(group));
            }
            // a sync is 8 bytes: `out` serves discovery once none is due
            let uid_hash = self.discovery.uid_hash();
            if T::SERVES
                && let Some(sync) = self.time.poll_transmit(now, uid_hash, tx, &mut *out)
            {
                let BusReply {
                    to,
                    priority,
                    message,
                    mark,
                } = sync;
                let len = message.len();
                return Some(BusReply {
                    to,
                    priority,
                    message: out.get(..len)?,
                    mark,
                });
            }
            let sent = (self.discovery).poll_transmit(now, || (self.shared)(), tx, rx, out);
            if D::SERVES && T::SERVES {
                self.time.set_id(self.discovery.node());
            }
            sent
        }
    }

    /// A part in discovery (CBUS-2) without a Chorus node, given with `with_discovery_only`: for a program that serves
    /// no role, is in no group and has no sync point, such as a bootloader. It leaves out the code that runs requests of
    /// the bus.
    ///
    /// Hosts find it by its unique id, give it a node id and open sessions, as with a [Chorus]. Every other request of
    /// the bus gets no answer, where a [Chorus] says that it doesn't serve the role. There is no shared clock, so a
    /// bit-rate switch at a shared time is refused.
    pub struct DiscoveryOnly<'a, 'c, N = AnyNode> {
        discovery: Discovering<'a, 'c, N>,
        wake: Option<Instant>,
    }

    impl<'a, 'c, N: NodeKind> DiscoveryOnly<'a, 'c, N> {
        /// `discovery` is a `static` of the firmware.
        pub fn new(discovery: &'a mut NodeDiscovery<'c, N>) -> Self {
            DiscoveryOnly {
                discovery: Discovering::new(discovery),
                // the first round puts the node's address on the medium and sends what is due
                wake: Some(Instant::from_micros(0)),
            }
        }

        /// The node's discovery, to set the health and mode its heartbeat tells.
        pub fn discovery(&mut self) -> &mut NodeDiscovery<'c, N> {
            self.discovery.discovery
        }

        /// What discovery told the node to do since the last call, see [Chorus::take_event].
        pub fn take_event(&mut self) -> Option<Event> {
            self.discovery.take_event()
        }
    }

    impl<K: NodeKey, N: NodeKind> BusRequests<K> for DiscoveryOnly<'_, '_, N> {
        const SERVES: bool = true;
        type Later<'s> = NoChorus;

        #[inline(always)]
        fn split(scratch: &mut [u8], _answers: bool) -> (&mut [u8], NoChorus) {
            (scratch, NoChorus)
        }

        #[inline(always)]
        fn answers(&self) -> bool {
            false
        }

        fn receive<'b>(
            &mut self,
            now: Instant,
            from: K,
            _addressed: Addressed,
            message: &[u8],
            _out: &'b mut [u8],
        ) -> Option<BusReply<'b, K>> {
            let shared = || SharedTime::Free;
            (self.discovery).receive(now, source_of(from), message, shared);
            None
        }

        #[inline(always)]
        fn next<'q, 'b>(&'q mut self, _out: &'b mut [u8]) -> Option<BusNext<'q, 'b, K>> {
            None
        }

        #[inline(always)]
        fn answered<'b>(&mut self, _event: &[u8], _out: &'b mut [u8]) -> Option<BusReply<'b, K>> {
            None
        }

        fn rearm(&mut self, now: Instant) {
            self.wake = self.discovery.wake(now, SharedTime::Free);
        }

        fn wake(&self) -> Option<Instant> {
            self.wake
        }

        fn clear(&mut self) {
            self.wake = None;
        }
    }

    impl<K, Tx: DiscoveryTx<K>, Rx: DiscoveryRx, N: NodeKind> BusMedium<K, Tx, Rx>
        for DiscoveryOnly<'_, '_, N>
    {
        const SENDS: bool = true;

        fn poll_transmit<'b>(
            &mut self,
            now: Instant,
            tx: &mut Tx,
            rx: &mut Rx,
            out: &'b mut [u8],
        ) -> Option<BusReply<'b, K>> {
            (self.discovery).poll_transmit(now, || SharedTime::Free, tx, rx, out)
        }
    }

    /// The sender `from` as discovery knows it.
    fn source_of<K: NodeKey>(from: K) -> Source {
        let id = u32::from(from.node().0);
        match from.is_node() {
            true => Source::Node(NodeId(UNib32(id))),
            false => Source::Anonymous(PseudoId(id)),
        }
    }

    /// The buffer for the replies of handlers that answer later, `None` while the node answers nothing.
    #[derive(Default)]
    pub struct Later<'s>(Option<&'s mut [u8]>);

    impl<K: NodeKey> LaterReplies<K> for Later<'_> {
        const SERVES: bool = true;

        fn reply(
            &mut self,
            connection: ConnectionId,
            priority: Priority,
            event: &[u8],
        ) -> Option<BusReply<'_, K>> {
            Some(BusReply {
                to: K::from_node(requester(connection)?)?,
                priority,
                message: translate(event, self.0.as_deref_mut()?)?,
                mark: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::NodeKey;
    use wire_weaver::NodeId;
    use ww_link::can::{CanNodeId, SourceId};

    #[test]
    fn replies_go_to_node_ids_only() {
        let node = CanNodeId::new(5).map(SourceId::Node);
        assert_eq!(SourceId::from_node(NodeId(5)), node);
        assert_eq!(SourceId::from_node(NodeId(0x61)), None);
        assert_eq!(SourceId::new(0x61).map(NodeKey::node), Some(NodeId(0x61)));
        assert_eq!(SourceId::new(0x61).map(NodeKey::is_node), Some(false));
        assert_eq!(node.map(NodeKey::is_node), Some(true));
    }
}
