//! What a device or a client may grow in the hub (SRV-113): each way is bounded. A flooding device loses its link and
//! every tunnel hears why; a client that asks on and on or doesn't read loses its own tunnel only.

use wire_weaver::DisconnectReason;
use wire_weaver::shrink_wrap::tail_bytes::{TailBytes, TailBytesOwned};
use wire_weaver::shrink_wrap::{RefVec, SerializeShrinkWrap, UVlq32};
use wire_weaver_client::in_process::{DeviceRx, DeviceTx, TokioClock, device};
use wire_weaver_client::internal::ForwardSink;
use wire_weaver_client::ww_client_server::{Event, EventKind};
use ww_client_server::resource_path;
use ww_device::link::{Received, Transmit};
use ww_device::ww_link::{ApiHashPair, ImageFacts};
use ww_device::{Clock, DeviceLink, LinkConfig, MessageRx, MessageTx};

use super::*;
use crate::forwards;
use crate::tests::{config, runtime_dir};
use crate::tunnel::{KEPT_BYTES_MAX, QUEUE_DATA_BYTES, cost};

/// More than any queue of the hub holds.
const FLOOD_BYTES: usize = 24 * 1024 * 1024;
const PART_BYTES: usize = 64 * 1024;
const MESSAGE_MAX: usize = 2 * PART_BYTES;
const STREAM: u32 = 3;
const OVERRUN: DisconnectReason = DisconnectReason::Other(ww_byte_stream::DISCONNECT_OVERRUN);

fn event(kind: EventKind<'_>) -> Vec<u8> {
    let event = Event {
        seq: UVlq32(0),
        result: Ok(kind),
    };
    let mut buf = vec![0; PART_BYTES + 64];
    event.to_ww_bytes(&mut buf).unwrap().to_vec()
}

/// A part of introspection data: at the root path, never dropped.
fn part() -> Vec<u8> {
    let data = [0; PART_BYTES];
    event(EventKind::StreamData {
        path: RefVec::Slice { slice: &[] },
        data: TailBytes(&data),
    })
}

fn stream_data(data: &[u8]) -> Vec<u8> {
    let path = resource_path([STREAM]);
    event(EventKind::StreamData {
        path: RefVec::Slice { slice: &path },
        data: TailBytes(data),
    })
}

/// A state with tunnels 1 and 2.
pub(super) fn two_clients() -> (State, [Arc<TunnelQueue>; 2]) {
    let mut state = capture_tests::state();
    let queues = [TunnelQueue::new(), TunnelQueue::new()];
    for (id, queue) in (1..).zip(&queues) {
        let queue = queue.clone();
        state
            .on_message(ToDevice::Join {
                id,
                queue,
                joined: oneshot::channel().0,
            })
            .unwrap();
    }
    (state, queues)
}

#[test]
fn events_ahead_of_the_hub_are_dropped_or_end_the_link() {
    let (mut tx, mut rx) = forwards::queue();
    let empty = stream_data(&[]);
    let fit = QUEUE_DATA_BYTES / cost(&empty);
    for _ in 0..10 * fit {
        tx.push(Forwarded::Event(empty.clone())).unwrap();
    }
    let queued = std::iter::from_fn(|| rx.try_recv()).count();
    assert_eq!(queued, fit, "the rest is dropped");
    // room again, and what can't be dropped goes on up to the bound
    let mut parts = 0;
    let overrun = loop {
        match tx.push(Forwarded::Event(part())) {
            Ok(()) => parts += 1,
            Err(overrun) => break overrun,
        }
        assert!(parts * PART_BYTES < FLOOD_BYTES, "no bound");
    };
    let limit = KEPT_BYTES_MAX;
    assert_eq!(overrun, Overrun::HubFlood { limit });
    assert_eq!(parts, limit / cost(&part()));
    // a request that failed is told all the same
    let failed = Forwarded::Failed {
        tag: 7,
        error: wire_weaver_client::Error::Timeout,
    };
    tx.push(failed).unwrap();
}

#[test]
fn introspection_data_without_end_ends_the_link() {
    let (mut state, _queues) = two_clients();
    let (reply, _bundle) = oneshot::channel();
    state.on_message(ToDevice::Bundle { reply }).unwrap();
    let mut parts = 0;
    let overrun = loop {
        match state.on_forwarded(Forwarded::Event(part())) {
            Ok(()) => parts += 1,
            Err(overrun) => break overrun,
        }
        assert!(parts * PART_BYTES < FLOOD_BYTES, "no bound");
    };
    let (path, limit) = (vec![], KEPT_BYTES_MAX);
    assert_eq!(overrun, Overrun::StreamFlood { path, limit });
}

