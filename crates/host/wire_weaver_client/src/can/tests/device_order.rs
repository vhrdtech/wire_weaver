//! The order a device serves and sends in on a simulated bus: urgent events pass a long reply (TR-35), waiting
//! requests are served by priority (SRV-44).

use std::cell::RefCell;
use std::rc::Rc;

use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{SerializeShrinkWrap, UVlq32};
use wire_weaver::{ConnectionId, Priority, Route, SerializedEvent};
use ww_client_server::{Event, EventKind};
use ww_device::blocking;
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::{CanRx as _, UrgentError, UrgentQueue};
use ww_device::transport::RxFramer;
use ww_device::waiting::RequestQueue;
use ww_device::{Clock as _, FramedRx, FramedTx};
use ww_link::can::CanSender;

use super::*;
use crate::event_loop::device_e2e_tests::{Echo, TokioClock, serve};

/// What an urgent event carries, to find it on the bus.
const ALARM: [u8; 2] = [0xA5, 0x5A];
const TIMEOUT: Duration = Duration::from_secs(1);

/// The bytes of an event with `data`.
fn event(data: &[u8]) -> Vec<u8> {
    let event = Event {
        seq: UVlq32(0),
        result: Ok(EventKind::Value {
            data: TailBytes(data),
        }),
    };
    let mut buf = [0; 128];
    event.to_ww_bytes(&mut buf).unwrap().to_vec()
}

/// The payload of a request of `priority`, which starts with its priority: the echoed reply has `id` in its second
/// byte.
fn payload(priority: Priority, id: u8) -> [u8; 2] {
    [priority.level() << 5, id]
}

/// The host's side of a simulated bus of form `F`.
pub(super) fn attach_host_in<F: CanForm>(name: &str, bus: &Bus) -> CanBus {
    let fd = F::FRAME_LEN > CLASSIC_FRAME_LEN;
    let format = match fd {
        true => CanFormat::Fd { rate_switch: true },
        false => CanFormat::Classic,
    };
    let interface = SimInterface::new(bus.attach(NodeConfig::default()), fd);
    CanBus::attach(name, interface, CanBusConfig::new().format(format)).unwrap()
}

/// Device 1 sends a reply of 300 bytes, an event pushed meanwhile goes out before its last frame.
async fn an_urgent_event_passes_a_reply<F: CanForm + 'static, const BYTES: usize>(
    name: &'static str,
    sim: BusConfig,
) {
    let bus = Bus::new(sim);
    let alarms: &'static UrgentQueue<NoopRawMutex, F, 4, BYTES> =
        Box::leak(Box::new(UrgentQueue::new()));
    // one frame at the controller at a time: the others are still the server's to order
    let node = bus.attach(NodeConfig {
        mailboxes: 1,
        rx_fifo_len: 32,
        ..NodeConfig::default()
    });
    let (events_tx, _events_rx) = mpsc::unbounded_channel();
    tokio::task::spawn_local(async move {
        let mut tx_frame = vec![0u8; F::FRAME_LEN];
        let mut assembly = vec![0u8; 3 * DEV_MAX_MESSAGE + F::FRAME_LEN];
        let driver = |node| match F::FRAME_LEN > CLASSIC_FRAME_LEN {
            true => Driver::fd(node, true),
            false => Driver::new(node),
        };
        let sink = CanSink::<_, F>::new(driver(node.clone()), node_id(1))
            .with_urgent::<_, 4, BYTES, 1>(alarms);
        let source = CanSource::<_, 64, 3, F>::new(driver(node), node_id(1));
        let rx = FramedRx::<_, _, RxFramer<'_, F, CanSender, 3>>::with_slots(
            source,
            &mut assembly,
            DEV_MAX_MESSAGE,
        );
        serve(FramedTx::new(sink, &mut tx_frame), rx, events_tx).await
    });

    let alarm = event(&ALARM);
    let to_all = SerializedEvent::new(&alarm, Route::EVENT);
    let long = event(&[0; BYTES]);
    let too_long = alarms.push(SerializedEvent::new(&long, Route::EVENT));
    assert_eq!(too_long, Err(UrgentError::TooLong));
    // no host yet: they go nowhere, and make room
    for _ in 0..4 {
        alarms.push(to_all).unwrap();
    }
    assert_eq!(alarms.push(to_all), Err(UrgentError::Full));

    let host = attach_host_in::<F>(name, &bus);
    let (cmd_tx, _host_loop) = start_host(&host, node_id(1));
    connect(&cmd_tx, (0, 3)).await.result.unwrap();
    let watch = bus.attach(NodeConfig::default());
    let reply = tokio::task::spawn_local(async move {
        request(&cmd_tx, &payload(Priority::NORMAL, 1), TIMEOUT).await
    });

    // the frames from the reply's first to its last one, true for the alarm
    let mut order = vec![];
    loop {
        let frame = watch.recv().await.frame;
        let id = CanId::from_raw(frame.id().raw()).unwrap();
        if id.source != 1 {
            continue;
        }
        if order.is_empty() {
            assert_eq!(id.head.kind, MessageKind::Start);
            // answers a request of a host that is gone
            let gone = Route::reply(Priority::URGENT, ConnectionId(1000));
            alarms.push(SerializedEvent::new(&alarm, gone)).unwrap();
            alarms.push(to_all).unwrap();
        }
        order.push(frame.data().windows(2).any(|bytes| bytes == ALARM));
        if id.head.kind == MessageKind::End {
            break;
        }
    }
    let alarms_sent = order.iter().filter(|alarm| **alarm).count();
    assert_eq!(alarms_sent, 1, "once, to the host that is up: {order:?}");
    assert_eq!(order.last(), Some(&false), "before the reply's last frame");
    assert_eq!(reply.await.unwrap().unwrap().len(), 300);
    assert_eq!(host.stats(), CanStats::default(), "nothing dropped");
}

