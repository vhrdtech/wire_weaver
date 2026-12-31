//! A CAN medium's sink and source: each frame's head bits and priority go beside its bytes, as in a CAN identifier
//! (TR-27).

extern crate std;
use std::collections::VecDeque;
use std::rc::Rc;
use std::vec;
use std::vec::Vec;

use core::cell::RefCell;

use wire_weaver::Priority;
use ww_framer::can::CanHeadBits;
use ww_framer::traits::MessageKind;
#[cfg(feature = "chorus")]
use ww_link::CanForm;
use ww_link::can::{ALL, CLASSIC_FRAME_LEN, FD_FRAME_LEN};
use ww_link::{CanFdFraming, CanFraming, CanId};

use crate::Instant;
use crate::blocking;
use crate::can::{BlockingCanTx, CanRx, CanRxFrame, CanSink, CanSource, CanTx, instant_of};
use crate::transport::{
    FrameMeta, FramedRx, FramedTx, MessageRx, MessageTx, PacketSink, PacketSource, ReceivedFrame,
};
use ww_link::can::{AnonymousId, CanNodeId, CanStats, SourceId};

type Bus = Rc<RefCell<VecDeque<(FrameMeta<CanHeadBits>, Vec<u8>)>>>;

/// Writes each frame with its metadata, as a CAN driver puts it in the identifier.
struct Sink(Bus);

impl PacketSink for Sink {
    type Error = ();
    type Framing = CanFraming;
    type Key = ();
    const USES_PRIORITY: bool = true;

    fn switch_to(&mut self, _to: ()) {}

    async fn write_packet(&mut self, _packet: &[u8]) -> Result<(), ()> {
        panic!("a CAN frame is written with its identifier, through write_frame");
    }

    async fn write_frame(&mut self, frame: &[u8], meta: FrameMeta<CanHeadBits>) -> Result<(), ()> {
        self.0.borrow_mut().push_back((meta, frame.to_vec()));
        Ok(())
    }
}

/// Reads each frame with the head bits of its identifier.
struct Source(Bus);

impl PacketSource for Source {
    type Error = ();
    type Framing = CanFraming;
    type Key = ();

    fn max_packet_len(&self) -> usize {
        CLASSIC_FRAME_LEN
    }

    async fn read_packet(&mut self, _buf: &mut [u8]) -> Result<(usize, ()), ()> {
        panic!("a CAN frame is read with its identifier, through read_frame");
    }

    async fn read_frame(&mut self, buf: &mut [u8]) -> Result<ReceivedFrame<(), CanHeadBits>, ()> {
        let (meta, frame) = self.0.borrow_mut().pop_front().ok_or(())?;
        buf[..frame.len()].copy_from_slice(&frame);
        Ok(ReceivedFrame {
            len: frame.len(),
            key: (),
            out_of_band: meta.out_of_band,
            gap: false,
        })
    }

    async fn wait_connected(&mut self) {}
}

fn block<T>(f: impl Future<Output = T>) -> T {
    embassy_futures::block_on(f)
}

fn meta(kind: MessageKind, channel: u8, priority: Priority) -> FrameMeta<CanHeadBits> {
    FrameMeta {
        out_of_band: CanHeadBits { kind, channel },
        priority,
    }
}

#[test]
fn frames_carry_their_head_bits_and_priority() {
    let bus = Bus::default();
    let mut frame_buf = [0u8; CLASSIC_FRAME_LEN];
    let mut tx = FramedTx::new(Sink(bus.clone()), &mut frame_buf);
    let split: Vec<u8> = (1..=10).collect();
    block(tx.write_message(0, Priority::NORMAL, &[1, 2, 3])).unwrap();
    block(tx.write_message(0, Priority::URGENT, &split)).unwrap();
    block(tx.write_message(4, ww_link::CONTROL_PRIORITY, &[])).unwrap();
    block(tx.flush()).unwrap();

    let sent: Vec<_> = bus.borrow().iter().cloned().collect();
    assert_eq!(
        sent,
        [
            (meta(MessageKind::Full, 0, Priority::NORMAL), vec![1, 2, 3]),
            // the total length, big-endian, then 6 bytes
            (
                meta(MessageKind::Start, 0, Priority::URGENT),
                vec![0, 10, 1, 2, 3, 4, 5, 6]
            ),
            // 4 bytes and the CRC-16/USB of the whole message, little-endian
            (
                meta(MessageKind::End, 0, Priority::URGENT),
                vec![7, 8, 9, 10, 0x4C, 0x3C]
            ),
            // user kind 4 is past the 3 channels: it takes the first byte
            (
                meta(MessageKind::Full, CanHeadBits::EXTENDED, Priority::URGENT),
                vec![4]
            ),
        ]
    );
    let id = CanId {
        priority: sent[1].0.priority,
        head: sent[1].0.out_of_band,
        packed: false,
        destination: ALL,
        source: 0x01,
        count: 0,
    };
    // priority 7 - 4, channel 0, bit 23, Start
    assert_eq!(id.to_raw() >> 21, 3 << 5 | 1 << 2 | 1);

    let mut assembly_buf = [0u8; 64];
    let mut rx = FramedRx::new(Source(bus), &mut assembly_buf);
    let mut got = vec![];
    while block(rx.wait_message()).is_ok() {
        let (_, kind, message) = rx.message().unwrap();
        got.push((kind, message.to_vec()));
        rx.consume();
    }
    assert_eq!(got, [(0, vec![1, 2, 3]), (0, split), (4, vec![])]);
}

