//! Two peers on one bus, each a server and a client of the other under one node id (TR-6): what a peer sends as a
//! server never reaches the other's server, nor what it sends as a client the other's client.

use wire_weaver::shrink_wrap::BufReader;
use wire_weaver::{DisconnectReason, WireWeaverAsyncApiBackend};
use ww_can_sim::BusConfig;
use ww_device::link::DownReason;
use ww_link::can::{ALL, CanSender};

use super::*;
use crate::event_loop::command::{LoopbackParams, TestProgress};
use crate::event_loop::device_e2e_tests::{Echo, TEST_API, TokioClock};

/// Longer than [ww_link::PEER_TIMEOUT_MS]: an idle link is up after it only by the pings of both of its ends.
const IDLE: Duration = Duration::from_secs(25);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(1);

/// A peer's interface: its bus reads the frames, and its server gets a copy of each.
struct Forked {
    interface: SimInterface,
    copies: mpsc::UnboundedSender<CanFrame>,
}

impl CanInterface for Forked {
    async fn send(&self, frame: &CanFrame) -> std::io::Result<()> {
        self.interface.send(frame).await
    }

    async fn receive(&self) -> std::io::Result<CanFrame> {
        let frame = self.interface.receive().await?;
        // the server of the peer may be gone
        _ = self.copies.send(frame);
        Ok(frame)
    }

    fn take_rx_overflows(&self) -> u32 {
        self.interface.take_rx_overflows()
    }

    fn is_fd(&self) -> bool {
        self.interface.is_fd()
    }
}

/// The copies as a device's CAN driver.
struct Copies(mpsc::UnboundedReceiver<CanFrame>);

impl ww_device::can::CanRx for Copies {
    type Error = ();

    async fn receive(&mut self, buf: &mut [u8]) -> Result<ww_device::can::CanRxFrame, ()> {
        let frame = self.0.recv().await.ok_or(())?;
        buf[..frame.data().len()].copy_from_slice(frame.data());
        Ok(ww_device::can::CanRxFrame {
            id: frame.id,
            extended: frame.extended,
            len: frame.data().len(),
            stamp: None,
        })
    }

    fn take_rx_overflows(&mut self) -> u32 {
        0
    }
}

/// The server's messages through the peer's one transmitter, its bus.
struct ServerTx {
    bus: CanBus,
    framer: TxFramer,
    to: u8,
}

impl ww_device::MessageTx for ServerTx {
    type Error = String;
    type Key = SourceId;
    type PeerState = ();

    async fn write_message(
        &mut self,
        kind: u8,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), String> {
        self.bus
            .send(
                &mut self.framer,
                self.to,
                kind,
                priority,
                message,
                Watch::default(),
            )
            .await
    }

    async fn flush(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn reset(&mut self) {}

    fn switch_to(&mut self, to: SourceId, (): ()) {
        self.to = to.get();
    }
}

/// [Echo] that notes the payload of each request.
struct Noting(mpsc::UnboundedSender<Vec<u8>>);

impl WireWeaverAsyncApiBackend for Noting {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        _origin: &wire_weaver::CallContext,
        _out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        _medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
        let mut rd = BufReader::new(data);
        rd.read_uvlq32()?;
        _ = self.0.send(data[data.len() - rd.bytes_left()..].to_vec());
        Echo::reply(data, scratch)
    }

    fn version(&self) -> ww_version::FullVersion<'_> {
        TEST_API
    }
}

/// One peer: its server, and its client of the other one.
struct Peer {
    bus: CanBus,
    own: CanNodeId,
    other: CanNodeId,
    /// Of its server's link
    events: mpsc::UnboundedReceiver<LinkEvent>,
    /// The payloads its server was asked with
    requests: mpsc::UnboundedReceiver<Vec<u8>>,
    /// Has its server send a Disconnect
    dismiss: mpsc::Sender<DisconnectReason>,
    server: tokio::task::JoinHandle<()>,
    client: mpsc::Sender<Command>,
    client_loop: tokio::task::JoinHandle<()>,
}

