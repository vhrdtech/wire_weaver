//! Who asked for a call, and under which terms: [CallContext], the same for a request served by a device or a host
//! service and for a call in the same process (SRV-48).

use exact_units::Millis;

use crate::Priority;
pub use ww_trace_context::{SpanId, TraceContext, TraceFlags, TraceId};

/// Who asked and under which terms: one value per call, `no_std`, `Copy`, no allocator.
///
/// A server handler reads it from its `Context` ([Context::call](crate::Context::call)), a function of an API's local
/// trait (CLT-57) takes it as its first argument (`cx: &CallContext`), so a policy check or a log line reads the same
/// whether the call came over a link or from the same process. A caller in the same process passes
/// [CallContext::local]; a server builds one from the transport and the request.
///
/// Fields are public for reading and for changing a copy (`let mut cx = CallContext::local(); cx.deadline = ..`);
/// new ones may be added, so a value is made with [local](Self::local) or [new](Self::new).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[non_exhaustive]
pub struct CallContext {
    /// Sequence number of the request, 0 if the caller doesn't expect a reply and for calls in the same process.
    pub seq: u32,
    /// How soon the call should be served and answered (CLT-50), [Priority::NORMAL] unless set.
    pub priority: Priority,
    /// Who asked, as the transport saw it: never from the caller's own words. For a request a mount forwarder sent
    /// on, the peer the forwarder's own transport saw, when this server trusts the forwarder (SRV-79,
    /// [forwarded](Self::forwarded)).
    pub peer: Peer,
    /// W3C trace context of the caller, if it sent one.
    pub trace: Option<TraceContext>,
    /// What was left of the caller's time budget when the call arrived, None for no limit.
    pub deadline: Option<Millis<u32>>,
    /// The connection the call came on, to tell the callers of one server apart.
    pub connection: ConnectionId,
    /// [peer](Self::peer) is the word of a mount forwarder this server trusts (SRV-79): the client of another
    /// server that sent the request on. The connection's own peer is the forwarder.
    pub forwarded: bool,
    /// The application's own principal the call runs for (SRV-95): the person who approved an agent's call, as an
    /// authorization hook named it ([Verdict::AllowFor](crate::authorize::Verdict::AllowFor)) here or on a trusted
    /// mount forwarder before. Not who sent it: that is [peer](Self::peer). Only with `std`, so a firmware's
    /// [CallContext] stays its size.
    #[cfg(feature = "std")]
    pub principal: Option<Principal>,
    /// The server the call came through, as the host tagged it (SRV-100): a host that serves one API on several
    /// listeners, such as a person's socket and an agent's, tells them apart by it. [ServerTag::NONE] for a call in
    /// the same process and on a server the host gave no tag. Only with `std`, so a firmware's [CallContext] stays
    /// its size.
    #[cfg(feature = "std")]
    pub server: ServerTag,
}

impl CallContext {
    /// A call from the same process: [Peer::Local], no deadline and no trace, [Priority::NORMAL], `seq` 0.
    pub const fn local() -> Self {
        CallContext {
            seq: 0,
            priority: Priority::NORMAL,
            peer: Peer::Local,
            trace: None,
            deadline: None,
            connection: ConnectionId::LOCAL,
            forwarded: false,
            #[cfg(feature = "std")]
            principal: None,
            #[cfg(feature = "std")]
            server: ServerTag::NONE,
        }
    }

    /// A request `seq` from a peer that the transport doesn't identify ([Peer::Unknown]), as on a device:
    /// [Priority::NORMAL], no deadline and no trace.
    pub const fn new(seq: u32) -> Self {
        CallContext {
            seq,
            priority: Priority::NORMAL,
            peer: Peer::Unknown,
            trace: None,
            deadline: None,
            connection: ConnectionId::LOCAL,
            forwarded: false,
            #[cfg(feature = "std")]
            principal: None,
            #[cfg(feature = "std")]
            server: ServerTag::NONE,
        }
    }

    pub const fn with_priority(mut self, priority: Priority) -> Self {
        self.priority = priority;
        self
    }

    pub const fn with_peer(mut self, peer: Peer) -> Self {
        self.peer = peer;
        self
    }

    pub const fn with_trace(mut self, trace: TraceContext) -> Self {
        self.trace = Some(trace);
        self
    }

    pub const fn with_deadline(mut self, deadline: Millis<u32>) -> Self {
        self.deadline = Some(deadline);
        self
    }

    pub const fn with_connection(mut self, connection: ConnectionId) -> Self {
        self.connection = connection;
        self
    }

    /// This connection's context for one of its requests: the request's own `seq` and `priority`, the rest as is.
    /// Generated servers call it with the origin they are given.
    pub fn for_request(&self, seq: u32, priority: Priority) -> Self {
        Self {
            seq,
            priority,
            ..*self
        }
    }

    /// The call as a trusted mount forwarder says `peer` asked for it (SRV-79): [peer](Self::peer) and
    /// [forwarded](Self::forwarded).
    pub const fn forwarded_for(mut self, peer: Peer) -> Self {
        self.peer = peer;
        self.forwarded = true;
        self
    }

    /// The call as it runs for `principal` (SRV-95), see [principal](Self::principal).
    #[cfg(feature = "std")]
    pub const fn with_principal(mut self, principal: Principal) -> Self {
        self.principal = Some(principal);
        self
    }

    /// The call as it came through the server tagged `server` (SRV-100), see [server](Self::server).
    #[cfg(feature = "std")]
    pub const fn with_server(mut self, server: ServerTag) -> Self {
        self.server = server;
        self
    }

    /// The caller doesn't expect a reply (`seq` 0); always true for a call in the same process.
    pub const fn is_reply_expected(&self) -> bool {
        self.seq != 0
    }
}