#[test]
fn a_frame_holds_one_priority() {
    let bus = Bus::default();
    let mut frame_buf = [0u8; CLASSIC_FRAME_LEN];
    let mut tx = FramedTx::new(Sink(bus.clone()), &mut frame_buf);
    block(tx.write_message(1, Priority::LOWEST, &[1])).unwrap();
    // the frame holding the first message goes out with its own priority, before the next is written
    block(tx.write_message(1, Priority::HIGHEST, &[2])).unwrap();
    assert_eq!(
        bus.borrow()
            .iter()
            .map(|(m, _)| m.priority)
            .collect::<Vec<_>>(),
        [Priority::LOWEST]
    );
    block(tx.flush()).unwrap();
    assert_eq!(
        bus.borrow()
            .iter()
            .map(|(m, _)| m.priority)
            .collect::<Vec<_>>(),
        [Priority::LOWEST, Priority::HIGHEST]
    );
}

/// Frames on the wire with their raw identifier: (id, extended, data).
type Wire = Rc<RefCell<VecDeque<(u32, bool, Vec<u8>)>>>;

/// A CAN driver over [Wire]: sends append, receives pop; `overflows` is what the controller reports lost.
#[derive(Clone, Default)]
struct Driver {
    wire: Wire,
    overflows: Rc<RefCell<u32>>,
}

impl CanTx for Driver {
    type Error = ();

    async fn send(&mut self, id: u32, data: &[u8], _mark: Option<u8>) -> Result<(), ()> {
        self.wire.borrow_mut().push_back((id, true, data.to_vec()));
        Ok(())
    }
}

impl BlockingCanTx for Driver {
    type Error = ();

    fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), ()> {
        block(CanTx::send(self, id, data, mark))
    }
}

impl crate::blocking::LimitWait for Driver {
    /// Nothing to limit: a frame is copied to memory.
    fn limit_wait(&mut self, _until: Option<crate::Instant>) {}

    fn now(&self) -> Option<crate::Instant> {
        None
    }
}

impl CanRx for Driver {
    type Error = ();

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, ()> {
        let (id, extended, data) = self.wire.borrow_mut().pop_front().ok_or(())?;
        buf[..data.len()].copy_from_slice(&data);
        Ok(CanRxFrame {
            id,
            extended,
            len: data.len(),
            stamp: None,
        })
    }

    fn take_rx_overflows(&mut self) -> u32 {
        core::mem::take(&mut *self.overflows.borrow_mut())
    }
}

fn node(id: u8) -> CanNodeId {
    CanNodeId::new(id).unwrap()
}

fn sender(id: u8) -> SourceId {
    node(id).into()
}

/// Every message `rx` reassembles until the wire is empty: (session, kind, bytes).
fn drain(rx: &mut impl MessageRx<Key = SourceId>) -> Vec<(SourceId, u8, Vec<u8>)> {
    let mut got = vec![];
    while block(rx.wait_message()).is_ok() {
        let (from, kind, message) = rx.message().unwrap();
        got.push((from, kind, message.to_vec()));
        rx.consume();
    }
    got
}

/// Messages of `len` bytes from host `from` to node 5, its frames on `wire`.
fn send_from(wire: &Wire, from: u8, messages: &[(Priority, usize)]) {
    let driver = Driver {
        wire: wire.clone(),
        ..Driver::default()
    };
    let mut frame_buf = [0u8; CLASSIC_FRAME_LEN];
    let mut sink = CanSink::<_, CanFraming>::new(driver, node(from));
    sink.switch_to(sender(5));
    let mut tx = FramedTx::new(sink, &mut frame_buf);
    for &(priority, len) in messages {
        let message: Vec<u8> = (0..len as u8).collect();
        block(tx.write_message(0, priority, &message)).unwrap();
    }
    block(tx.flush()).unwrap();
}

fn node_5_sink(wire: &Wire) -> CanSink<Driver, CanFraming> {
    let driver = Driver {
        wire: wire.clone(),
        ..Driver::default()
    };
    CanSink::new(driver, node(5))
}

fn node_5(wire: &Wire) -> (Driver, CanSource<Driver, 64, 3>) {
    let driver = Driver {
        wire: wire.clone(),
        ..Driver::default()
    };
    (driver.clone(), CanSource::new(driver, node(5)))
}

#[test]
fn a_blocking_sink_writes_the_same_identifiers() {
    let frames = [
        (meta(MessageKind::Start, 0, Priority::URGENT), [1, 2, 3]),
        (meta(MessageKind::End, 0, Priority::URGENT), [4, 5, 6]),
        (meta(MessageKind::Full, 1, Priority::NORMAL), [7, 8, 9]),
    ];
    let (wire, wire_blocking) = (Wire::default(), Wire::default());
    let mut sink = node_5_sink(&wire);
    sink.switch_to(sender(0x30));
    let mut sink_blocking = node_5_sink(&wire_blocking);
    blocking::SwitchTo::switch_to(&mut sink_blocking, sender(0x30));
    for (meta, data) in &frames {
        block(sink.write_frame(data, *meta)).unwrap();
        blocking::PacketSink::write_frame(&mut sink_blocking, data, *meta).unwrap();
    }
    assert_eq!(wire.borrow().len(), frames.len());
    assert_eq!(*wire.borrow(), *wire_blocking.borrow());
}

