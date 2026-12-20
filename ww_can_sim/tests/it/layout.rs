//! The bus link on the simulated bus: `ww_link::CanId` (priority 28-26, channel 25-24, bit 23 set, message kind
//! 22-21, packed 20, destination 19-13, source 12-6 and a transfer count 5-0) and `ww_link::CanFraming`, whose head
//! travels in the identifier. The simulator itself knows nothing of either.

use std::collections::HashMap;

use ww_can_sim::{Bus, Fault, Filter, Frame, Id, Node, NodeConfig, TxOrder};
use ww_framer::can::CanHeadBits;
use ww_link::can::{ALL, CLASSIC_FRAME_LEN, FIRST_GROUP};
use ww_link::{CanFraming, CanId, FramingRx, FramingTx, Priority};

use crate::{classic_bus, extended, observer};

const LEGS: u8 = FIRST_GROUP;
const DESTINATION_MASK: u32 = 0x7f << 13;
const COUNT_MASK: u8 = 0x3f;

#[derive(Copy, Clone)]
struct Address {
    priority: Priority,
    destination: u8,
    source: u8,
}

impl Address {
    fn id(self, head: CanHeadBits, count: u8) -> Id {
        let id = CanId {
            priority: self.priority,
            head,
            packed: false,
            destination: self.destination,
            source: self.source,
            count: count & COUNT_MASK,
        };
        extended(id.to_raw())
    }

    /// A frame of a whole message of user kind 0
    fn frame(self, count: u8, data: &[u8]) -> Frame {
        Frame::classic(self.id(CanHeadBits::default(), count), data).expect("at most 8 bytes")
    }
}

fn can_id(id: Id) -> CanId {
    CanId::from_raw(id.raw()).expect("bit 23 is set")
}

fn source(id: Id) -> u8 {
    can_id(id).source
}

fn to(destination: u8) -> Filter {
    Filter::new(extended(u32::from(destination) << 13), DESTINATION_MASK)
}

/// A node that takes frames for itself, its group and everyone
fn member(bus: &Bus, node: u8, group: u8) -> Node {
    bus.attach(NodeConfig {
        rx_fifo_len: 1000,
        filters: vec![to(node), to(group), to(ALL)],
        ..NodeConfig::default()
    })
}

#[tokio::test(start_paused = true)]
async fn a_freeze_overtakes_bulk_traffic() {
    let bus = classic_bus();
    let (bulk, urgent) = (observer(&bus), observer(&bus));
    let observer = observer(&bus);
    let bulk_address = Address {
        priority: Priority::LOWEST,
        destination: 2,
        source: 1,
    };
    for n in 0..3 {
        bulk.try_send(bulk_address.frame(n, &[n; 8])).unwrap();
    }
    observer.recv().await;
    let freeze = Address {
        priority: Priority::HIGHEST,
        destination: ALL,
        source: 63,
    };
    urgent.try_send(freeze.frame(0, &[0xff])).unwrap();
    assert_eq!(source(observer.recv().await.frame.id()), 63);
    assert_eq!(source(observer.recv().await.frame.id()), 1);
}

#[tokio::test(start_paused = true)]
async fn filters_on_the_destination_pick_node_group_and_all() {
    let bus = classic_bus();
    let host = observer(&bus);
    let (one, two) = (member(&bus, 1, LEGS), member(&bus, 2, LEGS + 1));
    for (n, destination) in [1, 2, LEGS, ALL, 3].into_iter().enumerate() {
        let address = Address {
            priority: Priority::URGENT,
            destination,
            source: 63,
        };
        host.send(address.frame(n as u8, &[destination]))
            .await
            .unwrap();
    }
    bus.wait_idle().await;
    assert_eq!(crate::payloads(&one), [[1], [LEGS], [ALL]]);
    assert_eq!(crate::payloads(&two), [[2], [ALL]]);
}

/// A bus link's receive side in small: frames by source, duplicates caught by the count
#[derive(Default)]
struct Counts {
    last: HashMap<u8, u8>,
    duplicates: usize,
    gaps: usize,
}

impl Counts {
    /// Whether the frame is a new one.
    fn check(&mut self, id: Id) -> bool {
        let CanId { source, count, .. } = can_id(id);
        let last = self.last.insert(source, count);
        if last == Some(count) {
            self.duplicates += 1;
            return false;
        }
        if last.is_some_and(|last| (last + 1) & COUNT_MASK != count) {
            self.gaps += 1;
        }
        true
    }
}