#[test]
fn a_client_that_asks_on_and_on_loses_its_own_tunnel() {
    let introspect =
        envelope::request(&[], Priority::NORMAL, RequestKindOwned::Introspect).unwrap();
    let open = envelope::request(
        &[STREAM],
        Priority::NORMAL,
        RequestKindOwned::StreamOpen {
            resume: None,
            max_age: None,
            raw: false,
            args: TailBytesOwned(vec![]),
        },
    )
    .unwrap();
    for request in [introspect, open] {
        let (_, rest) = envelope::split_seq(&request).unwrap();
        let (mut state, [first, second]) = two_clients();
        // the first one's request is on its way, the second one's wait for its answer
        state.request(1, envelope::with_seq(1, rest)).unwrap();
        for seq in 1..=WAITING_MAX as u32 {
            state.request(2, envelope::with_seq(seq, rest)).unwrap();
        }
        assert!(!second.is_cut(), "within the bound");
        state.request(2, envelope::with_seq(9999, rest)).unwrap();
        assert!(second.is_cut());
        assert!(!first.is_cut());
        assert_eq!(state.out.len(), 1, "the device was asked once");
    }
}

#[test]
fn echoes_nobody_asked_for_cost_nothing() {
    let (mut router, routes, mut sink) = wiring();
    let queue = TunnelQueue::new();
    routes.tunnels.locked().insert(1, queue.clone());
    let mut echo = |n: usize| {
        for _ in 0..n {
            router.forward(Forwarded::Loopback(vec![0; 64])).unwrap();
        }
        queue.take().0.len()
    };
    assert_eq!(echo(10), 0);
    routes.loopback_asked(1, 3);
    assert_eq!(echo(10), 3);
    // another client's test is not the first one's
    routes.loopback_asked(1, 3);
    routes.loopback_asked(2, 0);
    assert_eq!(echo(10), 0);
    assert!(sink.try_recv().is_none());
}

