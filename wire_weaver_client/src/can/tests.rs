//! Host event loops against [ww_device::Server]s on a simulated CAN bus (`ww_can_sim`): the device side's
//! [CanSink](ww_device::can::CanSink) and [CanSource](ww_device::can::CanSource), the host's [CanBus].

use std::sync::atomic::{AtomicU32, AtomicU64};
use std::time::Duration;

use tokio::sync::broadcast::error::RecvError;
use tokio::sync::oneshot;
use wire_weaver::shrink_wrap::UVlq32Backfill;
use ww_can_sim::{
    Attempt, BitRate, Bus, BusConfig, Driver, Fault, Frame, Id, Node, NodeConfig, NodeKey, TxOrder,
};
use ww_device::LinkEvent;
use ww_device::can::{CanSink, CanSource};
use ww_framer::traits::MessageKind;
use ww_link::CanId;

mod both_ways;
mod budget;
mod device_order;
mod discovery;
mod frame_time;
mod openers;
mod priority;
mod redundant;
mod request_window;
mod send_ticket;
mod tap;
mod twin;

use super::discovery::{BusDiscovery, DiscoveryConfig};
use super::*;
use crate::event_loop::device_e2e_tests::{DEV_MAX_MESSAGE, connect, link_config, serve_with};

/// Bit-rate switches of a [SimInterface], with the time of each: the simulated bus keeps its bit rate.
type Switches = Arc<Mutex<Vec<(tokio::time::Instant, BusBitRates)>>>;

/// The host's side of a simulated node.
struct SimInterface {
    node: Node,
    fd: bool,
    /// The node's lost frames already reported
    lost: AtomicU64,
    /// None: it can't switch its bit rates
    switches: Option<Switches>,
    /// Why this program may not switch them, as SocketCAN without `CAP_NET_ADMIN`
    denied: Option<&'static str>,
    /// How long it takes to switch
    switch_time: Duration,
    /// How many times [CanInterface::close] ran
    closes: Arc<AtomicU32>,
}

impl SimInterface {
    /// The host's side of `node`, CAN FD when the bus has a data phase.
    fn new(node: Node, fd: bool) -> Self {
        SimInterface {
            node,
            fd,
            lost: AtomicU64::new(0),
            switches: Some(Switches::default()),
            denied: None,
            switch_time: Duration::ZERO,
            closes: Arc::default(),
        }
    }

    /// One that can't switch its bit rates, as a virtual SocketCAN interface.
    fn fixed_rates(node: Node, fd: bool) -> Self {
        SimInterface {
            switches: None,
            ..Self::new(node, fd)
        }
    }
}

impl CanInterface for SimInterface {
    async fn send(&self, frame: &CanFrame) -> std::io::Result<()> {
        let id = Id::extended(frame.id).expect("29 bits");
        let frame = match frame.format() {
            CanFormat::Classic => Frame::classic(id, frame.data()),
            CanFormat::Fd { rate_switch } => Frame::fd(id, frame.data(), rate_switch),
        };
        let frame = frame.map_err(std::io::Error::other)?;
        self.node.send(frame).await.map_err(std::io::Error::other)
    }

    async fn settled(&self) -> std::io::Result<()> {
        self.node.flush().await;
        Ok(())
    }

    async fn take_back(&self) -> std::io::Result<TakeBack> {
        let waiting = u64::try_from(self.node.waiting()).expect("a few frames");
        let before = self.node.stats().sent;
        self.node.abort_pending();
        // a frame on the wire ends its attempt
        self.node.flush().await;
        let sent = self.node.stats().sent - before;
        Ok(if sent == waiting {
            TakeBack::Sent
        } else {
            TakeBack::Dropped
        })
    }