impl Peer {
    /// Starts both halves of node `own` on the test's LocalSet; its client is not connected yet.
    fn start(name: &str, bus: &Bus, own: u8, other: u8) -> Peer {
        let (own, other) = (node_id(own), node_id(other));
        let (copies, copies_rx) = mpsc::unbounded_channel();
        let interface = Forked {
            interface: SimInterface::new(bus.attach(NodeConfig::default()), false),
            copies,
        };
        let config = CanBusConfig::new()
            .own(own)
            .first_counts([0; PRIORITY_LEVELS]);
        let bus = CanBus::attach(name, interface, config).unwrap();
        let (events_tx, events) = mpsc::unbounded_channel();
        let (requests_tx, requests) = mpsc::unbounded_channel();
        let (dismiss, dismiss_rx) = mpsc::channel(1);
        let tx = ServerTx {
            bus: bus.clone(),
            framer: TxFramer::new(bus.format()),
            to: ALL,
        };
        let server = serve_peer(tx, copies_rx, own, events_tx, requests_tx, dismiss_rx);
        let (client, client_loop) = start_host(&bus, other);
        Peer {
            bus,
            own,
            other,
            events,
            requests,
            dismiss,
            server: tokio::task::spawn_local(server),
            client,
            client_loop,
        }
    }

    /// Connects its client; a new event loop when the last one ended.
    async fn connect(&mut self) {
        if self.client_loop.is_finished() {
            (self.client, self.client_loop) = start_host(&self.bus, self.other);
        }
        let info = connect(&self.client, (0, 3)).await.result.unwrap();
        assert_eq!(info.max_message_size, DEV_MAX_MESSAGE);
    }

    /// The `n`th request of its client, split over frames, names the peer.
    fn payload(&self, n: u8) -> Vec<u8> {
        let mut payload = vec![self.own.get(); 100];
        payload[1] = n;
        payload
    }

    /// Eight requests at once, each answered with its own payload in a 300-byte reply.
    async fn ask(&self) {
        let replies = (0..8).map(|n| async move {
            let payload = self.payload(n);
            let reply = request(&self.client, &payload, REQUEST_TIMEOUT).await;
            let reply = reply.unwrap();
            assert_eq!((&reply[..100], reply.len()), (&payload[..], 300));
        });
        futures_util::future::join_all(replies).await;
    }

    /// Its server got the requests of one [ask](Self::ask) of `client` and nothing else.
    fn was_asked_by(&mut self, client: &Peer) {
        let mut requests = vec![];
        while let Ok(request) = self.requests.try_recv() {
            requests.push(request);
        }
        requests.sort();
        let expected: Vec<_> = (0..8).map(|n| client.payload(n)).collect();
        assert_eq!(requests, expected, "requests to node {}", self.own.get());
    }

    /// The loopback test of its client: every echo comes back whole.
    async fn loopback(&self) {
        let (progress_tx, mut progress) = mpsc::unbounded_channel();
        let params = LoopbackParams {
            rx_batch: 8,
            marker_every: 8,
            ..LoopbackParams::default()
        };
        self.client
            .send(Command::LoopbackTest {
                test_duration: Duration::from_millis(100),
                packet_size: Some(40),
                params: Box::new(params),
                progress_tx,
            })
            .await
            .unwrap();
        let mut reports = 0;
        while let Some(progress) = progress.recv().await {
            match progress {
                TestProgress::LoopbackReport {
                    tx_count,
                    lost_count,
                    data_corrupted_count,
                    ..
                } => {
                    assert!(tx_count > 0);
                    assert_eq!((lost_count, data_corrupted_count), (0, 0));
                    reports += 1;
                }
                TestProgress::SpeedReport {
                    count, lost_count, ..
                } => {
                    assert!(count > 0);
                    assert_eq!(lost_count, 0);
                    reports += 1;
                }
                TestProgress::FatalError(e) => panic!("{e}"),
                _ => {}
            }
        }
        assert_eq!(reports, 3, "all stages of the test ran");
    }

    /// Its client sends a Disconnect and stops.
    async fn leave(&mut self) {
        let (disconnected_tx, disconnected) = oneshot::channel();
        self.client
            .send(Command::DisconnectAndExit {
                disconnected_tx: Some(disconnected_tx),
                reason: DisconnectReason::ApplicationCrash,
            })
            .await
            .unwrap();
        disconnected.await.unwrap();
        (&mut self.client_loop).await.unwrap();
    }

    /// Nothing happened to its server's link.
    fn is_quiet(&mut self) {
        assert!(self.events.try_recv().is_err());
    }
}