#[test]
fn hosts_are_sessions_and_their_frames_interleave() {
    let wire = Wire::default();
    send_from(&wire, 0x3F, &[(Priority::NORMAL, 20)]);
    send_from(&wire, 0x10, &[(Priority::NORMAL, 15)]);
    // frame by frame, the two split messages interleave on the bus
    let mut frames: Vec<_> = wire.borrow_mut().drain(..).collect();
    let second = frames.split_off(3);
    for (a, b) in frames.into_iter().zip(second) {
        wire.borrow_mut().extend([a, b]);
    }
    let (_, source) = node_5(&wire);
    let mut assembly_buf = [0u8; 3 * 32 + CLASSIC_FRAME_LEN];
    let mut rx: FramedRx<_, _, crate::transport::RxFramer<CanFraming, ww_link::can::CanSender, 3>> =
        FramedRx::with_slots(source, &mut assembly_buf, 32);
    let got = drain(&mut rx);
    assert_eq!(
        got,
        [
            (sender(0x3F), 0, (0..20).collect()),
            (sender(0x10), 0, (0..15).collect()),
        ]
    );
    assert_eq!(rx.source_mut().stats(), CanStats::default());
}

/// Node 5 with 3 slots of 32 bytes, 64 sources and 3 priority classes.
type NodeRx<'a> = FramedRx<
    'a,
    CanSource<Driver, 64, 3>,
    ww_tap::NoTap,
    crate::transport::RxFramer<'a, CanFraming, ww_link::can::CanSender, 3>,
>;

fn node_rx<'a>(wire: &Wire, buf: &'a mut [u8; 3 * 32 + CLASSIC_FRAME_LEN]) -> (Driver, NodeRx<'a>) {
    let (driver, source) = node_5(wire);
    (driver, FramedRx::with_slots(source, buf, 32))
}

#[test]
fn a_repeated_frame_is_dropped() {
    let wire = Wire::default();
    send_from(
        &wire,
        0x3F,
        &[(Priority::NORMAL, 20), (Priority::NORMAL, 3)],
    );
    // CAN's double reception: the second frame comes again
    let again = wire.borrow()[1].clone();
    wire.borrow_mut().insert(2, again);
    let mut buf = [0u8; 3 * 32 + CLASSIC_FRAME_LEN];
    let (_, mut rx) = node_rx(&wire, &mut buf);
    assert_eq!(
        drain(&mut rx),
        [
            (sender(0x3F), 0, (0..20).collect()),
            (sender(0x3F), 0, (0..3).collect())
        ]
    );
    assert_eq!(rx.source_mut().stats().duplicates, 1);
}

#[test]
fn a_lost_frame_drops_its_message_only() {
    let wire = Wire::default();
    send_from(
        &wire,
        0x3F,
        &[(Priority::NORMAL, 30), (Priority::NORMAL, 20)],
    );
    // the controller lost the first message's second frame: the counts go 0, 2
    wire.borrow_mut().remove(1);
    let mut buf = [0u8; 3 * 32 + CLASSIC_FRAME_LEN];
    let (driver, mut rx) = node_rx(&wire, &mut buf);
    *driver.overflows.borrow_mut() = 1;
    assert_eq!(drain(&mut rx), [(sender(0x3F), 0, (0..20).collect())]);
    assert_eq!(rx.slot_stats().aborted, 1);
    let stats = rx.source_mut().stats();
    assert_eq!((stats.rx_lost, stats.gaps), (1, 1));
}

#[test]
fn frames_of_others_are_dropped() {
    let wire = Wire::default();
    send_from(&wire, 0x3F, &[(Priority::NORMAL, 3), (Priority::NORMAL, 4)]);
    let ours = wire.borrow()[0].clone();
    let with_id = |id: u32, extended: bool| (id, extended, ours.2.clone());
    let to_6 = ours.0 & !(0x7F << 13) | 6 << 13;
    let from_5 = ours.0 & !(0x7F << 6) | 5 << 6;
    let others = [
        // Cyphal: bit 23 clear
        with_id(ours.0 & !(1 << 23), true),
        with_id(0x123, false),
        with_id(to_6, true),
        with_id(from_5, true),
    ];
    for (at, frame) in others.into_iter().enumerate() {
        wire.borrow_mut().insert(1 + at, frame);
    }
    let mut buf = [0u8; 3 * 32 + CLASSIC_FRAME_LEN];
    let (_, mut rx) = node_rx(&wire, &mut buf);
    assert_eq!(
        drain(&mut rx),
        [
            (sender(0x3F), 0, (0..3).collect()),
            (sender(0x3F), 0, (0..4).collect())
        ]
    );
    let stats = rx.source_mut().stats();
    assert_eq!(
        stats,
        CanStats {
            foreign: 2,
            not_for_us: 2,
            own_source: 1,
            ..CanStats::default()
        }
    );
}

