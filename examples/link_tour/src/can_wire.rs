//! The framer's bytes on classic CAN, for the chapter "The framer on CAN": a real [FramingTx] of [CanFraming] writes
//! the frames, and each function returns the body of a `bits` fence for one of them. The head bits are laid out in
//! the identifier, read back with [CanId::from_raw], and the pieces are checked against what the framer reads.

use crate::hex;
use std::fmt::Write;
use ww_framer::can::CanHeadBits;
use ww_framer::pieces::pieces_out_of_band;
use ww_framer::traits::MessageKind;
use ww_link::can::{ALL, CLASSIC_FRAME_LEN};
use ww_link::{CanFraming, CanId, Framing, FramingRx, FramingTx};
use ww_link::{Priority, can};

type C = <CanFraming as Framing>::Checksum;
type T = <CanFraming as Framing>::Tail;
type P = <CanFraming as Framing>::Prefix;

/// The source node of the example.
const SOURCE: u8 = 0x01;

/// A message of `len` bytes: 1, 2, 3...
fn counting(len: u8) -> Vec<u8> {
    (1..=len).collect()
}

/// A Full of 8 bytes, then a message of 20 bytes split into a Start, a Continue and an End, each frame with its
/// identifier.
fn frames() -> Vec<(CanId, Vec<u8>)> {
    let messages = [counting(8), counting(20)];
    let mut frames = Vec::new();
    // --8<-- [start:can_send]
    let mut buf = [0u8; CLASSIC_FRAME_LEN];
    let mut tx = FramingTx::<CanFraming>::new(&mut buf);
    let mut count = 0;
    let mut id = |head: CanHeadBits| {
        let id = CanId {
            priority: Priority::NORMAL,
            head,
            packed: false,
            destination: ALL,
            source: SOURCE,
            count,
        };
        count = (count + 1) % 64;
        id
    };
    for message in &messages {
        // a frame holds one piece: the next write sends the frame before it
        while !tx.write(0, message).expect("fits a Start's length") {
            let (len, head) = tx.flush_frame().expect("a piece is staged");
            frames.push((id(head), tx.buf()[..len].to_vec()));
        }
    }
    let (len, head) = tx.flush_frame().expect("the last piece is staged");
    frames.push((id(head), tx.buf()[..len].to_vec()));
    // --8<-- [end:can_send]

    // what is sent is what is received
    let mut assembly = [0u8; 64];
    let mut rx = FramingRx::<CanFraming>::new(&mut assembly);
    let mut received = Vec::new();
    for (id, frame) in &frames {
        let head = CanId::from_raw(id.to_raw()).expect("bit 23 is set").head;
        rx.stage_with((), head, frame).expect("room for a frame");
        rx.reassemble();
        if let Some((_, message)) = rx.message() {
            received.push(message.to_vec());
        }
    }
    assert_eq!(received, messages);
    frames
}

/// One `bits` line.
fn line(out: &mut String, kind: &str, bits: &str, label: &str) {
    writeln!(out, "{kind:<5} {bits}  {label}").expect("writes to a String");
}

/// `value` as `width` bits.
fn bits(value: u32, width: usize) -> String {
    format!("{value:0width$b}")
}

/// The bytes as groups of eight bits.
fn byte_bits(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:08b}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The identifier of frame `n`, field by field, as a 32-bit number.
pub fn identifier(n: usize) -> String {
    let (id, _) = &frames()[n];
    let raw = id.to_raw();
    let read = CanId::from_raw(raw).expect("bit 23 is set");
    assert_eq!(&read, id);
    let field = |shift: u32, width: usize| bits(raw >> shift & ((1 << width) - 1), width);
    let mut out = String::new();
    line(
        &mut out,
        "pad",
        &field(29, 3),
        "above the 29-bit identifier",
    );
    let level = read.priority.level();
    line(
        &mut out,
        "head",
        &field(26, 3),
        &format!("priority {}: level {level}, 7 - {level}", 7 - level),
    );
    line(
        &mut out,
        "head",
        &field(24, 2),
        &format!(
            "channel {}: user kind {}",
            read.head.channel, read.head.channel
        ),
    );
    line(&mut out, "head", &field(23, 1), "always 1");
    line(
        &mut out,
        "head",
        &field(21, 2),
        &format!("kind {:?}", read.head.kind),
    );
    line(&mut out, "head", &field(20, 1), "not packed");
    line(
        &mut out,
        "value",
        &field(13, 7),
        &format!("destination 0x{:02X}: every node", read.destination),
    );
    line(
        &mut out,
        "value",
        &field(6, 7),
        &format!("source 0x{:02X}", read.source),
    );
    line(
        &mut out,
        "value",
        &field(0, 6),
        &format!("count {}", read.count),
    );
    writeln!(out, "bytes {}", hex(&raw.to_be_bytes())).expect("writes to a String");
    out
}

/// The data field of frame `n`: a Start's total length, the payload and an End's CRC-16.
pub fn data(n: usize) -> String {
    let (id, frame) = &frames()[n];
    let mut walker = pieces_out_of_band::<can::CanLinkHead, C, T, P>(frame, id.head);
    let piece = walker
        .next()
        .expect("a frame holds a piece")
        .expect("the framer reads its own frames");
    assert!(walker.next().is_none(), "one piece per frame");
    assert_eq!(piece.kind, id.head.kind);
    let mut out = String::new();
    if piece.kind == MessageKind::Start {
        line(
            &mut out,
            "head",
            &byte_bits(&frame[piece.head.clone()]),
            &format!("total length {}", piece.len),
        );
    }
    let payload = &frame[piece.payload.clone()];
    line(
        &mut out,
        "value",
        &byte_bits(payload),
        &format!("payload, {} bytes", payload.len()),
    );
    let trailer = &frame[piece.trailer.clone()];
    if !trailer.is_empty() {
        line(
            &mut out,
            "delta",
            &byte_bits(trailer),
            "CRC-16/USB of the whole message",
        );
    }
    writeln!(out, "bytes {}", hex(frame)).expect("writes to a String");
    out
}

/// Every frame in one line: its identifier, its length (the DLC) and its bytes.
pub fn frame_list() -> String {
    let mut out = String::new();
    for (n, (id, frame)) in frames().iter().enumerate() {
        writeln!(
            out,
            "frame {n}: {:<9} identifier 0x{:08X}, DLC {}, data {}",
            format!("{:?},", id.head.kind),
            id.to_raw(),
            frame.len(),
            hex(frame)
        )
        .expect("writes to a String");
    }
    out
}