#[tokio::test(start_paused = true)]
async fn an_urgent_event_passes_a_reply_on_classic_can() {
    let sim = BusConfig::classic(BitRate::M1);
    let test = an_urgent_event_passes_a_reply::<CanFraming, 8>("alarm", sim);
    tokio::task::LocalSet::new().run_until(test).await;
}

#[tokio::test(start_paused = true)]
async fn an_urgent_event_passes_a_reply_on_can_fd() {
    let sim = BusConfig::fd(BitRate::M1, BitRate::M5);
    let test = an_urgent_event_passes_a_reply::<CanFdFraming, 64>("alarm-fd", sim);
    tokio::task::LocalSet::new().run_until(test).await;
}

/// Sends these requests at once, and returns their ids in the order they were answered.
pub(super) async fn answered(
    cmd_tx: &mpsc::Sender<Command>,
    requests: &[(Priority, u8)],
) -> Vec<u8> {
    let order = Rc::new(RefCell::new(vec![]));
    let mut waiting = vec![];
    for &(priority, id) in requests {
        let (cmd_tx, order) = (cmd_tx.clone(), order.clone());
        waiting.push(tokio::task::spawn_local(async move {
            let reply = request(&cmd_tx, &payload(priority, id), TIMEOUT).await;
            order.borrow_mut().push(reply.unwrap()[1]);
        }));
    }
    for request in waiting {
        request.await.unwrap();
    }
    order.take()
}

/// A request and the ones that arrive while it is served.
const REQUESTS: [(Priority, u8); 4] = [
    (Priority::LOWEST, 2),
    (Priority::NORMAL, 3),
    (Priority::NORMAL, 4),
    (Priority::URGENT, 5),
];

/// A controller whose FIFO holds what arrives while the device sends a reply.
fn fifo_32(bus: &Bus) -> Node {
    bus.attach(NodeConfig {
        rx_fifo_len: 32,
        ..NodeConfig::default()
    })
}