/// Messages (priority, kind, length) from host `from` to node 5 on CAN FD, their frames on `wire`.
fn send_fd_from(wire: &Wire, from: u8, messages: &[(Priority, u8, usize)]) {
    let driver = Driver {
        wire: wire.clone(),
        ..Driver::default()
    };
    let mut frame_buf = [0u8; FD_FRAME_LEN];
    let mut sink = CanSink::<_, CanFdFraming>::new(driver, node(from));
    sink.switch_to(sender(5));
    let mut tx = FramedTx::new(sink, &mut frame_buf);
    for &(priority, kind, len) in messages {
        let message: Vec<u8> = (0..len as u8).collect();
        block(tx.write_message(kind, priority, &message)).unwrap();
    }
    block(tx.flush()).unwrap();
}

/// Node 5 on CAN FD with 3 slots of 160 bytes, 64 sources and 3 priority classes.
type FdNodeRx<'a> = FramedRx<
    'a,
    CanSource<Driver, 64, 3, CanFdFraming>,
    ww_tap::NoTap,
    crate::transport::RxFramer<'a, CanFdFraming, ww_link::can::CanSender, 3>,
>;

fn fd_node_rx<'a>(wire: &Wire, buf: &'a mut [u8; 3 * 160 + FD_FRAME_LEN]) -> FdNodeRx<'a> {
    let driver = Driver {
        wire: wire.clone(),
        ..Driver::default()
    };
    let source = CanSource::<_, 64, 3, CanFdFraming>::new(driver, node(5));
    assert_eq!(source.max_packet_len(), FD_FRAME_LEN);
    FramedRx::with_slots(source, buf, 160)
}

#[test]
fn can_fd_frames_are_packed_and_padded_to_their_dlc() {
    let wire = Wire::default();
    send_fd_from(
        &wire,
        0x3F,
        &[
            (Priority::NORMAL, 0, 3),
            (Priority::NORMAL, 1, 4),
            (Priority::NORMAL, 2, 0),
        ],
    );
    let frames: Vec<_> = wire.borrow().iter().cloned().collect();
    assert_eq!(frames.len(), 1, "the three messages share a frame");
    let (id, _, data) = &frames[0];
    // 1 + 3, 1 + 4 and 1, padded from 10 to 12 bytes
    assert_eq!(data, &[0x03, 0, 1, 2, 0x14, 0, 1, 2, 3, 0x20, 0, 0]);
    let id = CanId::from_raw(*id).unwrap();
    assert!(id.packed);
    assert_eq!(id.head.kind, MessageKind::Full);
    assert_eq!(id.destination, 5);
    let mut buf = [0u8; 3 * 160 + FD_FRAME_LEN];
    let mut rx = fd_node_rx(&wire, &mut buf);
    assert_eq!(
        drain(&mut rx),
        [
            (sender(0x3F), 0, (0..3).collect()),
            (sender(0x3F), 1, (0..4).collect()),
            (sender(0x3F), 2, vec![]),
        ]
    );
    assert_eq!(rx.source_mut().stats(), CanStats::default());
}

#[test]
fn split_can_fd_messages_of_two_hosts_interleave() {
    let wire = Wire::default();
    send_fd_from(
        &wire,
        0x3F,
        &[(Priority::NORMAL, 0, 150), (Priority::NORMAL, 0, 5)],
    );
    send_fd_from(&wire, 0x10, &[(Priority::HIGHEST, 0, 100)]);
    let mut frames: Vec<_> = wire.borrow_mut().drain(..).collect();
    let lens: Vec<_> = frames.iter().map(|f| f.2.len()).collect();
    // 150 bytes: Start and Continue fill 64, the End (1 + 26 + CRC-16) shares its frame with the 5 bytes, padded
    // to 48; 100 bytes: Start, then the End's 1 + 38 + 2, padded to 48
    assert_eq!(lens, [64, 64, 48, 64, 48]);
    let second = frames.split_off(3);
    let mut interleaved = VecDeque::new();
    let mut second = second.into_iter();
    for a in frames {
        interleaved.push_back(a);
        interleaved.extend(second.next());
    }
    *wire.borrow_mut() = interleaved;
    let mut buf = [0u8; 3 * 160 + FD_FRAME_LEN];
    let mut rx = fd_node_rx(&wire, &mut buf);
    let mut got = drain(&mut rx);
    got.sort_by_key(|m| m.2.len());
    assert_eq!(
        got,
        [
            (sender(0x3F), 0, (0..5).collect()),
            (sender(0x10), 0, (0..100).collect()),
            (sender(0x3F), 0, (0..150).collect()),
        ]
    );
    assert_eq!(rx.source_mut().stats(), CanStats::default());
}

#[test]
fn a_can_fd_node_drops_classic_frames() {
    let wire = Wire::default();
    send_from(&wire, 0x3F, &[(Priority::NORMAL, 3)]);
    send_fd_from(&wire, 0x3F, &[(Priority::NORMAL, 0, 4)]);
    let mut buf = [0u8; 3 * 160 + FD_FRAME_LEN];
    let mut rx = fd_node_rx(&wire, &mut buf);
    assert_eq!(drain(&mut rx), [(sender(0x3F), 0, (0..4).collect())]);
    assert_eq!(
        rx.source_mut().stats(),
        CanStats {
            foreign: 1,
            ..CanStats::default()
        }
    );
}

