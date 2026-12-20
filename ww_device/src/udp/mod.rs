//! UDP as a medium: one [ww_framer] frame per datagram, with `ww_link`'s UDP framer configuration, the same format
//! the `udp` transport of `wire_weaver_client` speaks. Small messages share a datagram, big ones are split across
//! several, exactly as over USB, so [FramedTx] / [FramedRx] do the framing on top of [SocketSink] / [SocketSource].
//!
//! UDP has no connections, so the device tells hosts (peers) apart by their address. [udp_server] serves up to `N`
//! hosts on one socket with one [Server]: the address is the sender key of its [LinkTable](crate::LinkTable), so
//! each host has a link session of its own (its own hello, pings and peer timeout), its split messages are
//! reassembled apart, replies go to the host that asked and events to every host whose link is up:
//! - a host gets a session when its hello arrives (the frozen hello `ww_link::hello::udp` is read outside the
//!   framer, so a host whose framer is of another generation is still understood). A free or idle session first;
//!   with every session up, the one heard from longest ago goes down ([DownReason::Evicted](crate::DownReason)).
//!   With `N = 1`, any host's hello takes the device over, as if a USB device was opened by another host process;
//! - a datagram from a host without a session takes an idle one, but no message of it is served before its hello;
//! - the request's [CallContext](wire_weaver::CallContext) names the host's address as its peer.
//!
//! A host program serves each host as a connection of its own instead (`wire_weaver_server`'s `udp` listener): the
//! slot table [UdpPeers] (feature `std`) hands out a [UdpSink] / [UdpSource] pair per host, see [peers].
//!
//! There is no authentication: anyone that can reach the port can take a session. Nothing is retransmitted either,
//! see the UDP transport docs for what happens on loss.
//!
//! Datagram sockets are used through `&self`, so the socket needs no lock. With the `embassy-net` feature,
//! `EmbassyNetUdpSocket` implements [DatagramSocket] on an `embassy-net` UDP socket, with `std` `StdUdpSocket` on
//! the standard library's, on any event loop.

use core::future::Future;
use core::mem::MaybeUninit;
#[cfg(feature = "std")]
use core::ops::Deref;

#[cfg(feature = "std")]
use wire_weaver::shrink_wrap::BufReader;
#[cfg(feature = "std")]
use ww_framer::prefix::FramePrefix;
#[cfg(feature = "std")]
use ww_framer::traits::{Checksum, Head, HeadLen, MessageKind};
#[cfg(feature = "std")]
use ww_link::{Framing, Kind, UdpChecksum, UdpHead, UdpPrefix};
use ww_link::{UDP_MAX_DATAGRAM_LEN, UdpFraming};
use ww_tap::NoTap;

use crate::buffer::RxBuffer;
use crate::fmt::warn;
use crate::server::Clock;
use crate::transport::{FramedRx, FramedTx, PacketSink, PacketSource, RxFramer};
use crate::{LinkConfig, Server, SessionKey};

#[cfg(feature = "std")]
pub mod peers;
#[cfg(feature = "std")]
use peers::sealed::Table;
#[cfg(feature = "std")]
pub use peers::{PeerTable, UdpPeers};

/// Datagram socket bound to a local port. Both methods take `&self`, so that tx and rx can use it independently.
pub trait DatagramSocket {
    /// Remote address (IP and port).
    type Addr: Copy + PartialEq;
    type RecvError;
    type SendError;

    /// Receive one datagram into `buf`, returns its length and sender. A datagram longer than `buf` is truncated or
    /// dropped with an error. Must be cancel-safe.
    fn recv_from(
        &self,
        buf: &mut [u8],
    ) -> impl Future<Output = Result<(usize, Self::Addr), Self::RecvError>>;

