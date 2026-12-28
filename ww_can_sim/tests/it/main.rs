//! The simulated bus against what ISO 11898-1 and the bxCAN reference manual (RM0008) say real ones do, always on
//! tokio's paused clock.

mod book;
mod bus_off;
mod faults;
mod layout;
mod mailboxes;
mod packed;
mod power;
mod sleep;
mod stamps;
mod traffic;

use ww_can_sim::{BitRate, Bus, BusConfig, Event, Frame, Id, Node, NodeConfig, NodeKey};

fn classic_bus() -> Bus {
    Bus::new(BusConfig::classic(BitRate::M1))
}

fn standard(raw: u16) -> Id {
    Id::standard(raw).expect("fits 11 bits")
}

fn extended(raw: u32) -> Id {
    Id::extended(raw).expect("fits 29 bits")
}

/// A classic frame with a standard identifier
fn frame(id: u16, data: &[u8]) -> Frame {
    Frame::classic(standard(id), data).expect("at most 8 bytes")
}

fn attach(bus: &Bus) -> Node {
    bus.attach(NodeConfig::default())
}

/// A node that keeps everything the test sends
fn observer(bus: &Bus) -> Node {
    bus.attach(NodeConfig {
        rx_fifo_len: 1000,
        ..NodeConfig::default()
    })
}

/// The payloads waiting in the RX FIFO
fn payloads(node: &Node) -> Vec<Vec<u8>> {
    std::iter::from_fn(|| node.try_recv())
        .map(|received| received.frame.data().to_vec())
        .collect()
}

/// The frames that got through, as sender and first data byte
fn sent(bus: &Bus) -> Vec<(NodeKey, u8)> {
    let frames = bus.log().into_iter().filter_map(|entry| match entry.event {
        Event::Frame { frame, sender, .. } => Some((sender, frame.data()[0])),
        _ => None,
    });
    frames.collect()
}

fn errors(bus: &Bus) -> usize {
    let is_error = |event: &Event| matches!(event, Event::Error { .. });
    bus.log().iter().filter(|e| is_error(&e.event)).count()
}