#[test]
fn a_node_without_an_id_sends_anonymously_until_it_gets_one() {
    let wire = Wire::default();
    let driver = Driver {
        wire: wire.clone(),
        ..Driver::default()
    };
    let pseudo = AnonymousId::new(0x65).unwrap();
    let mut sink = CanSink::<_, CanFraming>::anonymous(driver, pseudo);
    assert_eq!(sink.source(), SourceId::Anonymous(pseudo));
    block(sink.write_packet(&[1])).unwrap();
    sink.set_source(sender(7));
    block(sink.write_packet(&[2])).unwrap();
    let sources: Vec<(u8, u8)> = wire
        .borrow()
        .iter()
        .map(|(id, ..)| {
            let id = CanId::from_raw(*id).expect("a CBUS identifier");
            (id.source, id.destination)
        })
        .collect();
    assert_eq!(sources, [(0x65, ALL), (7, ALL)]);
}

#[test]
fn a_source_without_an_id_keeps_frames_to_every_node_only() {
    let wire = Wire::default();
    let driver = Driver {
        wire: wire.clone(),
        ..Driver::default()
    };
    let mut host = CanSink::<_, CanFraming>::new(driver, node(0x3F));
    let mut frame_to = |to: u8| {
        host.switch_to(SourceId::new(to).unwrap());
        block(host.write_packet(&[to])).unwrap();
    };
    frame_to(7);
    frame_to(ALL);
    let driver = Driver {
        wire: wire.clone(),
        ..Driver::default()
    };
    let mut source = CanSource::<_, 64, 3, CanFraming>::unaddressed(driver);
    assert_eq!(source.own(), None);
    let mut buf = [0u8; CLASSIC_FRAME_LEN];
    let (len, from) = block(source.read_packet(&mut buf)).unwrap();
    assert_eq!((&buf[..len], from.source), (&[ALL][..], sender(0x3F)));
    assert_eq!(source.stats().not_for_us, 1);

    source.set_own(Some(node(7)));
    assert_eq!(source.own(), Some(node(7)));
    frame_to(7);
    let (len, _) = block(source.read_packet(&mut buf)).unwrap();
    assert_eq!(&buf[..len], &[7]);
}

#[test]
fn a_stamp_is_told_by_the_server_clock_past_the_counter_wrap() {
    let now = Instant::from_micros(1_000_000);
    assert_eq!(instant_of(now, 500, 400).as_micros(), 999_900);
    // the counter wrapped since the frame
    assert_eq!(instant_of(now, 10, 0xfff0).as_micros(), 999_974);
    // the frame of this µs, and one as old as the counter tells
    assert_eq!(instant_of(now, 7, 7), now);
    assert_eq!(instant_of(now, 7, 8).as_micros(), 1_000_000 - 65_535);
}

/// A bus with a schedule: [CanTx::IS_SCHEDULED].
struct Scheduled(Driver);

impl CanTx for Scheduled {
    type Error = ();
    const IS_SCHEDULED: bool = true;

    async fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), ()> {
        CanTx::send(&mut self.0, id, data, mark).await
    }
}

impl BlockingCanTx for Scheduled {
    type Error = ();
    const IS_SCHEDULED: bool = true;

    fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), ()> {
        BlockingCanTx::send(&mut self.0, id, data, mark)
    }
}

/// The levels of messages asked for at each level, the last one with a mark as the time sync has.
fn levels_of(driver: impl CanTx<Error = ()>, wire: &Wire) -> Vec<u8> {
    let mut frame_buf = [0u8; CLASSIC_FRAME_LEN];
    let mut tx = FramedTx::new(
        CanSink::<_, CanFraming>::new(driver, node(1)),
        &mut frame_buf,
    );
    for level in 0..8 {
        block(tx.write_message(0, Priority::saturating(level), &[level])).unwrap();
        block(tx.flush()).unwrap();
    }
    tx.mark(1);
    block(tx.write_message(0, Priority::saturating(6), &[6])).unwrap();
    block(tx.flush()).unwrap();
    let ids = wire.borrow();
    let ids = ids.iter().map(|(id, ..)| CanId::from_raw(*id).unwrap());
    ids.map(|id| id.priority.level()).collect()
}

#[test]
fn a_schedule_leaves_the_levels_from_5_up_to_slots_and_the_sync() {
    let driver = Driver::default();
    let wire = driver.wire.clone();
    assert_eq!(levels_of(driver, &wire), [0, 1, 2, 3, 4, 5, 6, 7, 6]);
    let driver = Driver::default();
    let wire = driver.wire.clone();
    assert_eq!(
        levels_of(Scheduled(driver), &wire),
        [0, 1, 2, 3, 4, 4, 4, 4, 6]
    );
}

#[cfg(feature = "urgent")]
mod urgent {
    use wire_weaver::{ConnectionId, Route, SerializedEvent};

    use super::*;
    use crate::can::mutex::NoopRawMutex;
    use crate::can::{Urgent, UrgentQueue};

    type Alarms = UrgentQueue<NoopRawMutex, CanFraming, 4, 8>;
    type AlarmSink<'q, D> = CanSink<D, CanFraming, Urgent<'q, NoopRawMutex, CanFraming, 4, 8, 1>>;

