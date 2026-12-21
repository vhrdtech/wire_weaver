//! The framer's bytes on classic CAN and CAN FD, for the chapter "The framer on CAN": a real [FramingTx] of [CanFraming] writes
//! the frames, and each function returns the body of a `bits` fence for one of them. The head bits are laid out in
//! the identifier, read back with [CanId::from_raw], and the pieces are checked against what the framer reads.

use crate::hex;
use std::fmt::Write;
use ww_framer::can::CanFdHead;
use ww_framer::can::CanHeadBits;
use ww_framer::pieces::{pieces, pieces_out_of_band};
use ww_framer::traits::MessageKind;
use ww_link::can::{ALL, CLASSIC_FRAME_LEN, CanChecksum, CanTail, FD_FRAME_LEN};
use ww_link::{CanFdFraming, CanForm, CanFraming, CanId, Framing, FramingRx, FramingTx};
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

/// Three messages on CAN FD: user kinds 0 and 1 of 3 and 4 bytes, and one of user kind 2 and 80 bytes, split, each
/// frame with its identifier.
fn fd_frames() -> Vec<(CanId, Vec<u8>)> {
    let messages = [(0, counting(3)), (1, counting(4)), (2, counting(80))];
    let mut frames = Vec::new();
    // --8<-- [start:can_fd_send]
    let mut buf = [0u8; FD_FRAME_LEN];
    let mut tx = FramingTx::<CanFdFraming>::new(&mut buf);
    let mut count = 0;
    let mut id = |frame: &[u8]| {
        let id = CanId {
            priority: Priority::NORMAL,
            // the identifier repeats the head bits of the frame's first piece
            head: CanFdFraming::id_head(frame, ()),
            packed: true,
            destination: ALL,
            source: SOURCE,
            count,
        };
        count = (count + 1) % 64;
        id
    };
    for (kind, message) in &messages {
        // messages share a frame: a write fails only when the frame is full
        while !tx.write(*kind, message).expect("fits a Start's length") {
            let (len, ()) = tx.flush_frame().expect("a piece is staged");
            let frame = &tx.buf()[..len];
            frames.push((id(frame), frame.to_vec()));
        }
    }
    // flush_frame pads the frame with zero bytes to the length of a DLC
    let (len, ()) = tx.flush_frame().expect("the last piece is staged");
    let frame = &tx.buf()[..len];
    frames.push((id(frame), frame.to_vec()));
    // --8<-- [end:can_fd_send]

    let mut assembly = [0u8; 256];
    let mut rx = FramingRx::<CanFdFraming>::new(&mut assembly);
    let mut received = Vec::new();
    for (_, frame) in &frames {
        rx.stage_with((), (), frame).expect("room for a frame");
        loop {
            rx.reassemble();
            let Some((kind, message)) = rx.message() else {
                break;
            };
            received.push((kind, message.to_vec()));
        }
    }
    assert_eq!(received, messages);
    frames
}

/// The CAN FD frames in one line each: identifier, length and bytes.
pub fn fd_frame_list() -> String {
    let mut out = String::new();
    for (n, (id, frame)) in fd_frames().iter().enumerate() {
        let read = CanId::from_raw(id.to_raw()).expect("bit 23 is set");
        assert_eq!(&read, id);
        assert!(
            read.packed,
            "a CAN FD frame of the link sets the packed bit"
        );
        writeln!(
            out,
            "frame {n}: identifier 0x{:08X} (packed, {:?} of channel {}), {} bytes\n  {}",
            id.to_raw(),
            id.head.kind,
            id.head.channel,
            frame.len(),
            hex(frame)
        )
        .expect("writes to a String");
    }
    out
}

/// The pieces of CAN FD frame `n` in hex, one line per head, payload, CRC and the padding: a frame is too long for a
/// `bits` fence.
pub fn fd_pieces(n: usize) -> String {
    let (_, frame) = &fd_frames()[n];
    let mut out = String::new();
    let mut row = |part: &str, bytes: &[u8], label: &str| {
        let shown = if bytes.len() > 6 {
            format!("{} .. {}", hex(&bytes[..3]), hex(&bytes[bytes.len() - 2..]))
        } else {
            hex(bytes)
        };
        writeln!(out, "{part:<8}{shown:<22}{label}").expect("writes to a String");
    };
    let mut end = 0;
    for piece in pieces::<CanFdHead, CanChecksum, CanTail>(frame) {
        let piece = piece.expect("the framer reads its own frames");
        let label = format!(
            "{:?}, user kind {}, length {}",
            piece.kind, piece.user_kind, piece.len
        );
        row("head", &frame[piece.head.clone()], &label);
        let payload = &frame[piece.payload.clone()];
        row("payload", payload, &format!("{} bytes", payload.len()));
        if !piece.trailer.is_empty() {
            row(
                "crc",
                &frame[piece.trailer.clone()],
                "CRC-16/USB of the whole message",
            );
        }
        end = piece.trailer.end.max(piece.payload.end);
    }
    let padding = &frame[end..];
    if !padding.is_empty() {
        assert!(padding.iter().all(|b| *b == 0), "the padding is zero bytes");
        row("padding", padding, &format!("to {} bytes", frame.len()));
    }
    out
}

