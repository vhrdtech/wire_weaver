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
use ww_link::can::{ALL, CLASSIC_FRAME_LEN};
use ww_link::{CanFraming, CanId};

use crate::transport::{
    FrameMeta, FramedRx, FramedTx, MessageRx, MessageTx, PacketSink, PacketSource, ReceivedFrame,
};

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
