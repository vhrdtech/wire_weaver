//! The identifier layout of the bus link's design on the simulated bus: priority 28-26, channel 25-24, bit 23 set,
//! message kind 22-21, packed 20, destination 19-13, source 12-6 and a transfer count 5-0. The simulator itself
//! knows nothing of it.

use std::collections::HashMap;

use ww_can_sim::{Bus, Fault, Filter, Frame, Id, Node, NodeConfig, TxOrder};
use ww_framer::framed::U2Head;
use ww_framer::prefix::NopPrefix;
use ww_framer::traits::{NopChecksum, NopTail};
use ww_framer::{FramedRx, Tx};

use crate::{classic_bus, extended, observer};

const ALL: u8 = 0x7f;
const LEGS: u8 = 0x60;
const DESTINATION_MASK: u32 = 0x7f << 13;
const COUNT_MASK: u8 = 0x3f;

#[derive(Copy, Clone)]
struct Address {
    priority: u8,
    destination: u8,
    source: u8,
}

impl Address {
    fn id(self, count: u8) -> Id {
        extended(
            u32::from(self.priority) << 26
                | 1 << 23
                | u32::from(self.destination) << 13
                | u32::from(self.source) << 6
                | u32::from(count & COUNT_MASK),
        )
    }

    fn frame(self, count: u8, data: &[u8]) -> Frame {
        Frame::classic(self.id(count), data).expect("at most 8 bytes")
    }
}

fn source(id: Id) -> u8 {
    (id.raw() >> 6 & 0x7f) as u8
}

fn count(id: Id) -> u8 {
    id.raw() as u8 & COUNT_MASK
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
        priority: 7,
        destination: 2,
        source: 1,
    };
    for n in 0..3 {
        bulk.try_send(bulk_address.frame(n, &[n; 8])).unwrap();
    }
    observer.recv().await;
    let freeze = Address {
        priority: 0,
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
            priority: 4,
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
        let last = self.last.insert(source(id), count(id));
        if last == Some(count(id)) {
            self.duplicates += 1;
            return false;
        }
        if last.is_some_and(|last| (last + 1) & COUNT_MASK != count(id)) {
            self.gaps += 1;
        }
        true
    }
}

/// `message` split into frames of 8 bytes
fn split(address: Address, message: &[u8]) -> Vec<Frame> {
    let mut buf = [0; 8];
    let mut tx = Tx::<U2Head, NopChecksum, NopTail>::new(&mut buf);
    let mut frames = Vec::new();
    loop {
        let done = tx.write(0, message).expect("the message can be split");
        let len = tx.flush();
        frames.push(address.frame(frames.len() as u8, &tx.buf()[..len]));
        if done {
            return frames;
        }
    }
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
            priority: 4,
            destination: 63,
            source: node,
        };
        tokio::spawn(async move {
            for frame in split(address, &vec![node; len]) {
                sender.send(frame).await.expect("a classic frame");
            }
            sender.flush().await;
        });
    }
    tokio::task::yield_now().await;
    bus.wait_idle().await;

    let mut buf = [0; 4096];
    let mut rx =
        FramedRx::<U2Head, NopChecksum, NopTail, NopPrefix, u8, 4>::with_slots(&mut buf, 1000);
    let mut counts = Counts::default();
    let mut messages = Vec::new();
    while let Some(received) = host.try_recv() {
        let id = received.frame.id();
        if !counts.check(id) {
            continue;
        }
        rx.stage_keyed(source(id), received.frame.data())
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
    let expected: Vec<_> = (1..=3).map(|node| (node, vec![node; 100])).collect();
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
            .all(|(node, message)| *message == [*node; 100])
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