    type WriteUrgent<D> = fn(&mut AlarmSink<'_, D>, Option<Priority>);

    /// Urgent events of the levels 4 to 7 between two messages, then one of level 7 offered before a frame of level 4
    /// and before one of level 2. The levels they went out at, and before which of the two frames the last one did.
    fn levels<D: CanTx<Error = ()>>(
        driver: D,
        wire: &Wire,
        write: WriteUrgent<D>,
    ) -> (Vec<u8>, [bool; 2]) {
        let alarms = Alarms::new();
        let mut sink =
            CanSink::<_, CanFraming>::new(driver, node(1)).with_urgent::<_, 4, 8, 1>(&alarms);
        let connection = ConnectionId(1);
        PacketSink::set_session(&mut sink, 0, Some((connection, sender(2))));
        let push = |level: u8| {
            let route = Route::reply(Priority::saturating(level), connection);
            alarms.push(SerializedEvent::new(&[level], route)).unwrap();
        };
        for level in 4..8 {
            push(level);
            write(&mut sink, None);
        }
        push(7);
        let passed = [4, 2].map(|split| {
            let before = wire.borrow().len();
            write(&mut sink, Some(Priority::saturating(split)));
            wire.borrow().len() > before
        });
        let ids = wire.borrow();
        let ids = ids.iter().map(|(id, ..)| CanId::from_raw(*id).unwrap());
        (ids.map(|id| id.priority.level()).collect(), passed)
    }

    fn write<D: CanTx<Error = ()>>(sink: &mut AlarmSink<'_, D>, passing: Option<Priority>) {
        block(PacketSink::write_urgent(sink, passing)).unwrap();
    }

    fn write_blocking<D: BlockingCanTx<Error = ()>>(
        sink: &mut AlarmSink<'_, D>,
        passing: Option<Priority>,
    ) {
        blocking::PacketSink::write_urgent(sink, passing).unwrap();
    }

    #[test]
    fn a_schedule_leaves_the_levels_from_6_up_to_slots_the_sync_and_the_stop() {
        for write in [
            write::<Driver> as WriteUrgent<Driver>,
            write_blocking::<Driver>,
        ] {
            let driver = Driver::default();
            let wire = driver.wire.clone();
            let went_out = levels(driver, &wire, write);
            assert_eq!(went_out, (vec![4, 5, 6, 7, 7], [true, false]));
        }
        for write in [
            write::<Scheduled> as WriteUrgent<Scheduled>,
            write_blocking::<Scheduled>,
        ] {
            let driver = Driver::default();
            let wire = driver.wire.clone();
            let went_out = levels(Scheduled(driver), &wire, write);
            // at level 5 it may not pass a split message of level 4
            assert_eq!(went_out, (vec![4, 5, 5, 5, 5], [false, true]));
        }
    }
}

/// Which frames a [CanSink] tells its driver to be published values (TR-54).
#[cfg(feature = "chorus")]
mod values {
    use super::*;

    /// A driver that drops old values: it notes for each frame whether it is one.
    #[derive(Clone, Default)]
    struct Aged(Rc<RefCell<Vec<bool>>>);

    impl CanTx for Aged {
        type Error = ();
        const DROPS_OLD: bool = true;

        async fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), ()> {
            CanTx::send_frame(self, id, data, mark, false).await
        }

        async fn send_frame(
            &mut self,
            _id: u32,
            _data: &[u8],
            _mark: Option<u8>,
            is_value: bool,
        ) -> Result<(), ()> {
            self.0.borrow_mut().push(is_value);
            Ok(())
        }
    }

    impl BlockingCanTx for Aged {
        type Error = ();
        const DROPS_OLD: bool = true;

        fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), ()> {
            BlockingCanTx::send_frame(self, id, data, mark, false)
        }