    async fn check_take_back(&self) -> std::io::Result<()> {
        self.denied.map_or(Ok(()), |why| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                why,
            ))
        })
    }

    async fn receive(&self) -> std::io::Result<CanFrame> {
        let frame = self.node.recv().await.frame;
        let id = frame.id();
        let frame = match frame.format() {
            ww_can_sim::Format::Classic => CanFrame::new(id.raw(), id.is_extended(), frame.data()),
            ww_can_sim::Format::Fd { rate_switch } => {
                CanFrame::fd(id.raw(), id.is_extended(), frame.data(), rate_switch)
            }
        };
        Ok(frame.expect("a length of a DLC"))
    }

    fn take_rx_overflows(&self) -> u32 {
        let lost = self.node.stats().rx_lost;
        let before = self.lost.swap(lost, Ordering::Relaxed);
        u32::try_from(lost - before).expect("a few frames")
    }

    fn is_fd(&self) -> bool {
        self.fd
    }

    fn bit_rates(&self) -> Option<BusBitRates> {
        self.switches.is_some().then_some(BusBitRates {
            nominal: ww_si::Fixed::new(500_000),
            data: self.fd.then_some(ww_si::Fixed::new(2_000_000)),
        })
    }

    async fn set_bit_rates(&self, rates: BusBitRates) -> std::io::Result<()> {
        let switches = self
            .switches
            .as_ref()
            .expect("called only when it sets them");
        if !self.switch_time.is_zero() {
            tokio::time::sleep(self.switch_time).await;
        }
        let now = tokio::time::Instant::now();
        switches.lock().expect("not poisoned").push((now, rates));
        Ok(())
    }

    async fn check_bit_rates(&self, _rates: BusBitRates) -> std::io::Result<()> {
        self.denied.map_or(Ok(()), |why| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                why,
            ))
        })
    }

    async fn close(&self) -> std::io::Result<()> {
        self.closes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

fn node_id(id: u8) -> CanNodeId {
    CanNodeId::new(id).unwrap()
}

/// A device that echoes requests (300 B replies) as node `own`, on the test's LocalSet: the server is not Send.
fn start_device(
    node: Node,
    own: CanNodeId,
) -> (
    mpsc::UnboundedReceiver<LinkEvent>,
    tokio::task::JoinHandle<()>,
) {
    start_device_in::<CanFraming>(node, own)
}

/// [start_device] with the bus link's frames of form `F`.
fn start_device_in<F: CanForm + 'static>(
    node: Node,
    own: CanNodeId,
) -> (
    mpsc::UnboundedReceiver<LinkEvent>,
    tokio::task::JoinHandle<()>,
) {
    start_device_with::<F>(node, own, link_config())
}

/// [start_device_in] with a link config.
fn start_device_with<F: CanForm + 'static>(
    node: Node,
    own: CanNodeId,
    config: ww_device::LinkConfig<'static>,
) -> (
    mpsc::UnboundedReceiver<LinkEvent>,
    tokio::task::JoinHandle<()>,
) {
    const SLOT: usize = DEV_MAX_MESSAGE;
    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let fd = F::FRAME_LEN > CLASSIC_FRAME_LEN;
    let dev = tokio::task::spawn_local(async move {
        let mut tx_frame = vec![0u8; F::FRAME_LEN];
        let mut assembly = vec![0u8; 3 * SLOT + F::FRAME_LEN];
        let driver = |node| {
            if fd {
                Driver::fd(node, true)
            } else {
                Driver::new(node)
            }
        };
        let sink = CanSink::<_, F>::new(driver(node.clone()), own);
        let source = CanSource::<_, 64, 3, F>::new(driver(node), own);
        let rx = ww_device::FramedRx::<
            _,
            _,
            ww_device::transport::RxFramer<'_, F, ww_link::can::CanSender, 3>,
        >::with_slots(source, &mut assembly, SLOT);
        let tx = ww_device::FramedTx::new(sink, &mut tx_frame);
        serve_with(config, tx, rx, events_tx).await
    });
    (events_rx, dev)
}

/// Connects the event loop to its node, ignoring the handle the test helpers send.
struct To(CanBus, CanNodeId);

impl Transport for To {
    type Tx = CanTx;
    type Rx = CanRx;

    fn link_setup_timeout(&self) -> std::time::Duration {
        crate::event_loop::transport::link_setup_timeout::CAN
    }

    async fn connect(
        &mut self,
        _: DeviceHandle,
        tap: ClientTap,
        max_message_len: usize,
    ) -> Result<Opened<CanTx, CanRx>, String> {
        let handle = Box::new(NodeHandle {
            bus: self.0.clone(),
            node: self.1,
        });
        CanTransport.connect(handle, tap, max_message_len).await
    }
}

fn start_host(
    bus: &CanBus,
    node: CanNodeId,
) -> (mpsc::Sender<Command>, tokio::task::JoinHandle<()>) {
    let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(64);
    let host = tokio::spawn(crate::event_loop::core::worker(
        cmd_rx,
        To(bus.clone(), node),
    ));
    (cmd_tx, host)
}