    /// Send one datagram to `addr`. Should not wait forever (e.g., when the network interface is down), so that the
    /// event loop keeps running.
    fn send_to(
        &self,
        datagram: &[u8],
        addr: Self::Addr,
    ) -> impl Future<Output = Result<(), Self::SendError>>;
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum UdpError<E> {
    Socket(E),
    /// Nothing to send to: no host has started link setup yet
    NoPeer,
    /// Another host started link setup and replaced the current one
    PeerChanged,
}

/// Failed receives in a row after which [SocketSource] gives up: the socket itself is broken, not one datagram.
pub const RECV_ERRORS_MAX: u8 = 16;

/// [PacketSink] sending datagrams to the host the server serves at the moment ([PacketSink::switch_to]), see
/// [udp_server].
pub struct SocketSink<'s, S: DatagramSocket> {
    socket: &'s S,
    to: Option<S::Addr>,
}

impl<'s, S: DatagramSocket> SocketSink<'s, S> {
    /// Sends to nobody until switched to a host.
    pub fn new(socket: &'s S) -> Self {
        SocketSink { socket, to: None }
    }
}

impl<S: DatagramSocket> PacketSink for SocketSink<'_, S> {
    type Error = UdpError<S::SendError>;
    type Framing = UdpFraming;
    type Key = S::Addr;

    fn switch_to(&mut self, to: S::Addr) {
        self.to = Some(to);
    }

    async fn write_packet(&mut self, packet: &[u8]) -> Result<(), Self::Error> {
        let to = self.to.ok_or(UdpError::NoPeer)?;
        self.socket
            .send_to(packet, to)
            .await
            .map_err(UdpError::Socket)
    }
}

/// [PacketSource] receiving every datagram of a socket, keyed by its sender's address, see [udp_server].
pub struct SocketSource<'s, S: DatagramSocket> {
    socket: &'s S,
    /// Failed receives so far, wrapping
    recv_errors: u32,
}

impl<'s, S: DatagramSocket> SocketSource<'s, S> {
    pub fn new(socket: &'s S) -> Self {
        SocketSource {
            socket,
            recv_errors: 0,
        }
    }

    /// Receives that failed so far (e.g., a datagram too long), each dropping one datagram. Wraps at `u32::MAX`.
    pub fn recv_errors(&self) -> u32 {
        self.recv_errors
    }
}

impl<S: DatagramSocket> PacketSource for SocketSource<'_, S> {
    type Error = UdpError<S::RecvError>;
    type Framing = UdpFraming;
    type Key = S::Addr;

    /// The host sends datagrams of at most this size.
    fn max_packet_len(&self) -> usize {
        UDP_MAX_DATAGRAM_LEN
    }

    /// A failed receive drops that datagram only: one host's bad datagram must not end the other hosts' sessions.
    /// [RECV_ERRORS_MAX] failures in a row end the medium.
    async fn read_packet(&mut self, buf: &mut [u8]) -> Result<(usize, S::Addr), Self::Error> {
        let mut in_a_row = 0u8;
        loop {
            match self.socket.recv_from(buf).await {
                Ok((len, from)) => return Ok((len.min(buf.len()), from)),
                Err(e) => {
                    self.recv_errors = self.recv_errors.wrapping_add(1);
                    in_a_row += 1;
                    if in_a_row >= RECV_ERRORS_MAX {
                        return Err(UdpError::Socket(e));
                    }
                    warn!("udp: receive failed, datagram dropped");
                }
            }
        }
    }

    /// A socket is always usable.
    async fn wait_connected(&mut self) {}
}

/// [PacketSink] sending datagrams to the host of one slot of a [UdpPeers].
#[cfg(feature = "std")]
pub struct UdpSink<P> {
    peers: P,
    slot: usize,
}

#[cfg(feature = "std")]
impl<P: Deref<Target: PeerTable>> UdpSink<P> {
    /// Sends to the host `slot` serves.
    pub fn new(peers: P, slot: usize) -> Self {
        UdpSink { peers, slot }
    }
}

#[cfg(feature = "std")]
impl<P: Deref<Target: PeerTable>> PacketSink for UdpSink<P> {
    type Error = UdpError<<Socket<P> as DatagramSocket>::SendError>;
    type Framing = UdpFraming;
    type Key = ();

    fn switch_to(&mut self, _to: ()) {}

    async fn write_packet(&mut self, packet: &[u8]) -> Result<(), Self::Error> {
        let peer = self.peers.send_to(self.slot)?;
        self.peers
            .socket()
            .send_to(packet, peer)
            .await
            .map_err(UdpError::Socket)
    }
}

