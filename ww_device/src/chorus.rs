//! Requests of the bus (Chorus, CBUS-3) on a [Server](crate::Server): what the server asks its node, and the node
//! itself (`Chorus`, feature `chorus`). A server without one ([NoChorus], the default) has no code for it and drops
//! such messages.
//!
//! They need no session: a message on Data1 goes to the node, which makes requests of it for the same backend that
//! serves the sessions, and each reply goes to the node that asked.
//!
//! A node that takes part in discovery (CBUS-2) has its `NodeDiscovery` in the server too (`with_discovery`): it
//! takes its own messages before the node, sends heartbeats, and sets the node's address on the medium.

use crate::link::SessionKey;
use crate::time::Instant;
use crate::transport::{Addressed, MessageRx, MessageTx};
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

    /// The part of `scratch` the server's replies go in, and the part for [Self::Later].
    fn split(scratch: &mut [u8]) -> (&mut [u8], Self::Later<'_>);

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

    /// Forgets every request that waits: the medium is gone.
    fn clear(&mut self);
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

/// What a server's bus does with the medium itself: discovery (CBUS-2) sends from the node's own address and to
/// every node. Sealed as [BusRequests] is; only a `Chorus` with discovery has code for it.
pub trait BusMedium<Tx: MessageTx, Rx: MessageRx>: sealed::Sealed {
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
    ) -> Option<BusReply<'b, Tx::Key>>;
}

impl<Tx: MessageTx, Rx: MessageRx> BusMedium<Tx, Rx> for NoChorus {
    const SENDS: bool = false;

    #[inline(always)]
    fn poll_transmit<'b>(
        &mut self,
        _now: Instant,
        _tx: &mut Tx,
        _rx: &mut Rx,
        _out: &'b mut [u8],
    ) -> Option<BusReply<'b, Tx::Key>> {
        None
    }
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::NoChorus {}
    #[cfg(feature = "chorus")]
    impl<F, const G: usize, const S: usize, const B: usize, const AT: usize, D> Sealed
        for super::Chorus<'_, F, G, S, B, AT, D>
    {
    }
    #[cfg(feature = "chorus")]
    impl Sealed for super::Later<'_> {}
    #[cfg(feature = "chorus")]
    impl Sealed for super::NoDiscovery {}
    #[cfg(feature = "chorus")]
    impl Sealed for super::Discovering<'_, '_> {}
}

/// No Chorus node: the server's default.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoChorus;

impl<K> BusRequests<K> for NoChorus {
    const SERVES: bool = false;
    type Later<'s> = NoChorus;