/// The host's bus as `name`, counts from 0 so that runs are the same.
fn attach_host(name: &str, bus: &Bus) -> (CanBus, NodeKey) {
    attach_host_with(name, bus, NodeConfig::default())
}

fn attach_host_with(name: &str, bus: &Bus, config: NodeConfig) -> (CanBus, NodeKey) {
    let node = bus.attach(config);
    let key = node.key();
    let config = CanBusConfig::new().first_counts([0; PRIORITY_LEVELS]);
    let host = CanBus::attach(name, SimInterface::new(node, false), config).unwrap();
    (host, key)
}

/// Sends `payload` as a request and waits for its reply, or for `timeout`.
async fn request(
    cmd_tx: &mpsc::Sender<Command>,
    payload: &[u8],
    timeout: Duration,
) -> Result<Vec<u8>, crate::Error> {
    let (done_tx, done_rx) = oneshot::channel();
    let bytes = [0u8; UVlq32Backfill::LEN]
        .into_iter()
        .chain(payload.iter().copied())
        .collect();
    cmd_tx
        .send(Command::SendMessage {
            bytes,
            done_tx: Some((done_tx.into(), timeout)),
            trace: None,
        })
        .await
        .unwrap();
    done_rx.await.unwrap()
}

/// The kind of a bus link frame's head, None for another protocol's frame.
fn kind(attempt: &Attempt<'_>) -> Option<MessageKind> {
    CanId::from_raw(attempt.frame.id().raw()).map(|id| id.head.kind)
}

/// Requests in flight at a time in [host_and_device_talk_over_can]: their frames fit the device's RX FIFO while it
/// sends a reply. The bus has no flow control, and this device names no limit (`LinkConfig::rx_frames`).
const WINDOW: usize = 8;

#[tokio::test(start_paused = true)]
async fn host_and_device_talk_over_can() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            // an FDCAN with 32 elements of message RAM for its RX FIFO 0
            let fifo_32 = NodeConfig {
                rx_fifo_len: 32,
                ..NodeConfig::default()
            };
            let (mut events_rx, _dev) = start_device(bus.attach(fifo_32), node_id(1));
            let (host, _) = attach_host("talk", &bus);
            let (cmd_tx, _host_loop) = start_host(&host, node_id(1));
            let info = connect(&cmd_tx, (0, 3)).await.result.unwrap();
            assert_eq!(info.max_message_size, DEV_MAX_MESSAGE);
            assert_eq!(info.user_api_version.crate_id, "test_api");
            assert_eq!(events_rx.recv().await, Some(LinkEvent::Up));

            // replies of 300 bytes are 43 frames each
            let timeout = Duration::from_secs(1);
            for window in 0..8u32 {
                let requests: Vec<_> = (0..WINDOW as u32)
                    .map(|i| {
                        let n = window * WINDOW as u32 + i;
                        let cmd_tx = cmd_tx.clone();
                        (
                            n,
                            tokio::spawn(async move {
                                request(&cmd_tx, &n.to_le_bytes(), timeout).await
                            }),
                        )
                    })
                    .collect();
                for (n, reply) in requests {
                    let reply = reply.await.unwrap().unwrap();
                    assert_eq!((&reply[..4], reply.len()), (&n.to_le_bytes()[..], 300));
                }
            }

            // the backend could not process a request at all: a generic error, not a timeout
            match request(&cmd_tx, &[0xFF], timeout).await {
                Err(crate::Error::RemoteError(e)) => {
                    assert!(format!("{e:?}").contains("ResponseSerFailed"), "{e:?}")
                }
                other => panic!("expected RemoteError, got {other:?}"),
            }
            assert_eq!(host.stats(), CanStats::default(), "nothing dropped");
        })
        .await
}