/// Longest datagram that can start link setup. The host sends `Nop` (1 byte prefix, 1 byte head, 4 byte CRC) and the
/// frozen hello (3 byte head, 16 byte hello, 4 byte CRC, `ww_link::hello::udp`) alone; a later host's longer hello
/// fits too.
#[cfg(feature = "std")]
const SETUP_DATAGRAM_MAX_LEN: usize = ww_link::hello::HELLO_FRAME_MAX;

/// Datagram that starts link setup, kept across the medium going down and up again.
#[derive(Copy, Clone)]
#[cfg(feature = "std")]
struct SetupDatagram<A> {
    from: A,
    bytes: [u8; SETUP_DATAGRAM_MAX_LEN],
    len: usize,
}

#[cfg(feature = "std")]
impl<A> SetupDatagram<A> {
    fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    /// Some if `datagram` starts link setup and is short enough to keep.
    fn new(datagram: &[u8], from: A) -> Option<Self> {
        if datagram.len() > SETUP_DATAGRAM_MAX_LEN || !starts_link_setup(datagram) {
            return None;
        }
        let mut bytes = [0u8; SETUP_DATAGRAM_MAX_LEN];
        bytes[..datagram.len()].copy_from_slice(datagram);
        Some(SetupDatagram {
            from,
            bytes,
            len: datagram.len(),
        })
    }
}

/// `datagram` is the frozen hello, read outside the framer as [FramedRx] reads it, or its first message (after the
/// frame prefix) is a whole `Nop`; both with a good CRC, so that a corrupted datagram can't take over.
#[cfg(feature = "std")]
fn starts_link_setup(datagram: &[u8]) -> bool {
    if UdpFraming::find_hello(datagram).is_some() {
        return true;
    }
    let Some(after_prefix) = datagram.get(UdpPrefix::LEN..) else {
        return false;
    };
    let mut rd = BufReader::new(after_prefix);
    let Ok((MessageKind::Full, kind, HeadLen::Field(len))) = UdpHead::read(&mut rd, ()) else {
        return false;
    };
    if kind != Kind::Nop as u8 {
        return false;
    }
    let header = &datagram[..datagram.len() - rd.bytes_left()];
    let Ok(message) = rd.read_raw_slice(len) else {
        return false;
    };
    UdpChecksum::read(header, message, false, &mut rd).is_ok()
}

/// [PacketSource] receiving the datagrams of one slot of a [UdpPeers], see the [module docs](peers) on how hosts get
/// a slot. Dropping it frees the slot.
#[cfg(feature = "std")]
pub struct UdpSource<P: Deref<Target: PeerTable>> {
    peers: P,
    slot: usize,
}

#[cfg(feature = "std")]
impl<P: Deref<Target: PeerTable>> UdpSource<P> {
    /// Receives for `slot`: for good, or for the connection [UdpPeers::accept] handed out.
    ///
    /// # Panics
    ///
    /// `slot` is out of range, or already has a source.
    pub fn new(peers: P, slot: usize) -> Self {
        peers.claim(slot);
        UdpSource { peers, slot }
    }

    pub fn slot(&self) -> usize {
        self.slot
    }
}

#[cfg(feature = "std")]
impl<P: Deref<Target: PeerTable>> Drop for UdpSource<P> {
    fn drop(&mut self) {
        self.peers.release(self.slot);
    }
}

#[cfg(feature = "std")]
impl<P: Deref<Target: PeerTable>> PacketSource for UdpSource<P> {
    type Error = UdpError<<Socket<P> as DatagramSocket>::RecvError>;
    type Framing = UdpFraming;
    /// One peer per slot: the peer table tells peers apart.
    type Key = ();

    /// The host sends datagrams of at most this size.
    fn max_packet_len(&self) -> usize {
        UDP_MAX_DATAGRAM_LEN
    }

    async fn read_packet(&mut self, buf: &mut [u8]) -> Result<(usize, ()), Self::Error> {
        self.peers.read(self.slot, buf).await.map(|len| (len, ()))
    }

