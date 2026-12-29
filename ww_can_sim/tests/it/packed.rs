//! The bus link on a simulated CAN FD bus: `ww_link::CanFdFraming` keeps its heads in band and packs several
//! messages into a frame with the identifier's packed bit set, zero bytes padding it to the length of its DLC
//! (TR-34). Senders and the host use `ww_link`'s transmitter and receiver as a node does.

use std::time::Duration;

use ww_can_sim::{BitRate, Bus, BusConfig, Fault, Frame, Node, NodeConfig, TxOrder};
use ww_framer::can::CanHeadBits;
use ww_framer::traits::MessageKind;
use ww_link::can::{
    CanNodeId, CanReceiver, CanSender, CanStats, CanTransmitter, FD_FRAME_LEN, Heard,
};
use ww_link::{CanFdFraming, CanFraming, CanId, FramingRx, FramingTx, OutOfBand, Priority};

use crate::{extended, observer};

const HOST: u8 = 63;

fn fd_bus() -> Bus {
    Bus::new(BusConfig::fd(BitRate::M1, BitRate::M8))
}

fn node_id(id: u8) -> CanNodeId {
    CanNodeId::new(id).expect("a node id")
}

/// The frames of `messages` (priority, kind, bytes) from `source` to the host, on CAN FD with the data rate
fn fd_frames(source: u8, messages: &[(Priority, u8, Vec<u8>)]) -> Vec<Frame> {
    let mut transmitter = CanTransmitter::<CanFdFraming>::new(node_id(source));
    let mut buf = [0; FD_FRAME_LEN];
    let mut tx = FramingTx::<CanFdFraming>::new(&mut buf);
    let mut frames = Vec::new();
    let mut flush = |tx: &mut FramingTx<CanFdFraming>, priority| {
        if let Some((len, ())) = tx.flush_frame() {
            let data = &tx.buf()[..len];
            let head = <CanFdFraming as ww_link::CanForm>::id_head(data, ());
            let id = transmitter.next_id(HOST, head, priority);
            frames.push(Frame::fd(extended(id.to_raw()), data, true).expect("a DLC length"));
        }
    };
    let mut current = None;
    for (priority, kind, message) in messages {
        // a frame carries one priority
        if current.is_some_and(|p| p != *priority) {
            flush(&mut tx, current.expect("checked"));
        }
        current = Some(*priority);
        while !tx.write(*kind, message).expect("the message can be split") {
            flush(&mut tx, *priority);
        }
    }
    if let Some(priority) = current {
        flush(&mut tx, priority);
    }
    frames
}

/// The message of `node`: its bytes differ, so that the CRC-16 of a split message catches frames out of order
fn message_of(node: u8, len: usize) -> Vec<u8> {
    (0..len).map(|n| (n as u8).wrapping_add(node)).collect()
}

/// What the host's bus link makes of the frames waiting in `host`: messages (source, kind, bytes) and its stats
fn receive(host: &Node) -> (Vec<(u8, u8, Vec<u8>)>, CanStats) {
    let mut receiver = CanReceiver::<64, 8, CanFdFraming>::new(node_id(HOST));
    let mut buf = [0; 4096];
    let mut rx = FramingRx::<CanFdFraming, CanSender, 4>::with_slots(&mut buf, 1000);
    let mut messages = Vec::new();
    while let Some(received) = host.try_recv() {
        let frame = received.frame;
        let id = frame.id();
        let Some(delivery) = receiver.receive(
            id.raw(),
            id.is_extended(),
            frame.data().len(),
            Heard::Unknown,
        ) else {
            continue;
        };
        if delivery.gap {
            rx.abort(delivery.sender);
        }
        let out_of_band: OutOfBand<CanFdFraming> = ();
        rx.stage_with(delivery.sender, out_of_band, frame.data())
            .expect("the frame fits");
        loop {
            rx.reassemble();
            let Some((sender, kind, message)) = rx.keyed_message() else {
                break;
            };
            messages.push((sender.source.get(), kind, message.to_vec()));
        }
    }
    (messages, receiver.stats())
}

#[tokio::test(start_paused = true)]
async fn small_messages_share_a_can_fd_frame() {
    // user kinds 0..=2 take a 1-byte head
    let messages: Vec<_> = (0..4u8)
        .map(|n| (Priority::NORMAL, n % 3, message_of(n, 3 + usize::from(n))))
        .collect();
    let frames = fd_frames(1, &messages);
    // 1 + 3, 1 + 4, 1 + 5 and 1 + 6 bytes, padded from 22 to 24
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].data().len(), 24);
    assert_eq!(frames[0].data()[22..], [0, 0]);
    let id = CanId::from_raw(frames[0].id().raw()).expect("bit 23 is set");
    assert!(id.packed);
    assert_eq!(id.head.kind, MessageKind::Full);

    let bus = fd_bus();
    let (sender, host) = (observer(&bus), observer(&bus));
    sender.send(frames[0]).await.expect("an FD frame");
    bus.wait_idle().await;
    let (got, stats) = receive(&host);
    let expected: Vec<_> = messages.into_iter().map(|(_, k, m)| (1, k, m)).collect();
    assert_eq!(got, expected);
    assert_eq!(stats, CanStats::default());
}

