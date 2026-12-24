//! Boards that a [Server](crate::Server) calls itself, over the medium it serves: what the server asks of them, and
//! the default without any ([NoPeers]), which has no code. The calls are in `client` (feature `client`).

use crate::server::Clock;
use crate::time::Instant;
use crate::transport::MessageTx;

mod sealed {
    pub trait Sealed {}

    /// What a server sends at the end of a turn, for [PeerCalls::finish](super::PeerCalls::finish) to put in order.
    pub trait Turn {
        /// What the links to the hosts want to send.
        fn drain(&mut self) -> impl Future<Output = ()>;
        /// An urgent event that goes out ahead, when the medium has them.
        fn urgent(&mut self) -> impl Future<Output = ()>;
        /// The calls of the tasks, and what the links to the called boards need.
        fn calls(&mut self) -> impl Future<Output = ()>;
    }
}
#[cfg(feature = "client")]
pub(crate) use sealed::Sealed;
#[cfg(not(feature = "client"))]
use sealed::Sealed;
pub(crate) use sealed::Turn;

/// What the transmit side keeps for the sessions a server serves: a board that is served and called has one frame
/// counter for both.
#[cfg_attr(
    not(feature = "client"),
    expect(dead_code, reason = "only a server with peers reads them")
)]
pub struct Served<'s, K, S> {
    /// The host of each session, `None` in a free slot.
    pub(crate) keys: &'s [Option<K>],
    /// What is kept for it while messages go to another, see [MessageTx::switch_to].
    pub(crate) states: &'s mut [S],
}

impl<K: Copy + PartialEq, S> Served<'_, K, S> {
    /// The state kept for `key`, `None` when it has no session.
    #[cfg(feature = "client")]
    pub(crate) fn state(&mut self, key: K) -> Option<&mut S> {
        let slot = self.keys.iter().position(|of| *of == Some(key))?;
        self.states.get_mut(slot)
    }
}

/// The boards a loop calls, over a medium with the keys `K` and the transmit state `S`: [NoPeers], or the peers given
/// to [Server::with_peers](crate::Server::with_peers). Nothing else implements it.
pub trait PeerCalls<K, S>: Sealed {
    /// Whether there are any: `false` leaves their code out.
    const CALLS: bool;

    /// The medium is usable, and takes messages up to this long.
    fn transport_up(&mut self, now: Instant, message_len_max: usize);
    /// The medium went down: every call ends. Nothing happens when it is down already.
    fn transport_down(&mut self, now: Instant);
    /// Reads a message `from` a board. `true`: it was for a call, and not for the server.
    fn receive(&mut self, now: Instant, from: K, kind: u8, message: &[u8]) -> bool;
    /// When to call [advance](Self::advance) at the latest.
    fn poll_timeout(&self) -> Option<Instant>;
    /// `other`, or when a task made a call or gave one up, whichever comes first.
    fn or_changed(&self, other: impl Future<Output = ()>) -> impl Future<Output = ()>;
    /// Sends what a server has at the end of a turn: without peers this is the future of `Turn::drain` itself. An
    /// `await` behind `if Self::CALLS` would keep its code in every image, as a state to resume from.
    fn finish(turn: &mut impl Turn) -> impl Future<Output = ()>;
    /// Does what is due. `true`: there is something to [transmit](Self::transmit).
    fn advance(&mut self, now: Instant) -> bool;
    /// Sends what waits, and flushes it. Nothing else is held back in `tx` then.
    fn transmit<Tx: MessageTx<Key = K, PeerState = S>>(
        &mut self,
        clock: &impl Clock,
        tx: &mut Tx,
        scratch: &mut [u8],
        served: Served<'_, K, S>,
    ) -> impl Future<Output = Result<(), Tx::Error>>;
}

/// No boards to call: the server's default.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoPeers;

impl Sealed for NoPeers {}

impl<K, S> PeerCalls<K, S> for NoPeers {
    const CALLS: bool = false;

    #[inline(always)]
    fn transport_up(&mut self, _now: Instant, _message_len_max: usize) {}

    #[inline(always)]
    fn transport_down(&mut self, _now: Instant) {}

    #[inline(always)]
    fn receive(&mut self, _now: Instant, _from: K, _kind: u8, _message: &[u8]) -> bool {
        false
    }

    #[inline(always)]
    fn poll_timeout(&self) -> Option<Instant> {
        None
    }

    #[inline(always)]
    fn or_changed(&self, other: impl Future<Output = ()>) -> impl Future<Output = ()> {
        other
    }

    #[inline(always)]
    fn finish(turn: &mut impl Turn) -> impl Future<Output = ()> {
        turn.drain()
    }

    #[inline(always)]
    fn advance(&mut self, _now: Instant) -> bool {
        false
    }

    #[inline(always)]
    async fn transmit<Tx: MessageTx<Key = K, PeerState = S>>(
        &mut self,
        _clock: &impl Clock,
        _tx: &mut Tx,
        _scratch: &mut [u8],
        _served: Served<'_, K, S>,
    ) -> Result<(), Tx::Error> {
        Ok(())
    }
}
