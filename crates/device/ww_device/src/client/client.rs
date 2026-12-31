//! The loop of a board that only calls.

use core::future::poll_fn;

use embassy_futures::select::{Either3, select3};
use ww_client_server::ww_si::Millis;

use super::LINK_MESSAGE_LEN_MAX;
use super::links::{PeerLink, Peers};
use super::route::{NoRoutes, RouteList};
use crate::fmt::warn;
use crate::peers::{PeerCalls, Served};
use crate::server::Clock;
use crate::time::Instant;
use crate::transport::{MessageRx, MessageTx};

/// Without anything due the loop looks around this often.
const IDLE: Millis<u32> = Millis::new(3_600_000);

/// The loop of a board that calls others and isn't called itself: it keeps the links, and sends the requests of every
/// task.
///
/// ```ignore
/// static THERMO: Peer<4, { thermo_client::SLOT_LEN }> = Peer::new();
///
/// let mut client = Client::new(tx, rx, EmbassyClock, &mut scratch, [
///     THERMO.on_line(thermo_client::link_config(random_u64)),
/// ]);
/// client.run().await
/// ```
///
/// A board that is called too has them in its server instead: [Server::with_peers](crate::Server::with_peers).
pub struct Client<
    'a,
    'p,
    Tx: MessageTx,
    Rx,
    C,
    const SLOTS: usize,
    const PEERS: usize,
    R = NoRoutes,
> {
    tx: Tx,
    rx: Rx,
    clock: C,
    /// Messages of the links; the requests are in their slots.
    scratch: &'a mut [u8; LINK_MESSAGE_LEN_MAX],
    peers: Peers<'p, Tx::Key, Tx::PeerState, SLOTS, PEERS, R>,
    is_transport_up: bool,
}

/// What [Client::wait] saw, for [Client::handle].
#[must_use = "pass to Client::handle()"]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Ready(Seen);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
enum Seen {
    TransportUp,
    TransportDown,
    Message,
    /// A task made a call or gave one up, or something is due.
    Work,
}

impl<'a, 'p, Tx, Rx, C, const SLOTS: usize, const PEERS: usize, R>
    Client<'a, 'p, Tx, Rx, C, SLOTS, PEERS, R>
where
    R: RouteList<'p>,
    Tx: MessageTx,
    Rx: MessageRx<Key = Tx::Key>,
    C: Clock,
{
    /// A loop that connects to `peers` once the medium is up.
    ///
    /// # Panics
    ///
    /// When `rx` can't receive the messages of link setup, [LINK_MESSAGE_LEN_MAX] bytes.
    pub fn new(
        tx: Tx,
        rx: Rx,
        clock: C,
        scratch: &'a mut [u8; LINK_MESSAGE_LEN_MAX],
        peers: [PeerLink<'p, Tx::Key, SLOTS, R>; PEERS],
    ) -> Self {
        assert!(
            rx.max_message_len() >= LINK_MESSAGE_LEN_MAX,
            "a client receives the messages of link setup"
        );
        Self {
            tx,
            rx,
            clock,
            scratch,
            peers: Peers::new(peers),
            is_transport_up: false,
        }
    }

    /// Keeps the links and sends the requests, for good.
    pub async fn run(&mut self) -> ! {
        loop {
            let ready = self.wait().await;
            self.handle(ready).await;
        }
    }

    /// Waits until there is something to do. The future can be dropped, e.g. by a `select` with other work.
    pub async fn wait(&mut self) -> Ready {
        if !self.is_transport_up {
            self.rx.wait_connected().await;
            return Ready(Seen::TransportUp);
        }
        let at = self
            .peers
            .poll_timeout()
            .unwrap_or_else(|| self.clock.now() + IDLE.into());
        let peers = &self.peers;
        let changed = poll_fn(|cx| peers.poll_changed(cx));
        match select3(self.rx.wait_message(), self.clock.wait_until(at), changed).await {
            Either3::First(Ok(())) => Ready(Seen::Message),
            Either3::First(Err(_)) => Ready(Seen::TransportDown),
            Either3::Second(()) | Either3::Third(()) => Ready(Seen::Work),
        }
    }

    /// Does what [Self::wait] saw. Dropping this future can lose a message that is being sent, and ends its call.
    pub async fn handle(&mut self, ready: Ready) {
        let now = self.clock.now();
        match ready.0 {
            Seen::TransportUp => {
                self.is_transport_up = true;
                self.peers.transport_up(now, self.rx.max_message_len());
            }
            Seen::TransportDown => return self.transport_down(now),
            Seen::Message => {
                if let Some((from, kind, message)) = self.rx.message() {
                    self.peers.receive(now, from, kind, message);
                }
                self.rx.consume();
            }
            Seen::Work => {}
        }
        if !self.peers.advance(now) {
            return;
        }
        let served = Served {
            keys: &[],
            states: &mut [],
        };
        let sent = self
            .peers
            .transmit(&self.clock, &mut self.tx, self.scratch, served)
            .await;
        if sent.is_err() {
            warn!("write failed, transport down");
            self.transport_down(self.clock.now());
        }
    }

    fn transport_down(&mut self, now: Instant) {
        self.is_transport_up = false;
        self.tx.reset();
        self.rx.reset();
        self.peers.transport_down(now);
    }

    /// Answers so far that nobody waited for, of each board: late ones, and events nobody asked for.
    pub fn unwaited(&self) -> [u32; PEERS] {
        self.peers.unwaited()
    }

    /// The transmit side, e.g. to read its driver's error counters.
    pub fn tx_mut(&mut self) -> &mut Tx {
        &mut self.tx
    }
}