    async fn wait_connected(&mut self) {
        self.peers.wait_connected(self.slot).await
    }
}

/// The socket of the table behind `P`.
#[cfg(feature = "std")]
type Socket<P> = <<P as Deref>::Target as Table>::Socket;

pub type UdpTx<'a, S> = FramedTx<'a, SocketSink<'a, S>>;
/// Receives for `N` hosts: each host's split messages are reassembled in a slot of their own.
pub type UdpRx<'a, S, const N: usize = 1> = FramedRx<
    'a,
    SocketSource<'a, S>,
    NoTap,
    RxFramer<'a, UdpFraming, <S as DatagramSocket>::Addr, N>,
>;
/// [UdpTx] / [UdpRx] server of up to `N` hosts, see [Server] on how to use it.
pub type UdpServer<'a, S, C, M = (), const N: usize = 1> =
    Server<'a, UdpTx<'a, S>, UdpRx<'a, S, N>, C, M, N>;

/// Buffers used by [UdpServer] of `N` hosts, `MAX_MESSAGE_LEN` is the longest message the device accepts and the
/// longest reply it can serialize, reported to the host exactly as is. Longer messages than a datagram are split
/// across several.
///
/// Takes `(N + 2) * MAX_MESSAGE_LEN + 2 * UDP_MAX_DATAGRAM_LEN` bytes, in addition to the socket's own buffers,
/// which must fit at least one datagram of [UDP_MAX_DATAGRAM_LEN] each way.
pub struct UdpBuffers<const MAX_MESSAGE_LEN: usize, const N: usize = 1> {
    /// Datagrams are reassembled into messages here, a message slot per host
    rx: RxBuffer<UDP_MAX_DATAGRAM_LEN, MAX_MESSAGE_LEN, N>,
    /// Outgoing datagram is accumulated here
    tx: [u8; UDP_MAX_DATAGRAM_LEN],
    /// Used to serialize replies and link messages
    scratch: [u8; MAX_MESSAGE_LEN],
    /// Used to serialize events sent from handlers and through `server.sink()`
    event_scratch: [u8; MAX_MESSAGE_LEN],
}

impl<const MAX_MESSAGE_LEN: usize, const N: usize> UdpBuffers<MAX_MESSAGE_LEN, N> {
    pub const fn new() -> Self {
        UdpBuffers {
            rx: RxBuffer::new(),
            tx: [0u8; UDP_MAX_DATAGRAM_LEN],
            scratch: [0u8; MAX_MESSAGE_LEN],
            event_scratch: [0u8; MAX_MESSAGE_LEN],
        }
    }
}

impl<const MAX_MESSAGE_LEN: usize, const N: usize> Default for UdpBuffers<MAX_MESSAGE_LEN, N> {
    fn default() -> Self {
        Self::new()
    }
}

/// UDP server of up to `N` hosts on one socket, see the [module docs](self), e.g. for two on a host:
/// ```ignore
/// let socket = StdUdpSocket::bind("0.0.0.0:9000")?;
/// let mut buffers = UdpBuffers::<512, 2>::new();
/// let mut server = udp_server(link_config, &socket, TokioClock::new(), &mut buffers);
/// server.run(&mut state).await;
/// ```
/// A firmware sets it up in place with [udp_server_init].
pub fn udp_server<'a, const MAX_MESSAGE_LEN: usize, const N: usize, S, C: Clock>(
    link_config: LinkConfig<'a>,
    socket: &'a S,
    clock: C,
    buffers: &'a mut UdpBuffers<MAX_MESSAGE_LEN, N>,
) -> UdpServer<'a, S, C, (), N>
where
    S: DatagramSocket<Addr: SessionKey>,
{
    let mut slot = MaybeUninit::uninit();
    udp_server_init(&mut slot, link_config, socket, clock, buffers);
    // SAFETY: `udp_server_init` initialized it
    unsafe { slot.assume_init() }
}