/// One bus, two nodes: each event loop gets the frames of its node only.
#[tokio::test(start_paused = true)]
async fn nodes_on_one_bus_have_an_event_loop_each() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let (mut events_1, _dev_1) =
                start_device(bus.attach(NodeConfig::default()), node_id(1));
            let (mut events_2, _dev_2) =
                start_device(bus.attach(NodeConfig::default()), node_id(2));
            let (host, _) = attach_host("two", &bus);
            assert_eq!(CanBus::find("two").unwrap().own(), DEFAULT_HOST_NODE);
            let (cmd_1, _host_1) = start_host(&host, node_id(1));
            let (cmd_2, _host_2) = start_host(&host, node_id(2));
            connect(&cmd_1, (0, 3)).await.result.unwrap();
            connect(&cmd_2, (0, 3)).await.result.unwrap();
            assert_eq!(events_1.recv().await, Some(LinkEvent::Up));
            assert_eq!(events_2.recv().await, Some(LinkEvent::Up));

            let timeout = Duration::from_secs(1);
            let (one, two) = tokio::join!(
                request(&cmd_1, &[1; 20], timeout),
                request(&cmd_2, &[2; 20], timeout)
            );
            assert_eq!(one.unwrap()[..20], [1; 20]);
            assert_eq!(two.unwrap()[..20], [2; 20]);

            // a node has one connection at a time; the hub shares it
            let tap = ClientTap::default();
            assert!(host.open(node_id(1), 64, tap.clone()).is_err());
            assert!(host.open(host.own(), 64, tap).is_err());
            assert_eq!(key(host.name(), node_id(2)), "can:two:2");
        })
        .await
}

/// Each host sends one request, with the count of the request of the host before.
#[tokio::test(start_paused = true)]
async fn the_first_request_of_a_new_host_is_no_repeat() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let (_events, _dev) = start_device(bus.attach(NodeConfig::default()), node_id(1));
            for round in 0..3u8 {
                let (host, _) = attach_host("again", &bus);
                let (cmd_tx, host_loop) = start_host(&host, node_id(1));
                connect(&cmd_tx, (0, 3)).await.result.unwrap();
                let reply = request(&cmd_tx, &[round; 4], Duration::from_secs(1)).await;
                assert_eq!(reply.unwrap()[..4], [round; 4], "round {round}");
                host_loop.abort();
                host.close().await.unwrap();
            }
        })
        .await
}

/// A device's counts start at 0 after each reset, which is where they stopped after 23 answers of 39 frames
/// (897 frames, 14 * 64 + 1).
#[tokio::test(start_paused = true)]
async fn the_first_answer_after_a_reset_is_no_repeat() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let (host, _) = attach_host("resets", &bus);
            for round in 0..4u8 {
                let (_events, dev) = start_device(bus.attach(NodeConfig::default()), node_id(1));
                let (cmd_tx, host_loop) = start_host(&host, node_id(1));
                connect(&cmd_tx, (0, 3)).await.result.unwrap();
                for i in 0..23 {
                    let reply = request(&cmd_tx, &[i, round], Duration::from_secs(1)).await;
                    assert_eq!(
                        reply.unwrap()[..2],
                        [i, round],
                        "round {round}, request {i}"
                    );
                }
                host_loop.abort();
                dev.abort();
                _ = dev.await;
            }
        })
        .await
}

/// CAN's double reception: a frame whose last bit fails is sent again, and the receivers drop the repeat.
#[tokio::test(start_paused = true)]
async fn repeated_frames_are_dropped() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let device = bus.attach(NodeConfig::default());
            let device_key = device.key();
            let (_events, _dev) = start_device(device, node_id(1));
            let (host, _) = attach_host("repeats", &bus);
            let (cmd_tx, _host_loop) = start_host(&host, node_id(1));
            connect(&cmd_tx, (0, 3)).await.result.unwrap();

            // every 7th frame of the device's replies, first try only
            bus.set_faults(move |attempt| {
                (attempt.sender == device_key && attempt.retries == 0 && attempt.number % 7 == 0)
                    .then(|| Fault::LastEofBit { missed_by: vec![] })
            });
            for i in 0..5u8 {
                let reply = request(&cmd_tx, &[i; 30], Duration::from_secs(1)).await;
                assert_eq!(reply.unwrap()[..30], [i; 30]);
            }
            let stats = host.stats();
            assert!(stats.duplicates > 0, "{stats:?}");
            assert_eq!(stats.gaps, 0, "{stats:?}");
        })
        .await
}

