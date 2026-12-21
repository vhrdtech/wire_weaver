//! Requests of the bus (Chorus, CBUS-3) on a [Server](crate::Server): what the server asks its node, and the node
//! itself (`Chorus`, feature `chorus`). A server without one ([NoChorus], the default) has no code for it and drops
//! such messages.
//!
//! They need no session: a message on Data1 goes to the node, which makes requests of it for the same backend that
//! serves the sessions, and each reply goes to the node that asked.

use crate::link::SessionKey;
use crate::time::Instant;
use crate::transport::Addressed;
use wire_weaver::{CallContext, ConnectionId, NodeId, Priority};

/// The key of a medium that numbers its nodes: whom a node's reply goes to.
pub trait NodeKey: SessionKey {
    /// The key of `node`, `None` for an id the medium doesn't have.
    fn from_node(node: NodeId) -> Option<Self>;

    /// The node's id.
    fn node(self) -> NodeId;
}

impl NodeKey for ww_link::can::CanNodeId {
    fn from_node(node: NodeId) -> Option<Self> {
        u8::try_from(node.0).ok().and_then(Self::new)
    }

    fn node(self) -> NodeId {
        NodeId(u16::from(self.get()))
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
    /// [next](Self::next).
    fn receive<'b>(
        &mut self,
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

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::NoChorus {}
    #[cfg(feature = "chorus")]
    impl<F, const G: usize, const S: usize, const B: usize, const AT: usize> Sealed
        for super::Chorus<'_, F, G, S, B, AT>
    {
    }
    #[cfg(feature = "chorus")]
    impl Sealed for super::Later<'_> {}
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
pub use node::{Chorus, Later};

#[cfg(feature = "chorus")]
mod node {
    use super::{BusNext, BusReply, BusRequests, LaterReplies, NodeKey};
    use crate::time::Instant;
    use crate::transport::{Addressed, Destination};
    use core::time::Duration;
    use wire_weaver::{ConnectionId, Priority};
    use ww_chorus::{Answer, Due, GroupId, Node, Received, requester, translate};
    use ww_client_server::held::SharedTime;

    /// What a reply on the bus has around the value: its kind, the seq and the kind of an error.
    const REPLY_HEAD: usize = 8;

    /// A server's Chorus node and the shared clock its times are on, given with `with_chorus`.
    pub struct Chorus<
        'a,
        F,
        const GROUPS: usize = { ww_chorus::GROUPS_DEFAULT },
        const SYNCS: usize = { ww_chorus::SYNCS_DEFAULT },
        const BYTES: usize = { ww_chorus::BYTES_DEFAULT },
        const AT: usize = 0,
    > {
        node: &'a mut Node<GROUPS, SYNCS, BYTES, AT>,
        shared: F,
        wake: Option<Instant>,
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
            }
        }

        /// The node, to join a group or read what it counted.
        pub fn node(&mut self) -> &mut Node<GROUPS, SYNCS, BYTES, AT> {
            self.node
        }
    }

    impl<
        K: NodeKey,
        F: Fn() -> SharedTime,
        const GROUPS: usize,
        const SYNCS: usize,
        const BYTES: usize,
        const AT: usize,
    > BusRequests<K> for Chorus<'_, F, GROUPS, SYNCS, BYTES, AT>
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
            from: K,
            addressed: Addressed,
            message: &[u8],
            out: &'b mut [u8],
        ) -> Option<BusReply<'b, K>> {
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
            if AT != 0 {
                let sleep = self.node.sleep((self.shared)());
                self.wake = sleep.map(|sleep| now + Duration::from_micros(sleep.get()));
            }
        }

        fn wake(&self) -> Option<Instant> {
            if AT == 0 {
                return None;
            }
            self.wake
        }

        fn clear(&mut self) {
            self.node.clear();
            self.wake = None;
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
    }
}