/// How long `frames` take on `bus`, sent back to back by one node to another
async fn bus_time(bus: Bus, frames: Vec<Frame>) -> Duration {
    let (sender, _acks) = (observer(&bus), observer(&bus));
    let start = bus.now();
    for frame in frames {
        sender.send(frame).await.expect("a frame the bus carries");
    }
    sender.flush().await;
    bus.wait_idle().await;
    bus.now() - start
}

#[tokio::test(start_paused = true)]
async fn packed_frames_take_a_fraction_of_the_bus_time_of_classic_ones() {
    let messages: Vec<_> = (0..8u8)
        .map(|n| (Priority::NORMAL, n % 3, message_of(n, 4)))
        .collect();
    let packed = fd_frames(1, &messages);
    assert_eq!(packed.len(), 1);
    let mut classic = Vec::new();
    let mut transmitter = CanTransmitter::<CanFraming>::new(node_id(1));
    for (priority, kind, message) in &messages {
        let mut buf = [0; 8];
        let mut tx = FramingTx::<CanFraming>::new(&mut buf);
        assert!(tx.write(*kind, message).expect("fits a frame"));
        let (len, head) = tx.flush_frame().expect("a piece is staged");
        let id = transmitter.next_id(HOST, head, *priority);
        classic.push(
            Frame::classic(extended(id.to_raw()), &tx.buf()[..len]).expect("at most 8 bytes"),
        );
    }
    let fd = bus_time(fd_bus(), packed).await;
    let classic = bus_time(fd_bus(), classic).await;
    // one frame with its payload at 8 Mbit/s against eight at 1 Mbit/s: 109 µs against 846 µs
    assert!(fd * 7 < classic, "{fd:?} against {classic:?}");
}

/// The messages the host gets from nodes 1..=3, sending at once: each a split message of `len` bytes, then three
/// small ones that share a frame with its end
async fn exchange(bus: &Bus, len: usize) -> (Vec<(u8, u8, Vec<u8>)>, CanStats) {
    let host = observer(bus);
    for node in 1..=3 {
        let sender = bus.attach(NodeConfig {
            tx_order: TxOrder::Request,
            ..NodeConfig::default()
        });
        let mut messages = vec![(Priority::NORMAL, 0, message_of(node, len))];
        messages.extend((1..=3).map(|kind| (Priority::NORMAL, kind, message_of(node + kind, 5))));
        let frames = fd_frames(node, &messages);
        tokio::spawn(async move {
            for frame in frames {
                sender.send(frame).await.expect("an FD frame");
            }
            sender.flush().await;
        });
    }
    tokio::task::yield_now().await;
    bus.wait_idle().await;
    receive(&host)
}

fn expected(len: usize) -> Vec<(u8, u8, Vec<u8>)> {
    let mut expected: Vec<_> = (1..=3)
        .flat_map(|node| {
            let mut messages = vec![(node, 0, message_of(node, len))];
            messages.extend((1..=3).map(|kind| (node, kind, message_of(node + kind, 5))));
            messages
        })
        .collect();
    expected.sort();
    expected
}

#[tokio::test(start_paused = true)]
async fn split_and_packed_messages_of_several_senders_come_together() {
    let (mut messages, stats) = exchange(&fd_bus(), 300).await;
    messages.sort();
    assert_eq!(messages, expected(300));
    assert_eq!(stats, CanStats::default());
}

#[tokio::test(start_paused = true)]
async fn the_count_catches_double_reception_of_packed_frames() {
    let bus = fd_bus();
    bus.set_faults(|attempt| {
        let repeats = attempt.number % 3 == 0 && attempt.retries == 0;
        repeats.then_some(Fault::LastEofBit { missed_by: vec![] })
    });
    let (mut messages, stats) = exchange(&bus, 300).await;
    messages.sort();
    assert_eq!(messages, expected(300));
    assert!(stats.duplicates > 2, "{stats:?}");
    assert_eq!(stats.gaps, 0);
}

#[tokio::test(start_paused = true)]
async fn a_can_fd_host_drops_classic_frames_of_the_bus_link() {
    let bus = fd_bus();
    let (sender, host) = (observer(&bus), observer(&bus));
    let classic = CanId {
        priority: Priority::NORMAL,
        head: CanHeadBits::default(),
        packed: false,
        destination: HOST,
        source: 2,
        count: 0,
    };
    let classic = Frame::classic(extended(classic.to_raw()), &[0x01, 7]).expect("at most 8 bytes");
    sender.send(classic).await.expect("a classic frame");
    for frame in fd_frames(1, &[(Priority::NORMAL, 0, vec![7])]) {
        sender.send(frame).await.expect("an FD frame");
    }
    bus.wait_idle().await;
    let (messages, stats) = receive(&host);
    assert_eq!(messages, [(1, 0, vec![7])]);
    assert_eq!(
        stats,
        CanStats {
            foreign: 1,
            ..CanStats::default()
        }
    );
}