impl Default for CallContext {
    /// [CallContext::local]
    fn default() -> Self {
        Self::local()
    }
}

/// Who asked, as the transport saw it (SRV-46): the kernel's word on a unix socket or a named pipe, a verified key,
/// an address.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub enum Peer {
    /// A call in the same process ([CallContext::local]).
    Local,
    /// A process on this machine, from the unix socket's peer credentials. `pid` is None where the system doesn't
    /// tell it (`getpeereid` on macOS).
    Unix {
        uid: Uid,
        gid: Gid,
        pid: Option<Pid>,
    },
    /// A process on this machine, from a named pipe's client (SRV-71): the account it runs as, from the token the
    /// pipe gives the server. `pid` is the client's process as it connected, for logs only: a process id is reused
    /// once that process is gone. Only with `std` (a Windows account is known to hosts only), so a firmware's
    /// [CallContext] stays its size.
    #[cfg(feature = "std")]
    Windows { sid: crate::Sid, pid: Option<Pid> },
    /// A peer that proved a key: an iroh node id, a client certificate's SPKI SHA-256.
    Key(PeerKey),
    /// A network peer known by its address only (TCP, UDP): an address is not an identity.
    Addr(core::net::SocketAddr),
    /// A node on a bus (CAN, RS-485), known by its node id only: an id is not an identity.
    Node(NodeId),
    /// The transport says nothing about the peer (USB, RTT, a link with one peer).
    Unknown,
}

// by hand: defmt has no Format for core::net addresses
#[cfg(feature = "defmt")]
impl defmt::Format for Peer {
    fn format(&self, f: defmt::Formatter<'_>) {
        use core::net::SocketAddr;
        match self {
            Peer::Local => defmt::write!(f, "Local"),
            Peer::Unix { uid, gid, pid } => {
                defmt::write!(f, "Unix {{ uid: {}, gid: {}, pid: {} }}", uid, gid, pid)
            }
            #[cfg(feature = "std")]
            Peer::Windows { sid, pid } => {
                defmt::write!(f, "Windows {{ sid: {}, pid: {} }}", sid, pid)
            }
            Peer::Key(key) => defmt::write!(f, "Key({})", key),
            Peer::Addr(SocketAddr::V4(a)) => {
                defmt::write!(f, "Addr({}:{})", a.ip().octets(), a.port())
            }
            Peer::Addr(SocketAddr::V6(a)) => {
                defmt::write!(f, "Addr([{}]:{})", a.ip().segments(), a.port())
            }
            Peer::Node(id) => defmt::write!(f, "Node({})", id.0),
            Peer::Unknown => defmt::write!(f, "Unknown"),
        }
    }
}

/// An application's own name for who a call runs for (SRV-95): a user or approver id of its own, such as a hash of a
/// person's name. The framework only carries it: from an authorization hook's [Verdict::AllowFor](
/// crate::authorize::Verdict::AllowFor) to the handler, and through a trusted mount forwarder to the backend.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Principal(pub u64);

/// The tag a host gives a server (SRV-100), which every call it serves carries in [CallContext::server]: the
/// transport's word on which listener a client came through, never the client's own.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ServerTag(pub u32);

impl ServerTag {
    /// No tag: a call in the same process, or a server the host gave none.
    pub const NONE: ServerTag = ServerTag(0);
}

/// A user id on this machine (`uid_t`).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Uid(pub u32);

/// A group id on this machine (`gid_t`).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Gid(pub u32);

/// A process id on this machine.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Pid(pub u32);

/// 32 bytes that name a peer that proved it holds a key: a public key (an iroh node id, Ed25519) or a certificate
/// fingerprint (SPKI SHA-256).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct PeerKey(pub [u8; 32]);

/// A node's id on a bus (TR-28): one type for every medium, narrowed by each (7 bits on CAN, 8 on RS-485).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct NodeId(pub u16);

/// Tells the connections of a process apart (SRV-12): a host's servers number them from one counter as they accept
/// them, so two servers never share an id (SRV-100). A device numbers its link sessions the same way, from 1 (TR-28).
/// Calls in the same process are on [ConnectionId::LOCAL], which no connection or session gets.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ConnectionId(pub u32);

impl ConnectionId {
    /// Calls in the same process.
    pub const LOCAL: ConnectionId = ConnectionId(0);
}

// A firmware's size, where the test below doesn't run: the `no_std` builds of `just check` (SRV-48).
#[cfg(not(feature = "std"))]
const _: () = assert!(
    size_of::<CallContext>() == 80,
    "CallContext grew without std: every firmware dispatch frame grows with it"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_request() {
        let cx = CallContext::local();
        assert_eq!(cx.peer, Peer::Local);
        assert!(!cx.is_reply_expected());
        assert_eq!(cx, CallContext::default());

        let cx = CallContext::new(7)
            .with_priority(Priority::URGENT)
            .with_deadline(Millis::new(250))
            .with_connection(ConnectionId(3));
        assert_eq!(cx.peer, Peer::Unknown);
        assert!(cx.is_reply_expected());
        assert_eq!(cx.deadline.map(|d| d.get()), Some(250));
        assert_eq!(cx.priority, Priority::URGENT);
    }

    /// It sits in every server `Context`: a change of size is a change of the firmware's stack (SRV-48 measured the
    /// dispatch frames with it; `Peer` 36 B, the trace 26 B). With `std` [Peer::Windows] holds a whole [Sid](crate::Sid) and
    /// the [Principal] adds 16 B and the [ServerTag] 8 B with its padding; a firmware's stays 80 B (the `const`
    /// assertion above).
    #[test]
    fn size() {
        assert_eq!(
            size_of::<CallContext>(),
            144,
            "a host's CallContext changed its size"
        );
    }
}