/// A device without a server: it goes through link setup, answers no request but passes it to `seen`, and sends
/// [FLOOD_BYTES] of introspection data once told to.
async fn flooding_device(
    (mut tx, mut rx): (DeviceTx, DeviceRx),
    mut flood: Option<oneshot::Receiver<()>>,
    seen: mpsc::UnboundedSender<Vec<u8>>,
) {
    let clock = TokioClock::new();
    let config = LinkConfig::new(
        ww_hub_api::HUB_FULL_GID,
        ww_hub_api::HUB_WIRE_VERSION,
        ApiHashPair::empty(),
        ImageFacts::default(),
        ww_client_server::COMPACT_VERSION,
    );
    let mut link = DeviceLink::new(config, MESSAGE_MAX);
    rx.wait_connected().await;
    link.on_transport_up(clock.now());
    let mut scratch = [0; 512];
    loop {
        while let Some(out) = link.poll_transmit(clock.now(), &mut scratch) {
            _ = match out {
                Transmit::Message { kind, bytes } => {
                    tx.write_message(kind, Priority::NORMAL, bytes).await
                }
                Transmit::Hello(hello) => tx.write_hello(&hello).await,
                Transmit::NewSession | Transmit::Flush => Ok(()),
            };
        }
        let told = async {
            match &mut flood {
                Some(flood) => flood.await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            message = rx.wait_message() => {
                if message.is_err() {
                    link.on_transport_down();
                    rx.wait_connected().await;
                    link.on_transport_up(clock.now());
                    continue;
                }
                let ((), kind, bytes) = rx.message().unwrap();
                if let Some(Received::Data(request)) =
                    link.handle_message(clock.now(), kind, bytes)
                {
                    // a test that doesn't look dropped the other end
                    _ = seen.send(request.to_vec());
                }
                rx.consume();
            }
            told = told => {
                flood = None;
                told.unwrap();
                let part = part();
                for _ in 0..FLOOD_BYTES / PART_BYTES {
                    let kind = Kind::Data2 as u8;
                    _ = tx.write_message(kind, Priority::NORMAL, &part).await;
                }
            }
        }
    }
}

/// Not ones the hub gives its own clients.
pub(super) const IDS: [u32; 2] = [101, 102];

/// A hub that serves no socket, and the device `inproc:<name>` open in it with two tunnels.
pub(super) struct Bench {
    pub(super) bound: crate::Bound,
    pub(super) device: DeviceHandle,
    pub(super) queues: [Arc<TunnelQueue>; 2],
    /// The requests that reached the device
    pub(super) seen: mpsc::UnboundedReceiver<Vec<u8>>,
}

impl Bench {
    /// With what tells the device to flood.
    pub(super) async fn new(name: &str) -> (Self, oneshot::Sender<()>) {
        let mut config = config(&runtime_dir(name), 60_000);
        // the hub itself asks the device for its API only
        config.sync = false;
        let bound = crate::Bound::bind(config).unwrap().expect("no other hub");
        let (flood, told) = oneshot::channel();
        let (seen_tx, seen) = mpsc::unbounded_channel();
        let medium = device(name, MESSAGE_MAX);
        tokio::spawn(flooding_device(medium, Some(told), seen_tx));
        let queues = [TunnelQueue::new(), TunnelQueue::new()];
        let key = format!("inproc:{name}");
        let device = join(&bound.hub, &key, IDS[0], &queues[0]).await.unwrap();
        join(&bound.hub, &key, IDS[1], &queues[1]).await.unwrap();
        let bench = Self {
            bound,
            device,
            queues,
            seen,
        };
        (bench, flood)
    }

    /// Every tunnel hears that the device flooded the hub, and the hub let it go.
    async fn expect_overrun(self) {
        for queue in &self.queues {
            assert_eq!(queue.ended().await, OVERRUN);
            assert!(!queue.is_cut());
        }
        let slot = self.bound.hub.device_slot(&self.device.device.key);
        assert!(slot.lock().await.is_none(), "the next tunnel opens it anew");
    }
}

/// Its first request may be refused at once, and the refusal needs the tunnel.
#[tokio::test]
async fn a_client_is_told_of_a_tunnel_that_gets_answers() {
    let (bench, _flood) = Bench::new("bounds_joined").await;
    let state = bench.device.device.state.lock().await;
    let joined: Vec<u32> = state.tunnels.keys().copied().collect();
    assert_eq!(joined, IDS);
}

/// The hub waits for something else meanwhile, as when the device takes no request.
#[tokio::test]
async fn a_device_that_floods_a_busy_hub_loses_its_link() {
    let (bench, flood) = Bench::new("bounds_busy").await;
    let device = bench.device.device.clone();
    let state = device.state.lock().await;
    flood.send(()).unwrap();
    while !state.routes.overrun.load(Ordering::Relaxed) {
        tokio::task::yield_now().await;
    }
    drop(state);
    bench.expect_overrun().await;
}

#[tokio::test]
async fn a_device_that_sends_introspection_data_without_end_loses_its_link() {
    let (bench, flood) = Bench::new("bounds_introspection").await;
    let (reply, _bundle) = oneshot::channel();
    _ = bench.device.tx.send(ToDevice::Bundle { reply });
    // taken: the hub waits for the data
    let (reply, tunnels) = oneshot::channel();
    _ = bench.device.tx.send(ToDevice::Tunnels { reply });
    assert_eq!(tunnels.await.unwrap(), IDS);
    flood.send(()).unwrap();
    bench.expect_overrun().await;
}

/// The client's thread stands still once it is connected: the socket fills up, and the hub waits to write.
#[tokio::test]
async fn a_client_that_does_not_read_loses_its_own_tunnel() {
    let (bench, _flood) = Bench::new("bounds_reader").await;
    let Bench {
        bound,
        device,
        queues: [first, _],
        ..
    } = bench;
    let socket = bound.socket.display().to_string();
    let hub = tokio::spawn(bound.run());
    let (connected_tx, connected) = oneshot::channel();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let program = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let config = ClientConfig::new()
                .hub_device_at(socket, "inproc:bounds_reader")
                .traits_only();
            let client = wire_weaver_client::PreparedConnection::<Raw>::new(config)
                .connect()
                .await;
            connected_tx.send(client.is_ok()).unwrap();
            _ = stopped.recv();
        });
    });
    assert!(connected.await.unwrap());
    let tunnels = async || {
        let (reply, tunnels) = oneshot::channel();
        _ = device.tx.send(ToDevice::Tunnels { reply });
        tunnels.await.unwrap()
    };
    let ids = tunnels().await;
    let id = *ids.iter().find(|id| !IDS.contains(*id)).unwrap();
    let queue = device.device.state.lock().await.tunnels[&id].clone();
    // an honest amount first, which the hub takes and can't write: more than the socket holds, in messages that fit
    let answer = stream_data(&[0; 1024]);
    for _ in 0..4 * 1024 {
        queue.push(Kind::Data2, answer.clone());
    }
    while !queue.is_empty() {
        tokio::task::yield_now().await;
    }
    assert!(!queue.is_cut(), "slow, and within the bound");
    for _ in 0..FLOOD_BYTES / answer.len() {
        queue.push(Kind::Data2, answer.clone());
    }
    assert!(queue.is_cut());
    assert!(queue.is_empty(), "let go at once");
    while tunnels().await.contains(&id) {
        tokio::task::yield_now().await;
    }
    // the device and its other clients go on
    assert_eq!(tunnels().await, IDS);
    first.push(Kind::Data2, part());
    let (items, ended) = first.take();
    assert_eq!((items.len(), ended), (1, None));
    stop.send(()).unwrap();
    program.join().unwrap();
    hub.abort();
}