        fn send_frame(
            &mut self,
            id: u32,
            data: &[u8],
            mark: Option<u8>,
            is_value: bool,
        ) -> Result<(), ()> {
            block(CanTx::send_frame(self, id, data, mark, is_value))
        }
    }

    const CHORUS: u8 = ww_link::Kind::Data1 as u8;
    const ANSWERS: u8 = ww_link::Kind::Data2 as u8;
    /// The first byte of a publication of an item, of one with a path, and of a call.
    const PUBLISH: u8 = 0x60;
    const PUBLISH_PATH: u8 = 0x70;
    const CALL: u8 = 0x00;

    /// Writes each message in frames of its own, and tells for each frame whether it was a value.
    fn told<F: CanForm>(messages: &[(u8, &[u8])]) -> Vec<bool> {
        let driver = Aged::default();
        let mut frame_buf = [0u8; FD_FRAME_LEN];
        let mut tx = FramedTx::new(
            CanSink::<_, F>::new(driver.clone(), node(1)),
            &mut frame_buf[..F::FRAME_LEN],
        );
        for (kind, message) in messages {
            block(tx.write_message(*kind, Priority::NORMAL, message)).unwrap();
            block(tx.flush()).unwrap();
        }
        driver.0.take()
    }

    #[test]
    fn a_publication_in_one_frame_is_a_value() {
        let messages: [(u8, &[u8]); 5] = [
            (CHORUS, &[PUBLISH, 1, 2, 3]),
            (CHORUS, &[PUBLISH_PATH, 1, 2, 3]),
            (CHORUS, &[CALL, 1, 2, 3]),
            // bytes of another protocol
            (ANSWERS, &[PUBLISH, 1, 2, 3]),
            (0, &[PUBLISH, 1, 2, 3]),
        ];
        let values = [true, true, false, false, false];
        assert_eq!(told::<CanFraming>(&messages), values);
        assert_eq!(told::<CanFdFraming>(&messages), values);
    }

    /// Also a padded CAN FD frame, and the longest message of a frame.
    #[test]
    fn a_split_publication_is_no_value() {
        let long = [PUBLISH; 100];
        let classic = told::<CanFraming>(&[(CHORUS, &long[..8]), (CHORUS, &long[..9])]);
        assert_eq!(classic, [true, false, false]);
        let fd = [(CHORUS, &long[..9]), (CHORUS, &long[..62]), (CHORUS, &long)];
        assert_eq!(told::<CanFdFraming>(&fd), [true, true, false, false]);
    }

    /// Two messages in one CAN FD frame: the other one may be a request.
    #[test]
    fn a_publication_beside_another_message_is_no_value() {
        let driver = Aged::default();
        let mut frame_buf = [0u8; FD_FRAME_LEN];
        let sink = CanSink::<_, CanFdFraming>::new(driver.clone(), node(1));
        let mut tx = FramedTx::new(sink, &mut frame_buf);
        for message in [[PUBLISH, 1, 2], [CALL, 1, 2]] {
            block(tx.write_message(CHORUS, Priority::NORMAL, &message)).unwrap();
        }
        block(tx.flush()).unwrap();
        assert_eq!(*driver.0.borrow(), [false]);
    }

    #[test]
    fn a_frame_to_one_node_or_with_a_mark_is_no_value() {
        let driver = Aged::default();
        let mut sink = CanSink::<_, CanFraming>::new(driver.clone(), node(1));
        let of_chorus = meta(MessageKind::Full, CHORUS, Priority::NORMAL);
        block(PacketSink::write_frame(&mut sink, &[PUBLISH, 1], of_chorus)).unwrap();
        PacketSink::mark(&mut sink, 3);
        block(PacketSink::write_frame(&mut sink, &[PUBLISH, 1], of_chorus)).unwrap();
        PacketSink::switch_to(&mut sink, sender(9));
        block(PacketSink::write_frame(&mut sink, &[PUBLISH, 1], of_chorus)).unwrap();
        assert_eq!(*driver.0.borrow(), [true, false, false]);
    }

    #[test]
    fn a_blocking_sink_tells_the_same() {
        let driver = Aged::default();
        let mut sink = CanSink::<_, CanFraming>::new(driver.clone(), node(1));
        for (channel, byte) in [(CHORUS, PUBLISH), (CHORUS, CALL), (ANSWERS, PUBLISH)] {
            let meta = meta(MessageKind::Full, channel, Priority::NORMAL);
            blocking::PacketSink::write_frame(&mut sink, &[byte, 1], meta).unwrap();
        }
        assert_eq!(*driver.0.borrow(), [true, false, false]);
    }
}

/// A blocking server that takes part in discovery and has no node of the bus API (`with_discovery_only`).
#[cfg(feature = "chorus")]
mod discovery_only {
    use super::super::config;
    use super::*;
    use wire_weaver::shrink_wrap::prelude::*;
    use wire_weaver::shrink_wrap::{BufReader, UNib32, tail_bytes::TailBytes};
    use wire_weaver::{BlockingEventQueue, CallContext, WireWeaverApiBackend};
    use ww_chorus::discovery::{
        Event, IdPolicy, KeptId, MovableNode, NodeConfig, NodeDiscovery, request,
    };
    use ww_chorus::ww_chorus_api::{IdOrigin, NodeId, NodeInfo, UniqueId};
    use ww_chorus::{ChorusMessage, ChorusTarget};
    use ww_client_server::ResourceIndex;
    use ww_client_server::ww_si::Millis;
    use ww_version::{FullVersion, GlobalTypeId, Version, WireVersion};

    use crate::chorus::DiscoveryOnly;

    const DATA1: u8 = ww_link::Kind::Data1 as u8;
    const BOARD: UniqueId = UniqueId([7; 16]);

    /// Nothing is asked of it: no host has a session.
    struct NoApi;

    impl WireWeaverApiBackend for NoApi {
        type Medium = ();

        fn process_bytes<'a>(
            &mut self,
            _origin: &CallContext,
            _out: &mut BlockingEventQueue<'_>,
            _medium: (),
            _data: &[u8],
            _scratch: &'a mut [u8],
        ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
            panic!("a request of the bus went to the API")
        }