/// [udp_server] in place: builds the server in `slot` (a `StaticCell`'s `uninit()`), its session table written
/// where it stays, never on the stack on the way (TR-28), e.g. for two:
/// ```ignore
/// let socket = SOCKET.init(EmbassyNetUdpSocket::bind(UdpSocket::new(stack, rx_meta, rx_buf, tx_meta, tx_buf), 9000).unwrap());
/// let server = udp_server_init(SERVER.uninit(), link_config, &*socket, EmbassyClock, UDP_BUFFERS.init(UdpBuffers::<512, 2>::new()));
/// server.run(&mut state).await;
/// ```
pub fn udp_server_init<'s, 'a, const MAX_MESSAGE_LEN: usize, const N: usize, S, C: Clock>(
    slot: &'s mut MaybeUninit<UdpServer<'a, S, C, (), N>>,
    link_config: LinkConfig<'a>,
    socket: &'a S,
    clock: C,
    buffers: &'a mut UdpBuffers<MAX_MESSAGE_LEN, N>,
) -> &'s mut UdpServer<'a, S, C, (), N>
where
    S: DatagramSocket<Addr: SessionKey>,
{
    Server::init(
        slot,
        link_config,
        FramedTx::new(SocketSink::new(socket), &mut buffers.tx),
        FramedRx::with_slots(
            SocketSource::new(socket),
            buffers.rx.assembly_buf(UDP_MAX_DATAGRAM_LEN),
            MAX_MESSAGE_LEN,
        ),
        clock,
        &mut buffers.scratch,
        &mut buffers.event_scratch,
        (),
    )
}

#[cfg(feature = "embassy-net")]
pub use embassy::EmbassyNetUdpSocket;

#[cfg(feature = "std")]
mod std_socket;
#[cfg(feature = "std")]
pub use std_socket::{Readiness, StdUdpSocket};

#[cfg(feature = "embassy-net")]
mod embassy {
    use embassy_net::IpEndpoint;
    use embassy_net::udp::{BindError, RecvError, SendError, UdpSocket};
    use embassy_time::{Duration, with_timeout};
    use wire_weaver::Peer;

    use super::DatagramSocket;
    use crate::SessionKey;

    /// An IP address and port, as `embassy-net` gives it.
    impl SessionKey for IpEndpoint {
        fn peer(&self) -> Peer {
            Peer::Addr((*self).into())
        }
    }

    /// [DatagramSocket] on an `embassy-net` UDP socket.
    ///
    /// Sends give up after [send_timeout](Self::set_send_timeout) (1 s by default), e.g., when the interface is down
    /// and the socket's tx buffer is full, the link then goes down instead of blocking the event loop.
    pub struct EmbassyNetUdpSocket<'a> {
        socket: UdpSocket<'a>,
        send_timeout: Duration,
    }

    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    #[cfg_attr(feature = "defmt", derive(defmt::Format))]
    pub enum EmbassyNetSendError {
        Send(SendError),
        Timeout,
    }

    impl<'a> EmbassyNetUdpSocket<'a> {
        /// Bind `socket` to `port` on all local addresses.
        pub fn bind(mut socket: UdpSocket<'a>, port: u16) -> Result<Self, BindError> {
            socket.bind(port)?;
            Ok(EmbassyNetUdpSocket {
                socket,
                send_timeout: Duration::from_secs(1),
            })
        }

        pub fn set_send_timeout(&mut self, timeout: Duration) {
            self.send_timeout = timeout;
        }

        pub fn socket(&self) -> &UdpSocket<'a> {
            &self.socket
        }
    }

    impl DatagramSocket for EmbassyNetUdpSocket<'_> {
        type Addr = IpEndpoint;
        type RecvError = RecvError;
        type SendError = EmbassyNetSendError;

        async fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, IpEndpoint), RecvError> {
            let (len, meta) = self.socket.recv_from(buf).await?;
            Ok((len, meta.endpoint))
        }

        async fn send_to(
            &self,
            datagram: &[u8],
            addr: IpEndpoint,
        ) -> Result<(), EmbassyNetSendError> {
            match with_timeout(self.send_timeout, self.socket.send_to(datagram, addr)).await {
                Ok(r) => r.map_err(EmbassyNetSendError::Send),
                Err(_) => Err(EmbassyNetSendError::Timeout),
            }
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod tests;