/// A frame the host's controller lost drops its message alone: that request times out, the next one is answered.
#[tokio::test(start_paused = true)]
async fn a_lost_frame_drops_its_message() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let device = bus.attach(NodeConfig::default());
            let device_key = device.key();
            let (_events, _dev) = start_device(device, node_id(1));
            let (host, host_key) = attach_host("lost", &bus);
            let (cmd_tx, _host_loop) = start_host(&host, node_id(1));
            connect(&cmd_tx, (0, 3)).await.result.unwrap();

            // the host's FIFO overflows on one Continue of a reply
            let mut armed = true;
            bus.set_faults(move |attempt| {
                let hit = armed
                    && attempt.sender == device_key
                    && kind(attempt) == Some(MessageKind::Continue);
                armed &= !hit;
                hit.then_some(Fault::Overrun(host_key))
            });
            let timeout = Duration::from_millis(100);
            assert!(request(&cmd_tx, &[1; 10], timeout).await.is_err());
            assert_eq!(
                request(&cmd_tx, &[2; 10], timeout).await.unwrap()[..10],
                [2; 10]
            );
            let stats = host.stats();
            assert_eq!((stats.rx_lost, stats.gaps), (1, 1), "{stats:?}");
        })
        .await
}

/// A controller that sends the lowest identifier first reorders a node's frames: a message's kind is in the
/// identifier (a Full below an End), and so is its count (frame 0 below frame 63). A later Full overtakes the End
/// before it, and the receiver drops the split message on the gap. A driver sends in request order.
#[tokio::test(start_paused = true)]
async fn priority_order_breaks_split_messages() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let priority_order = NodeConfig {
                tx_order: TxOrder::Priority,
                ..NodeConfig::default()
            };
            let (_events, _dev) = start_device(bus.attach(priority_order), node_id(1));
            let (host, _) = attach_host("reordered", &bus);
            let (cmd_tx, _host_loop) = start_host(&host, node_id(1));
            assert!(connect(&cmd_tx, (0, 3)).await.result.is_err());
            let stats = host.stats();
            assert!(stats.gaps > 0, "{stats:?}");
        })
        .await
}

/// Cyphal frames (bit 23 clear) and standard ones share the bus: the host counts and drops them.
#[tokio::test(start_paused = true)]
async fn other_protocols_share_the_bus() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let (_events, _dev) = start_device(bus.attach(NodeConfig::default()), node_id(1));
            let (host, _) = attach_host("mixed", &bus);
            let (cmd_tx, _host_loop) = start_host(&host, node_id(1));
            connect(&cmd_tx, (0, 3)).await.result.unwrap();

            // a Cyphal heartbeat (subject 7509 of node 10, the tail byte last) and a standard frame
            let other = bus.attach(NodeConfig::default());
            let cyphal = Id::extended(0x107D_550A).unwrap();
            let standard = Id::standard(0x123).unwrap();
            let sent = 20;
            let chatter = tokio::spawn(async move {
                for i in 0..sent {
                    let id = if i % 2 == 0 { cyphal } else { standard };
                    other
                        .send(Frame::classic(id, &[0, 0, 0, 0, 0, 0, 0xE0]).unwrap())
                        .await
                        .unwrap();
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                other.flush().await;
            });
            for i in 0..5u8 {
                let reply = request(&cmd_tx, &[i; 30], Duration::from_secs(1)).await;
                assert_eq!(reply.unwrap()[..30], [i; 30]);
            }
            chatter.await.unwrap();
            let stats = host.stats();
            assert_eq!(stats.foreign, sent, "{stats:?}");
            assert_eq!(stats.gaps, 0, "{stats:?}");
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn an_attached_bus_is_found_by_name() {
    let sim = Bus::new(BusConfig::classic(BitRate::M1));
    let (host, _) = attach_host("sim:find", &sim);
    let found = find_or_open("sim:find").await.expect("attached");
    assert!(Arc::ptr_eq(&found.shared, &host.shared));
}

/// The bus name picks the interface opened: a gs_usb name or a SocketCAN interface.
#[tokio::test]
async fn a_bus_name_opens_its_interface() {
    let gs_usb = find_or_open("gs_usb@0")
        .await
        .err()
        .expect("no bit rate of 0");
    #[cfg(feature = "gs_usb")]
    assert!(
        gs_usb.to_string().contains("a bit rate is 500k"),
        "{gs_usb}"
    );
    #[cfg(not(feature = "gs_usb"))]
    assert!(
        gs_usb.to_string().contains("built without gs_usb adapters"),
        "{gs_usb}"
    );

    let socketcan = find_or_open("ww_none0")
        .await
        .err()
        .expect("no such interface");
    #[cfg(all(feature = "socketcan", target_os = "linux"))]
    assert!(
        socketcan
            .to_string()
            .contains("no network interface ww_none0"),
        "{socketcan}"
    );
    #[cfg(not(all(feature = "socketcan", target_os = "linux")))]
    assert!(
        socketcan
            .to_string()
            .contains("no adapter this program opens has this name"),
        "{socketcan}"
    );
}

/// The bus link on CAN FD: a host and a node exchange packed frames of up to 64 bytes.
#[tokio::test(start_paused = true)]
async fn host_and_device_talk_over_can_fd() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::fd(BitRate::M1, BitRate::M5));
            let fifo_32 = NodeConfig {
                rx_fifo_len: 32,
                ..NodeConfig::default()
            };
            let (mut events_rx, _dev) =
                start_device_in::<CanFdFraming>(bus.attach(fifo_32), node_id(1));
            let fd = CanFormat::Fd { rate_switch: true };
            let config = CanBusConfig::new().format(fd);
            let interface = SimInterface::new(bus.attach(NodeConfig::default()), true);
            let host = CanBus::attach("fd", interface, config).unwrap();
            assert_eq!(host.format(), fd);
            let (cmd_tx, _host_loop) = start_host(&host, node_id(1));
            let info = connect(&cmd_tx, (0, 3)).await.result.unwrap();
            assert_eq!(info.max_message_size, DEV_MAX_MESSAGE);
            assert_eq!(events_rx.recv().await, Some(LinkEvent::Up));

            let start = bus.log().len();
            for n in 0..WINDOW as u32 {
                let reply = request(&cmd_tx, &n.to_le_bytes(), Duration::from_secs(1))
                    .await
                    .unwrap();
                assert_eq!((&reply[..4], reply.len()), (&n.to_le_bytes()[..], 300));
            }
            let frames: Vec<Frame> = bus.log()[start..]
                .iter()
                .filter_map(|entry| match entry.event {
                    ww_can_sim::Event::Frame { frame, .. } => Some(frame),
                    _ => None,
                })
                .collect();
            assert!(
                frames
                    .iter()
                    .all(|f| f.is_fd() && f.id().raw() & 1 << 20 != 0),
                "packed CAN FD frames only"
            );
            // a request and a 300 B reply: one frame and 5 of up to 64 bytes, not 1 and 43 classic ones
            assert_eq!(frames.len(), WINDOW * 6);
            assert_eq!(host.stats(), CanStats::default(), "nothing dropped");
        })
        .await
}