        fn version(&self) -> FullVersion<'_> {
            FullVersion::new("test_api", Version::new(0, 3, 1))
        }
    }

    type Board<'a> = blocking::Server<
        'a,
        CanSink<Driver, CanFraming>,
        (),
        crate::timed::NoTimed,
        DiscoveryOnly<'a, 'static, MovableNode>,
        CanSource<(), 64, 3>,
        3,
    >;

    /// `message` of host 0x3f to `to`, handled by the board.
    fn hears(board: &mut Board<'_>, now: Instant, to: SourceId, message: &[u8]) {
        let wire = Wire::default();
        let driver = Driver {
            wire: wire.clone(),
            ..Driver::default()
        };
        let mut frame_buf = [0u8; CLASSIC_FRAME_LEN];
        let mut sink = CanSink::<_, CanFraming>::new(driver, node(0x3f));
        sink.switch_to(to);
        let mut tx = FramedTx::new(sink, &mut frame_buf);
        block(tx.write_message(DATA1, Priority::NORMAL, message)).unwrap();
        block(tx.flush()).unwrap();
        for (id, extended, data) in wire.take() {
            let frame = CanRxFrame {
                id,
                extended,
                len: data.len(),
                stamp: None,
            };
            assert_eq!(board.on_can_frame(now, frame, &data, &mut NoApi), None);
        }
        // a round sends one message, and a heartbeat may be due too
        for _ in 0..4 {
            board.poll(now);
            board.poll_timed(now, &mut NoApi);
        }
    }

    /// The messages to the host on `wire` from node 9.
    fn to_host(wire: &Wire) -> Vec<Vec<u8>> {
        let driver = Driver {
            wire: Rc::new(RefCell::new(wire.take())),
            ..Driver::default()
        };
        let source = CanSource::<_, 64, 3>::new(driver, node(0x3f));
        let mut buf = [0u8; 3 * 128 + CLASSIC_FRAME_LEN];
        let mut rx: FramedRx<
            _,
            _,
            crate::transport::RxFramer<CanFraming, ww_link::can::CanSender, 3>,
        > = FramedRx::with_slots(source, &mut buf, 128);
        let got = drain(&mut rx).into_iter();
        got.filter(|(from, ..)| *from == sender(9))
            .map(|(_, kind, bytes)| {
                assert_eq!(kind, DATA1);
                bytes
            })
            .collect()
    }

    #[test]
    fn a_board_is_found_and_named_and_serves_no_role() {
        let wire = Wire::default();
        let mut discovery = NodeDiscovery::movable(
            NodeConfig {
                unique_id: BOARD,
                api_hash: &[1, 2],
                bus_wire: WireVersion::new(1, 0),
                firmware: Version::new(0, 3, 1),
                groups: &[],
                serial: Some("B129"),
                max_node_id: NodeId(UNib32(63)),
                id_policy: IdPolicy::Movable,
                heartbeat_period: Millis::new(1000),
                can_run_at: |_| false,
            },
            None,
            None,
            1,
        );
        let mut tx_frame = [0u8; CLASSIC_FRAME_LEN];
        let mut assembly = [0u8; 3 * 256 + CLASSIC_FRAME_LEN];
        let mut scratch = [0u8; 256];
        let mut event_scratch = [0u8; 256];
        let driver = Driver {
            wire: wire.clone(),
            ..Driver::default()
        };
        let anonymous = AnonymousId::from_bits(1);
        let mut board: Board<'_> = blocking::Server::on_bus(
            config(),
            CanSink::anonymous(driver, anonymous),
            CanSource::unaddressed(()),
            &mut tx_frame,
            &mut assembly,
            &mut scratch,
            &mut event_scratch,
        )
        .with_discovery_only(&mut discovery);
        let mut now = Instant::from_millis(10);
        board.on_transport_up(now);
        board.poll_timed(now, &mut NoApi);
        assert_eq!(board.bus_mut().take_event(), None);

        // a host names it by its unique id, and another board not
        let all = SourceId::new(ALL).unwrap();
        let mut buf = [0u8; 96];
        for (unique_id, expected) in [
            (UniqueId([8; 16]), None),
            (
                BOARD,
                Some(Event::NodeId(Some(KeptId::set(NodeId(UNib32(9)))))),
            ),
        ] {
            let (seq, id) = (UNib32(1), NodeId(UNib32(9)));
            let set = request::set_node_id(seq, unique_id, id, IdOrigin::Set, &mut buf).unwrap();
            hears(&mut board, now, all, set);
            assert_eq!(board.bus_mut().take_event(), expected);
        }
        let named = to_host(&wire);
        assert!(named.iter().any(|m| {
            matches!(ChorusMessage::from_ww_bytes(m), Ok(ChorusMessage::Value { seq, .. }) if seq == UNib32(1))
        }));

        // read at its node id
        now = now + core::time::Duration::from_millis(1);
        let read = request::read_info(UNib32(2), &mut buf).unwrap();
        hears(&mut board, now, sender(9), read);
        assert!(to_host(&wire).is_empty(), "a random wait first");
        now = now + core::time::Duration::from_millis(66);
        board.poll(now);
        board.poll_timed(now, &mut NoApi);
        let answers = to_host(&wire);
        assert_eq!(answers.len(), 1);
        let Ok(ChorusMessage::Value { seq, data }) = ChorusMessage::from_ww_bytes(&answers[0])
        else {
            panic!("no value");
        };
        assert_eq!(seq, UNib32(2));
        let info = NodeInfo::des_shrink_wrap(&mut BufReader::new(data.0)).unwrap();
        assert_eq!(info.unique_id, BOARD);

        // a role of the bus: no answer
        let role = ChorusMessage::Call {
            seq: UNib32(3),
            target: ChorusTarget::Item {
                trait_gid: GlobalTypeId::new(517),
                item: ResourceIndex::new(UNib32(0)),
            },
            args: TailBytes(&[]),
        };
        let role = role.to_ww_bytes(&mut buf).unwrap().to_vec();
        hears(&mut board, now, sender(9), &role);
        assert!(to_host(&wire).is_empty());
        assert!(board.timed_timeout().is_some(), "the next heartbeat");
    }
}