#[tokio::test(start_paused = true)]
async fn waiting_requests_are_served_by_priority() {
    let test = async {
        let bus = Bus::new(BusConfig::classic(BitRate::M1));
        let node = fifo_32(&bus);
        tokio::task::spawn_local(async move {
            let (mut tx_frame, mut assembly) = ([0; 8], [0; 3 * 512 + 8]);
            let (mut scratch, mut event_scratch) = ([0; 512], [0; 512]);
            let mut queue = RequestQueue::<4, 32>::new();
            let sink = CanSink::<_, CanFraming>::new(Driver::new(node.clone()), node_id(1));
            let source = CanSource::<_, 64, 3>::new(Driver::new(node), node_id(1));
            let mut server = ww_device::Server::new(
                link_config(),
                FramedTx::new(sink, &mut tx_frame),
                FramedRx::<_, _, RxFramer<'_, CanFraming, CanSender, 3>>::with_slots(
                    source,
                    &mut assembly,
                    512,
                ),
                TokioClock(tokio::time::Instant::now()),
                &mut scratch,
                &mut event_scratch,
            )
            .with_waiting(&mut queue);
            loop {
                let ready = server.wait().await;
                server.handle(ready, &mut Echo).await;
            }
        });
        let (host, _) = attach_host("turns", &bus);
        let (cmd_tx, _host_loop) = start_host(&host, node_id(1));
        connect(&cmd_tx, (0, 3)).await.result.unwrap();
        let watch = bus.attach(NodeConfig::default());

        // of the lowest priority, so that its reply doesn't hold the other requests back
        let first = {
            let cmd_tx = cmd_tx.clone();
            tokio::task::spawn_local(async move {
                request(&cmd_tx, &payload(Priority::LOWEST, 1), TIMEOUT).await
            })
        };
        // its reply is under way
        while CanId::from_raw(watch.recv().await.frame.id().raw())
            .unwrap()
            .source
            != 1
        {}
        assert_eq!(answered(&cmd_tx, &REQUESTS).await, [5, 3, 4, 2]);
        assert_eq!(first.await.unwrap().unwrap()[1], 1);
        assert_eq!(host.stats(), CanStats::default(), "nothing dropped");

        // more than the queue holds, and one that is longer than a slot: all are served
        let many: Vec<_> = (0..12).map(|id| (Priority::NORMAL, id)).collect();
        let long = request(&cmd_tx, &[0x40; 40], TIMEOUT);
        let (order, long) = tokio::join!(answered(&cmd_tx, &many), long);
        assert_eq!(order, (0..12).collect::<Vec<_>>());
        assert_eq!(long.unwrap()[..40], [0x40; 40]);
    };
    tokio::task::LocalSet::new().run_until(test).await;
}

/// A firmware without an async runtime, whose loop is busy with something else at times.
#[tokio::test(start_paused = true)]
async fn a_blocking_server_serves_waiting_requests_by_priority() {
    let test = async {
        let bus = Bus::new(BusConfig::classic(BitRate::M1));
        // the simulated time stands still while a reply is written
        let node = bus.attach(NodeConfig {
            mailboxes: 256,
            rx_fifo_len: 32,
            ..NodeConfig::default()
        });
        tokio::task::spawn_local(async move {
            let clock = TokioClock(tokio::time::Instant::now());
            let (mut tx_frame, mut assembly) = ([0; 8], [0; 3 * 512 + 8]);
            let (mut scratch, mut event_scratch) = ([0; 512], [0; 512]);
            let mut queue = RequestQueue::<8, 32>::new();
            let mut can = Driver::new(node.clone());
            let mut server = blocking::Server::on_bus::<_, 3>(
                link_config(),
                CanSink::<_, CanFraming>::new(Driver::new(node.clone()), node_id(1)),
                CanSource::<(), 64, 3, CanFraming>::new((), node_id(1)),
                &mut tx_frame,
                &mut assembly,
                &mut scratch,
                &mut event_scratch,
            )
            .with_waiting(&mut queue);
            server.on_transport_up(clock.now());
            loop {
                let idle = clock.now() + TIMEOUT;
                let timers = [server.poll_timeout(), server.timed_timeout()];
                let wake = timers.into_iter().flatten().fold(idle, |a, b| a.min(b));
                let mut data = [0; 8];
                let frame = tokio::select! {
                    biased;
                    frame = can.receive(&mut data) => Some(frame.unwrap()),
                    () = clock.wait_until(wake) => None,
                };
                if let Some(frame) = frame {
                    server.on_can_frame(clock.now(), frame, &data[..frame.len], &mut Echo);
                    // busy, more frames arrive
                    tokio::time::sleep(Duration::from_millis(3)).await;
                    while let Some(received) = node.try_recv() {
                        let frame = received.frame;
                        let received = ww_device::can::CanRxFrame {
                            id: frame.id().raw(),
                            extended: frame.id().is_extended(),
                            len: frame.data().len(),
                            stamp: None,
                        };
                        server.on_can_frame(clock.now(), received, frame.data(), &mut Echo);
                    }
                }
                server.poll(clock.now());
                server.poll_timed(clock.now(), &mut Echo);
            }
        });
        let (host, _) = attach_host("turns-blocking", &bus);
        let (cmd_tx, _host_loop) = start_host(&host, node_id(1));
        connect(&cmd_tx, (0, 3)).await.result.unwrap();
        assert_eq!(answered(&cmd_tx, &REQUESTS).await, [5, 3, 4, 2]);
        assert_eq!(host.stats(), CanStats::default(), "nothing dropped");
    };
    tokio::task::LocalSet::new().run_until(test).await;
}