/// Closing a bus closes it for every holder, awaits its interface's close once and frees its name.
#[tokio::test(start_paused = true)]
async fn closing_a_bus_closes_its_interface_once() {
    let sim = Bus::new(BusConfig::classic(BitRate::M1));
    let interface = SimInterface::new(sim.attach(NodeConfig::default()), false);
    let closes = interface.closes.clone();
    let host = CanBus::attach("sim:close", interface, CanBusConfig::new()).unwrap();
    let other = CanBus::find("sim:close").expect("attached");

    host.close().await.unwrap();
    assert_eq!(closes.load(Ordering::Relaxed), 1);
    assert!(CanBus::find("sim:close").is_none(), "the name is free");
    other.close().await.unwrap();
    assert_eq!(closes.load(Ordering::Relaxed), 1, "closed once");

    let interface = SimInterface::new(sim.attach(NodeConfig::default()), false);
    let again = interface.closes.clone();
    let _host = CanBus::attach("sim:close", interface, CanBusConfig::new()).unwrap();
    close_all().await.unwrap();
    assert_eq!(again.load(Ordering::Relaxed), 1, "close_all closes it");
    assert!(CanBus::find("sim:close").is_none());
}

/// The ports of a closed bus end with the reason, as do the events of its discovery: also those made after.
#[tokio::test(start_paused = true)]
async fn closing_a_bus_ends_its_ports_and_its_discovery() {
    let sim = Bus::new(BusConfig::classic(BitRate::M1));
    let (host, _) = attach_host("sim:ports", &sim);
    let mut port = host.chorus();
    let discovery = BusDiscovery::start(&host, DiscoveryConfig::new());
    let mut events = discovery.events();
    host.close().await.unwrap();

    let reason = "CAN bus closed: closed by the host".to_owned();
    let closed = Err(ChorusRecvError::Closed(reason.clone()));
    assert_eq!(port.recv().await, closed);
    assert_eq!(host.chorus().recv().await, closed);
    assert_eq!(events.recv().await, Err(RecvError::Closed));
    assert_eq!(discovery.events().recv().await, Err(RecvError::Closed));
    assert_eq!(discovery.stop_reason(), reason);
}