/// A server of one session that ends when its bus does.
async fn serve_peer(
    tx: ServerTx,
    frames: mpsc::UnboundedReceiver<CanFrame>,
    own: CanNodeId,
    events: mpsc::UnboundedSender<LinkEvent>,
    requests: mpsc::UnboundedSender<Vec<u8>>,
    mut dismiss: mpsc::Receiver<DisconnectReason>,
) {
    let mut assembly = vec![0u8; 3 * DEV_MAX_MESSAGE + CLASSIC_FRAME_LEN];
    let source = CanSource::<_, 64, 3, CanFraming>::new(Copies(frames), own);
    let rx = ww_device::FramedRx::<
        _,
        _,
        ww_device::transport::RxFramer<'_, CanFraming, CanSender, 3>,
    >::with_slots(source, &mut assembly, DEV_MAX_MESSAGE);
    let mut scratch = [0u8; DEV_MAX_MESSAGE];
    let mut event_scratch = [0u8; 512];
    let clock = TokioClock(tokio::time::Instant::now());
    let mut server = ww_device::Server::new(
        link_config(),
        tx,
        rx,
        clock,
        &mut scratch,
        &mut event_scratch,
    );
    let mut backend = Noting(requests);
    loop {
        let ready = tokio::select! {
            ready = server.wait() => ready,
            Some(reason) = dismiss.recv() => {
                server.disconnect(reason).await;
                continue;
            }
        };
        if let Some(event) = server.handle(ready, &mut backend).await.map(|e| e.event) {
            _ = events.send(event);
        }
    }
}

/// Both peers on `bus`, connected to each other.
async fn connected(name: &str, bus: &Bus) -> (Peer, Peer) {
    let mut a = Peer::start(&format!("{name}-a"), bus, 1, 2);
    let mut b = Peer::start(&format!("{name}-b"), bus, 2, 1);
    tokio::join!(a.connect(), b.connect());
    assert_eq!(a.events.recv().await, Some(LinkEvent::Up));
    assert_eq!(b.events.recv().await, Some(LinkEvent::Up));
    (a, b)
}

/// Requests and replies of many frames, pings and loopback in both sessions at once.
#[tokio::test(start_paused = true)]
async fn two_peers_hold_sessions_both_ways() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let (mut a, mut b) = connected("both-ways", &bus).await;

            tokio::join!(a.loopback(), b.loopback());
            for _ in 0..2 {
                tokio::join!(a.ask(), b.ask());
                a.was_asked_by(&b);
                b.was_asked_by(&a);
                tokio::time::sleep(IDLE).await;
            }
            for peer in [&mut a, &mut b] {
                peer.is_quiet();
                assert!(peer.requests.try_recv().is_err(), "no other request");
                assert!(!peer.client_loop.is_finished());
                assert_eq!(peer.bus.stats(), CanStats::default(), "nothing dropped");
            }
        })
        .await
}

/// A Disconnect ends the session it is of, sent by either end; the other one goes on.
#[tokio::test(start_paused = true)]
async fn a_disconnect_ends_its_own_session() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let (mut a, mut b) = connected("one-ends", &bus).await;

            a.leave().await;
            let crash = DownReason::Disconnect(DisconnectReason::ApplicationCrash);
            assert_eq!(b.events.recv().await, Some(LinkEvent::Down(crash)));
            tokio::time::sleep(IDLE).await;
            b.ask().await;
            a.was_asked_by(&b);
            a.is_quiet();
            b.is_quiet();

            a.connect().await;
            assert_eq!(b.events.recv().await, Some(LinkEvent::Up));
            a.dismiss
                .send(DisconnectReason::RequestByUser)
                .await
                .unwrap();
            (&mut b.client_loop).await.unwrap();
            tokio::time::sleep(IDLE).await;
            a.ask().await;
            b.was_asked_by(&a);
            b.is_quiet();
            assert!(!a.client_loop.is_finished());
        })
        .await
}

/// An end that went silent times out, although its node still talks in the other session.
#[tokio::test(start_paused = true)]
async fn the_other_session_keeps_no_dead_one_up() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let (mut a, mut b) = connected("silent", &bus).await;

            // the client of b is gone without a word, its server goes on
            b.client_loop.abort();
            assert_eq!(
                a.events.recv().await,
                Some(LinkEvent::Down(DownReason::PeerTimeout))
            );
            a.ask().await;
            b.was_asked_by(&a);

            b.connect().await;
            assert_eq!(a.events.recv().await, Some(LinkEvent::Up));
            // the server of a, its client goes on
            a.server.abort();
            (&mut b.client_loop).await.unwrap();
            a.ask().await;
            b.was_asked_by(&a);
            b.is_quiet();
        })
        .await
}