/// `message` split into classic frames, each with its head in the identifier
fn split(address: Address, message: &[u8]) -> Vec<Frame> {
    let mut buf = [0; CLASSIC_FRAME_LEN];
    let mut tx = FramingTx::<CanFraming>::new(&mut buf);
    let mut frames = Vec::new();
    loop {
        let done = tx.write(0, message).expect("the message can be split");
        let (len, head) = tx.flush_frame().expect("a piece is staged");
        let id = address.id(head, frames.len() as u8);
        frames.push(Frame::classic(id, &tx.buf()[..len]).expect("at most 8 bytes"));
        if done {
            return frames;
        }
    }
}

/// The message of `node`: its bytes differ, so that the CRC-16 of a split message catches frames out of order
fn message_of(node: u8, len: usize) -> Vec<u8> {
    (0..len).map(|n| (n as u8).wrapping_add(node)).collect()
}

/// The messages `host` gets from nodes that each send one of `len` bytes at the same time, with what their counts
/// showed
async fn exchange(bus: &Bus, tx_order: TxOrder, len: usize) -> (Vec<(u8, Vec<u8>)>, Counts) {
    let host = observer(bus);
    for node in 1..=3 {
        let sender = bus.attach(NodeConfig {
            tx_order,
            ..NodeConfig::default()
        });
        let address = Address {
            priority: Priority::URGENT,
            destination: 63,
            source: node,
        };
        tokio::spawn(async move {
            for frame in split(address, &message_of(node, len)) {
                sender.send(frame).await.expect("a classic frame");
            }
            sender.flush().await;
        });
    }
    tokio::task::yield_now().await;
    bus.wait_idle().await;

    let mut buf = [0; 4096];
    let mut rx = FramingRx::<CanFraming, u8, 4>::with_slots(&mut buf, 1000);
    let mut counts = Counts::default();
    let mut messages = Vec::new();
    while let Some(received) = host.try_recv() {
        let id = received.frame.id();
        if !counts.check(id) {
            continue;
        }
        let CanId { source, head, .. } = can_id(id);
        rx.stage_with(source, head, received.frame.data())
            .expect("the frame fits");
        loop {
            rx.reassemble();
            let Some((key, _, message)) = rx.keyed_message() else {
                break;
            };
            messages.push((key, message.to_vec()));
        }
    }
    (messages, counts)
}

#[tokio::test(start_paused = true)]
async fn split_messages_of_several_senders_come_together() {
    let bus = classic_bus();
    let (messages, counts) = exchange(&bus, TxOrder::Request, 100).await;
    let expected: Vec<_> = (1..=3).map(|node| (node, message_of(node, 100))).collect();
    assert_eq!(messages, expected);
    assert_eq!((counts.duplicates, counts.gaps), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn the_count_catches_double_reception() {
    let bus = classic_bus();
    bus.set_faults(|attempt| {
        let repeats = attempt.number % 5 == 0 && attempt.retries == 0;
        repeats.then_some(Fault::LastEofBit { missed_by: vec![] })
    });
    let (messages, counts) = exchange(&bus, TxOrder::Request, 100).await;
    assert_eq!(messages.len(), 3);
    assert!(
        messages
            .iter()
            .all(|(node, message)| *message == message_of(*node, 100))
    );
    assert!(counts.duplicates > 5, "{}", counts.duplicates);
    assert_eq!(counts.gaps, 0);
}

#[tokio::test(start_paused = true)]
async fn priority_order_breaks_a_message_where_the_count_wraps() {
    // the count is in the identifier, so frames of one message go out in order until it starts over at 0: that frame
    // has the lowest identifier and overtakes those before it
    let short = exchange(&classic_bus(), TxOrder::Priority, 100).await;
    assert_eq!((short.0.len(), short.1.gaps), (3, 0));
    let long = exchange(&classic_bus(), TxOrder::Priority, 600).await;
    assert!(long.1.gaps > 0);
    assert_eq!(long.0.len(), 0);
    let in_order = exchange(&classic_bus(), TxOrder::Request, 600).await;
    assert_eq!((in_order.0.len(), in_order.1.gaps), (3, 0));
}