/// A bus whose last handle goes without a close puts its interface back all the same, and `close_all` awaits it: a
/// command's connection ends before the program closes its buses (TEST-48).
#[tokio::test(start_paused = true)]
async fn dropping_a_bus_closes_its_interface() {
    let sim = Bus::new(BusConfig::classic(BitRate::M1));
    let interface = SimInterface::new(sim.attach(NodeConfig::default()), false);
    let closes = interface.closes.clone();
    let host = CanBus::attach("sim:dropped", interface, CanBusConfig::new()).unwrap();
    drop(host);
    assert!(CanBus::find("sim:dropped").is_none(), "the name is free");
    close_all().await.unwrap();
    assert_eq!(closes.load(Ordering::Relaxed), 1, "close_all awaited it");
    close_all().await.unwrap();
    assert_eq!(closes.load(Ordering::Relaxed), 1, "closed once");
}

#[tokio::test(start_paused = true)]
async fn can_fd_on_a_classic_interface_is_refused() {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    let interface = SimInterface::new(bus.attach(NodeConfig::default()), false);
    let config = CanBusConfig::new().format(CanFormat::Fd { rate_switch: false });
    let Err(e) = CanBus::attach("fd on classic", interface, config) else {
        panic!("a classic interface");
    };
    assert!(e.to_string().contains("classic frames only"), "{e}");
}

/// Data1 messages reach a [ChorusPort] from anonymous sources to the allocator, split across frames; the port sends
/// to every node from the host's id.
#[tokio::test(start_paused = true)]
async fn a_chorus_port_hears_anonymous_nodes_and_sends_to_all() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let (host, _) = attach_host("chorus", &bus);
            let mut port = host.chorus();
            let node = bus.attach(NodeConfig::default());

            let anonymous = AnonymousId::from_bits(5);
            let mut transmitter = CanTransmitter::<CanFraming>::anonymous(anonymous);
            let message: Vec<u8> = (0..20).collect();
            let frames = TxFramer::new(CanFormat::Classic)
                .frames(Kind::Data1 as u8, &message)
                .unwrap();
            assert!(frames.len() > 1, "a split message");
            for (head, frame) in frames {
                let id = transmitter.next_id(ALLOCATOR, head, Priority::NORMAL);
                let frame = Frame::classic(Id::extended(id.to_raw()).unwrap(), frame.data());
                node.send(frame.unwrap()).await.unwrap();
            }
            let got = port.recv().await.unwrap();
            assert_eq!(
                got,
                BusMessage {
                    source: SourceId::Anonymous(anonymous),
                    destination: ALLOCATOR,
                    priority: Priority::NORMAL,
                    bytes: message.into(),
                }
            );

            port.send(ALL, Priority::NORMAL, &[1, 2, 3]).await.unwrap();
            let frame = node.recv().await.frame;
            let id = CanId::from_raw(frame.id().raw()).unwrap();
            assert_eq!(
                (id.source, id.destination, id.head.channel),
                (DEFAULT_HOST_NODE.get(), ALL, Kind::Data1 as u8)
            );
            assert_eq!(frame.data(), [1, 2, 3]);
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn a_switch_nobody_waits_for_is_known_and_goes_first() {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    let interface = SimInterface {
        switch_time: Duration::from_millis(10),
        ..SimInterface::new(bus.attach(NodeConfig::default()), false)
    };
    let switches = interface.switches.clone().unwrap();
    let host = CanBus::attach("switch-dropped", interface, CanBusConfig::new()).unwrap();
    let rates = |nominal| BusBitRates {
        nominal: ww_si::Fixed::new(nominal),
        data: None,
    };
    let (slow, slower) = (rates(250_000), rates(125_000));

    let early = Duration::from_millis(1);
    let dropped = tokio::time::timeout(early, host.set_bit_rates(slow)).await;
    assert!(dropped.is_err(), "it takes longer");
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(host.bit_rates(), Some(slow));

    let dropped = tokio::time::timeout(early, host.set_bit_rates(slower)).await;
    assert!(dropped.is_err(), "it takes longer");
    host.set_bit_rates(slow).await.unwrap();
    assert_eq!(host.bit_rates(), Some(slow));
    let switches = switches.lock().unwrap();
    let order: Vec<_> = switches.iter().map(|(_at, rates)| *rates).collect();
    assert_eq!(order, [slow, slower, slow]);
}