    #[inline(always)]
    fn split(scratch: &mut [u8]) -> (&mut [u8], NoChorus) {
        (scratch, NoChorus)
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
pub use node::{Chorus, Discovering, Discovery, DiscoveryRx, DiscoveryTx, Later, NoDiscovery};

#[cfg(feature = "chorus")]
mod node {
    use super::{BusMedium, BusNext, BusReply, BusRequests, LaterReplies, NodeKey, sealed};
    use crate::time::Instant;
    use crate::transport::{Addressed, Destination, MessageRx, MessageTx};
    use core::time::Duration;
    use wire_weaver::shrink_wrap::UNib32;
    use wire_weaver::{ConnectionId, Priority};
    use ww_chorus::discovery::{self, Event, KeptId, NodeDiscovery, PseudoId, Source, Taken};
    use ww_chorus::ww_chorus_api::NodeId;
    use ww_chorus::{Answer, Due, GroupId, Node, Received, requester, translate};
    use ww_client_server::held::SharedTime;
    use ww_client_server::ww_si::origins::DeviceMicros;

    /// What a reply on the bus has around the value: its kind, the seq and the kind of an error.
    const REPLY_HEAD: usize = 8;

    /// A server's Chorus node and the shared clock its times are on, given with `with_chorus`, and its part in
    /// discovery, given with `with_discovery` ([NoDiscovery] until then).
    pub struct Chorus<
        'a,
        F,
        const GROUPS: usize = { ww_chorus::GROUPS_DEFAULT },
        const SYNCS: usize = { ww_chorus::SYNCS_DEFAULT },
        const BYTES: usize = { ww_chorus::BYTES_DEFAULT },
        const AT: usize = 0,
        D = NoDiscovery,
    > {
        node: &'a mut Node<GROUPS, SYNCS, BYTES, AT>,
        shared: F,
        wake: Option<Instant>,
        discovery: D,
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
            }
        }

        /// Takes part in discovery with `discovery`, a `static` of the firmware.
        pub fn with_discovery<'c>(
            self,
            discovery: &'a mut NodeDiscovery<'c>,
        ) -> Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, Discovering<'a, 'c>> {
            Chorus {
                node: self.node,
                shared: self.shared,
                // the first `handle` puts the node's address on the medium and sends what is due
                wake: Some(Instant::from_micros(0)),
                discovery: Discovering {
                    discovery,
                    source: None,
                    node: None,
                    conflict: None,
                    bit_rate: None,
                },
            }
        }
    }

    impl<'a, F, const GROUPS: usize, const SYNCS: usize, const BYTES: usize, const AT: usize, D>
        Chorus<'a, F, GROUPS, SYNCS, BYTES, AT, D>
    {
        /// The node, to join a group or read what it counted.
        pub fn node(&mut self) -> &mut Node<GROUPS, SYNCS, BYTES, AT> {
            self.node
        }
    }

    impl<'c, F, const GROUPS: usize, const SYNCS: usize, const BYTES: usize, const AT: usize>
        Chorus<'_, F, GROUPS, SYNCS, BYTES, AT, Discovering<'_, 'c>>
    {
        /// The node's discovery, to set the health and mode its heartbeat tells.
        pub fn discovery(&mut self) -> &mut NodeDiscovery<'c> {
            self.discovery.discovery
        }

        /// What discovery told the node to do since the last call. A new node id comes first: the firmware keeps it
        /// over reboots, the server moves the node to it on the medium. An id conflict is for the fault lamp, which
        /// follows [NodeDiscovery::conflict]. A bit rate is the firmware's to set in
        /// the CAN controller, and in its settings only for [Event::SetBitRate]. Asked after each `handle`.
        pub fn take_event(&mut self) -> Option<Event> {
            let discovery = &mut self.discovery;
            discovery
                .node
                .take()
                .map(Event::NodeId)
                .or_else(|| discovery.conflict.take().map(Event::IdConflict))
                .or_else(|| discovery.bit_rate.take())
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
        fn wake(&self, _now: Instant, _shared: SharedTime) -> Option<Instant> {
            None
        }
    }

    /// A node's [NodeDiscovery] in its server, with what it told the node and the firmware hasn't taken yet.
    pub struct Discovering<'a, 'c> {
        discovery: &'a mut NodeDiscovery<'c>,
        /// Where the medium sends from, `None` before the first poll
        source: Option<Source>,
        node: Option<Option<KeptId>>,
        conflict: Option<NodeId>,
        bit_rate: Option<Event>,
    }

    impl Discovering<'_, '_> {
        fn keep(&mut self, event: Event) {
            match event {
                Event::NodeId(node) => {
                    self.node = Some(node);
                    self.conflict = None;
                }
                Event::IdConflict(node) => self.conflict = Some(node),
                // the last one stands: a kept bit rate is taken too, and a return undoes a trial
                Event::SetBitRate(_) | Event::TryBitRate(_) | Event::ReturnBitRate => {
                    self.bit_rate = Some(event);
                }
            }
        }
    }

    impl Discovery for Discovering<'_, '_> {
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

        fn wake(&self, now: Instant, shared: SharedTime) -> Option<Instant> {
            let send = Instant::from_micros(self.discovery.poll_at().raw());
            let switch = self.discovery.sleep(micros(now), shared);
            let switch = switch.map(|sleep| now + Duration::from_micros(sleep.get()));
            Some(switch.map_or(send, |switch| switch.min(send)))
        }
    }

    fn micros(now: Instant) -> DeviceMicros<u64> {
        DeviceMicros::from_raw(now.as_micros())
    }

    /// The transmit side of a medium whose nodes discovery (CBUS-2) gives their addresses: CAN.
    pub trait DiscoveryTx: MessageTx {
        /// The key of messages to `to`, `None` for an address the medium doesn't have.
        fn key_of(to: discovery::Destination) -> Option<Self::Key>;

        /// Messages go out from `source` from now on.
        fn set_source(&mut self, source: Source);
    }

    /// The receive side of a medium whose nodes discovery (CBUS-2) gives their addresses: CAN.
    pub trait DiscoveryRx: MessageRx {
        /// Keeps the messages to `node` from now on, or only those to every node with `None`.
        fn set_own(&mut self, node: Option<NodeId>);
    }

    impl<
        K: NodeKey,
        F: Fn() -> SharedTime,
        const GROUPS: usize,
        const SYNCS: usize,
        const BYTES: usize,
        const AT: usize,
        D: Discovery,
    > BusRequests<K> for Chorus<'_, F, GROUPS, SYNCS, BYTES, AT, D>
    {
        const SERVES: bool = true;
        type Later<'s> = Later<'s>;

        fn split(scratch: &mut [u8]) -> (&mut [u8], Later<'_>) {
            let later = (BYTES + REPLY_HEAD).min(scratch.len() / 2);
            let (reply, later) = scratch.split_at_mut(scratch.len() - later);
            (reply, Later(later))
        }

        fn receive<'b>(
            &mut self,
            now: Instant,
            from: K,
            addressed: Addressed,
            message: &[u8],
            out: &'b mut [u8],
        ) -> Option<BusReply<'b, K>> {
            if D::SERVES {
                let id = u32::from(from.node().0);
                let source = match from.is_node() {
                    true => Source::Node(NodeId(UNib32(id))),
                    false => Source::Anonymous(PseudoId(id)),
                };
                let shared = || (self.shared)();
                if self.discovery.receive(now, source, message, shared) {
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
            reply(self.node.receive(&received, &self.shared, out)?)
        }

        fn next<'q, 'b>(&'q mut self, out: &'b mut [u8]) -> Option<BusNext<'q, 'b, K>> {
            if AT != 0 && !self.node.has_work() {
                match self.node.due((self.shared)(), out) {
                    Due::Nothing => return None,
                    Due::Refused(answer) => return reply(answer).map(BusNext::Reply),
                    Due::Run => {}
                }
            }
            let (origin, request) = self.node.next_request()?;
            Some(BusNext::Run(origin, request))
        }

        fn answered<'b>(&mut self, event: &[u8], out: &'b mut [u8]) -> Option<BusReply<'b, K>> {
            reply(self.node.answered(event, out)?)
        }

        fn rearm(&mut self, now: Instant) {
            let mut wake = None;
            if AT != 0 {
                let sleep = self.node.sleep((self.shared)());
                wake = sleep.map(|sleep| now + Duration::from_micros(sleep.get()));
            }
            if D::SERVES
                && let Some(other) = self.discovery.wake(now, (self.shared)())
            {
                wake = Some(wake.map_or(other, |wake: Instant| wake.min(other)));
            }
            self.wake = wake;
        }

        fn wake(&self) -> Option<Instant> {
            if AT == 0 && !D::SERVES {
                return None;
            }
            self.wake
        }

        fn clear(&mut self) {
            self.node.clear();
            self.wake = None;
        }
    }

    /// Without discovery, the node sends nothing of its own.
    impl<
        Tx: MessageTx,
        Rx: MessageRx,
        F,
        const GROUPS: usize,
        const SYNCS: usize,
        const BYTES: usize,
        const AT: usize,
    > BusMedium<Tx, Rx> for Chorus<'_, F, GROUPS, SYNCS, BYTES, AT>
    {
        const SENDS: bool = false;

        #[inline(always)]
        fn poll_transmit<'b>(
            &mut self,
            _now: Instant,
            _tx: &mut Tx,
            _rx: &mut Rx,
            _out: &'b mut [u8],
        ) -> Option<BusReply<'b, Tx::Key>> {
            None
        }
    }

    /// Heartbeats, the allocator's call of a node without an id, and replies to discovery's requests.
    impl<
        Tx: DiscoveryTx,
        Rx: DiscoveryRx,
        F: Fn() -> SharedTime,
        const GROUPS: usize,
        const SYNCS: usize,
        const BYTES: usize,
        const AT: usize,
    > BusMedium<Tx, Rx> for Chorus<'_, F, GROUPS, SYNCS, BYTES, AT, Discovering<'_, '_>>
    {
        const SENDS: bool = true;

        fn poll_transmit<'b>(
            &mut self,
            now: Instant,
            tx: &mut Tx,
            rx: &mut Rx,
            out: &'b mut [u8],
        ) -> Option<BusReply<'b, Tx::Key>> {
            let discovering = &mut self.discovery;
            if let Some(event) = discovering.discovery.due(micros(now), (self.shared)()) {
                discovering.keep(event);
            }
            let transmit = discovering.discovery.poll_transmit(micros(now), out);
            // a poll ends the listening before a fixed id: the medium follows before the message goes out
            let source = discovering.discovery.source();
            if discovering.source != Some(source) {
                discovering.source = Some(source);
                tx.set_source(source);
                rx.set_own(discovering.discovery.node());
            }
            let transmit = transmit?;
            Some(BusReply {
                to: Tx::key_of(transmit.destination)?,
                priority: Priority::NORMAL,
                message: transmit.bytes,
            })
        }
    }

    fn reply<K: NodeKey>(answer: Answer<'_>) -> Option<BusReply<'_, K>> {
        Some(BusReply {
            to: K::from_node(answer.to)?,
            priority: answer.priority,
            message: answer.message,
        })
    }

    /// The buffer for the replies of handlers that answer later.
    #[derive(Default)]
    pub struct Later<'s>(&'s mut [u8]);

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
                message: translate(event, self.0)?,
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