/// The host's node id in [calls]: the last one, as `wire_weaver_client`'s `CanBus` takes by default.
const HOST: u8 = 0x3F;

/// The node the host calls in [calls].
const NODE: u8 = 0x10;

/// A `ww_client_server` message on classic CAN: its name, its bytes and its frames.
struct Call {
    name: &'static str,
    bytes: Vec<u8>,
    frames: Vec<(CanId, Vec<u8>)>,
}

/// `message` on Data0 from `source` to `destination`, framed as the bus link frames it, with the identifiers'
/// counts starting at `count`.
fn on_can(name: &'static str, bytes: Vec<u8>, source: u8, destination: u8, count: u8) -> Call {
    let mut buf = [0u8; CLASSIC_FRAME_LEN];
    let mut tx = FramingTx::<CanFraming>::new(&mut buf);
    let mut count = count;
    let mut frames = Vec::new();
    let mut push = |tx: &FramingTx<CanFraming>, len: usize, head: CanHeadBits| {
        let id = CanId {
            priority: Priority::NORMAL,
            head,
            packed: false,
            destination,
            source,
            count,
        };
        count = (count + 1) % 64;
        frames.push((id, tx.buf()[..len].to_vec()));
    };
    // Data0 is user kind 0: the message is the payload, with no link header
    while !tx.write(0, &bytes).expect("fits a Start's length") {
        let (len, head) = tx.flush_frame().expect("a piece is staged");
        push(&tx, len, head);
    }
    let (len, head) = tx.flush_frame().expect("the last piece is staged");
    push(&tx, len, head);

    let mut assembly = [0u8; 64];
    let mut rx = FramingRx::<CanFraming>::new(&mut assembly);
    let mut received = None;
    for (id, frame) in &frames {
        rx.stage_with((), id.head, frame).expect("room for a frame");
        rx.reassemble();
        if let Some((kind, message)) = rx.message() {
            received = Some((kind, message.to_vec()));
        }
    }
    assert_eq!(received, Some((0, bytes.clone())), "{name} reads back");
    Call {
        name,
        bytes,
        frames,
    }
}

/// A call of a method at depth 1 with a `u16` argument, its reply, and an item of a counted stream of `u16`, as
/// `ww_client_server` writes them and the bus link frames them between the host and node 0x10.
fn calls() -> Vec<Call> {
    use shrink_wrap::SerializeShrinkWrap;
    use shrink_wrap::tail_bytes::TailBytes;
    use ww_client_server::stream::StreamHead;
    use ww_client_server::{Event, EventKind, PathKind, Request, RequestKind, resource_path};

    let mut arg = [0u8; 2];
    let arg = 500u16.to_ww_bytes(&mut arg).expect("fits").to_vec();
    let method = resource_path([2]);
    let stream = resource_path([3]);

    let request = Request {
        seq: shrink_wrap::UVlq32Backfill(0),
        priority: Priority::NORMAL.to_wire(),
        context: None,
        path_kind: PathKind::absolute(&method),
        kind: RequestKind::Call {
            args: TailBytes(&arg),
        },
    };
    let mut buf = [0u8; 32];
    let len = request.to_ww_bytes(&mut buf).expect("fits").len();
    // the client fills in the request's seq when it sends it
    let request = Request::set_seq(&mut buf[..len], 5)
        .expect("a seq")
        .to_vec();
    let event = |seq: u32, kind: EventKind<'_>| {
        let event = Event {
            seq: shrink_wrap::UVlq32(seq),
            result: Ok(kind),
        };
        let mut buf = [0u8; 32];
        event.to_ww_bytes(&mut buf).expect("fits").to_vec()
    };
    let reply = event(
        5,
        EventKind::Value {
            data: TailBytes(&arg),
        },
    );
    let item = event(
        0,
        EventKind::StreamItem {
            path: shrink_wrap::RefVec::Slice { slice: &stream },
            head: StreamHead::at(1000),
            data: TailBytes(&arg),
        },
    );
    vec![
        on_can(
            "request: call, depth 1, u16 argument",
            request,
            HOST,
            NODE,
            0,
        ),
        on_can("reply: Value, u16", reply, NODE, HOST, 0),
        on_can(
            "counted stream item: StreamItem, pos 1000, u16",
            item,
            NODE,
            HOST,
            1,
        ),
    ]
}

/// Each message of `calls`: its length and bytes, then its frames with their identifiers.
pub fn call_frames() -> String {
    let mut out = String::new();
    for call in calls() {
        writeln!(
            out,
            "{}: {} bytes, {} frame(s)\n  message  {}",
            call.name,
            call.bytes.len(),
            call.frames.len(),
            hex(&call.bytes)
        )
        .expect("writes to a String");
        for (id, frame) in &call.frames {
            let read = CanId::from_raw(id.to_raw()).expect("bit 23 is set");
            assert_eq!(&read, id);
            writeln!(
                out,
                "  frame    identifier 0x{:08X} ({:?}, 0x{:02X} to 0x{:02X}, count {}), DLC {}, data {}",
                id.to_raw(),
                id.head.kind,
                id.source,
                id.destination,
                id.count,
                frame.len(),
                hex(frame)
            )
            .expect("writes to a String");
        }
    }
    out
}
