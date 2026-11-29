//! The framer's bytes, for the chapter "The framer on the wire": each function writes frames with a real [Tx] and
//! returns the body of a `bits` fence that lays one frame out field by field. The fields are read back from the
//! frame's own bits, and the pieces' kinds and lengths are checked against what the framer reads, so a fence can't
//! describe bytes the framer would not write.

use crate::{EndMarker, MarkedRx, MarkedTx, hex};
use std::fmt::Write;
use ww_framer::framed::U2Head;
use ww_framer::pieces::{Piece, pieces_with_prefix};
use ww_framer::prefix::{FramePrefix, NopPrefix, SeqPrefix};
use ww_framer::traits::{Checksum, MessageKind, NopChecksum, NopTail, Tail};
use ww_framer::{FramedRx, Tx};
use ww_link::{Framing, FramingTx, Message, UdpFraming};

/// Reads bits, most significant first.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    /// The next `n` bits as text and as a number.
    fn take(&mut self, n: usize) -> (String, u32) {
        let mut text = String::new();
        let mut value = 0;
        for _ in 0..n {
            let bit = (self.bytes[self.at / 8] >> (7 - self.at % 8)) & 1;
            self.at += 1;
            text.push(if bit == 1 { '1' } else { '0' });
            value = value << 1 | u32::from(bit);
        }
        (text, value)
    }
}

/// The name of a message kind as a number of its two bits.
fn kind_of(bits: u32) -> MessageKind {
    match bits {
        0 => MessageKind::Full,
        1 => MessageKind::Start,
        2 => MessageKind::Continue,
        _ => MessageKind::End,
    }
}

/// One `bits` line.
fn line(out: &mut String, kind: &str, bits: &str, label: &str) {
    writeln!(out, "{kind:<5} {bits}  {label}").expect("writes to a String");
}

/// The bytes as groups of eight bits.
fn byte_bits(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:08b}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Lays out the head at the start of `bytes`: kind, user kind, the length form and the length. Returns the head's
/// length in bytes and what it says.
fn head_fields(out: &mut String, bytes: &[u8]) -> (usize, MessageKind, u32, u32) {
    let mut bits = Bits { bytes, at: 0 };
    let (text, kind) = bits.take(2);
    let kind = kind_of(kind);
    line(out, "head", &text, &format!("kind {kind:?}"));
    let (text, user) = bits.take(2);
    let user = if user == 3 {
        line(out, "head", &text, "extended user kind follows");
        let (text, user) = bits.take(8);
        line(out, "value", &text, &format!("user kind {user}"));
        user
    } else {
        line(out, "head", &text, &format!("user kind {user}"));
        user
    };
    let mut ones = 0;
    let mut marker = String::new();
    while ones < 3 {
        let (text, bit) = bits.take(1);
        marker.push_str(&text);
        if bit == 0 {
            break;
        }
        ones += 1;
    }
    let width = [3, 10, 17, 24][ones];
    line(
        out,
        "run",
        &marker,
        &format!("length form: {width} bits follow"),
    );
    let (text, len) = bits.take(width);
    line(out, "value", &text, &format!("length {len}"));
    assert_eq!(bits.at % 8, 0, "a head ends on a byte");
    (bits.at / 8, kind, user, len)
}

/// The fence body of one frame: the prefix, then every piece with its head, payload, checksum and tail.
///
/// `checksum` is what the checksum is called in the fence.
fn frame_fence<C: Checksum, T: Tail, P: FramePrefix>(frame: &[u8], checksum: &str) -> String {
    let mut out = String::new();
    let walker = pieces_with_prefix::<U2Head, C, T, P>(frame);
    let prefix = walker.prefix().to_vec();
    if P::LEN == 1 {
        let mut bits = Bits {
            bytes: &prefix,
            at: 0,
        };
        let (text, _) = bits.take(2);
        line(&mut out, "pad", &text, "spare");
        let (text, epoch) = bits.take(2);
        line(&mut out, "head", &text, &format!("epoch {epoch} (mod 4)"));
        let (text, seq) = bits.take(4);
        line(
            &mut out,
            "head",
            &text,
            &format!("frame counter {seq} (mod 16)"),
        );
    }
    for piece in walker {
        let piece: Piece<u8> = piece.expect("the framer reads its own frames");
        let head = &frame[piece.head.clone()];
        let (len, kind, user, length) = head_fields(&mut out, head);
        assert_eq!(len, head.len());
        assert_eq!(kind, piece.kind);
        assert_eq!(u32::from(piece.user_kind), user);
        assert_eq!(length as usize, piece.len);
        if !piece.payload.is_empty() {
            line(
                &mut out,
                "value",
                &byte_bits(&frame[piece.payload.clone()]),
                &format!(
                    "payload, {} byte{}",
                    piece.payload.len(),
                    if piece.payload.len() == 1 { "" } else { "s" }
                ),
            );
        }
        let trailer = &frame[piece.trailer.clone()];
        let checksum_len = match piece.kind {
            MessageKind::Full => C::LEN_BYTES_FULL,
            MessageKind::End => C::LEN_BYTES_SPLIT,
            // Start and Continue carry neither a checksum nor a tail
            MessageKind::Start | MessageKind::Continue => 0,
        };
        if checksum_len > 0 {
            line(
                &mut out,
                "delta",
                &byte_bits(&trailer[..checksum_len]),
                checksum,
            );
        }
        if !trailer.is_empty() && T::LEN_BYTES > 0 {
            line(
                &mut out,
                "delta",
                &byte_bits(&trailer[checksum_len..]),
                "tail",
            );
        }
    }
    writeln!(out, "bytes {}", hex(frame)).expect("writes to a String");
    out
}

/// A message of `len` bytes: 1, 2, 3...
fn counting(len: u8) -> Vec<u8> {
    (1..=len).collect()
}

/// A frame of one `Full` message on the plain framing.
fn plain_frame(user_kind: u8, message: &[u8]) -> Vec<u8> {
    let mut buf = [0u8; 32];
    let mut tx = Tx::<U2Head, NopChecksum, NopTail>::new(&mut buf);
    assert!(tx.write(user_kind, message).expect("fits a head"));
    let len = tx.flush();
    tx.buf()[..len].to_vec()
}

/// A short head: kind, user kind and a length of up to 7 in one byte.
pub fn head_short() -> String {
    frame_fence::<NopChecksum, NopTail, NopPrefix>(&plain_frame(0, &counting(4)), "")
}

/// A length of 8 takes the 10-bit form.
pub fn head_long() -> String {
    frame_fence::<NopChecksum, NopTail, NopPrefix>(&plain_frame(0, &counting(8)), "")
}

/// A user kind of 3 or more adds a byte.
pub fn head_extended() -> String {
    frame_fence::<NopChecksum, NopTail, NopPrefix>(&plain_frame(7, &counting(4)), "")
}

/// The frame of three small messages in a 16 byte frame, and the length `flush` returned.
fn small_frame() -> Vec<u8> {
    // --8<-- [start:small_frame]
    let mut buf = [0u8; 16];
    let mut tx = Tx::<U2Head, NopChecksum, NopTail>::new(&mut buf);
    assert!(tx.write(0, &[0x01, 0x02, 0x03, 0x04]).expect("fits"));
    assert!(tx.write(1, &[0x11, 0x12, 0x13, 0x14, 0x15]).expect("fits"));
    assert!(tx.write(2, &[0x21, 0x22]).expect("fits"));
    let len = tx.flush();
    // --8<-- [end:small_frame]
    tx.buf()[..len].to_vec()
}

/// Three small messages in one frame.
pub fn small() -> String {
    frame_fence::<NopChecksum, NopTail, NopPrefix>(&small_frame(), "")
}

/// The frames of a message of `len` bytes over `frame_len` byte frames, and what each `write` returned.
fn split_frames<C: Checksum, T: Tail, P: FramePrefix>(
    tx: &mut Tx<'_, U2Head, C, T, P>,
    message: &[u8],
) -> (Vec<Vec<u8>>, Vec<bool>) {
    let mut frames = Vec::new();
    let mut returns = Vec::new();
    // --8<-- [start:split_loop]
    loop {
        let done = tx.write(0, message).expect("fits a head");
        returns.push(done);
        let len = tx.flush();
        frames.push(tx.buf()[..len].to_vec());
        if done {
            return (frames, returns);
        }
    }
    // --8<-- [end:split_loop]
}

/// The 20 byte message over 8 byte frames with the plain framing.
fn split_20() -> (Vec<Vec<u8>>, Vec<bool>) {
    let mut buf = [0u8; 8];
    let mut tx = Tx::<U2Head, NopChecksum, NopTail>::new(&mut buf);
    split_frames(&mut tx, &counting(20))
}

/// Frame `n` of the 20 byte message over 8 byte frames.
pub fn split(n: usize) -> String {
    frame_fence::<NopChecksum, NopTail, NopPrefix>(&split_20().0[n], "")
}

/// What each `write` of the 20 byte message returned, and the frames it made.
pub fn split_timeline() -> String {
    let (frames, returns) = split_20();
    let mut out = String::new();
    for (n, (frame, done)) in frames.iter().zip(&returns).enumerate() {
        writeln!(out, "write {n}: Ok({done}), frame {n}: {}", hex(frame))
            .expect("writes to a String");
    }
    out
}

/// The 20 byte message arriving frame by frame: how much the receiver holds after each, then the message.
pub fn split_receive() -> String {
    let (frames, _) = split_20();
    let mut out = String::new();
    let mut assembly = [0u8; 64];
    let mut rx = FramedRx::<U2Head, NopChecksum, NopTail>::new(&mut assembly);
    for (n, frame) in frames.iter().enumerate() {
        // --8<-- [start:split_stage]
        rx.stage(frame).expect("room for a frame");
        rx.reassemble();
        // --8<-- [end:split_stage]
        match rx.message() {
            Some((user_kind, message)) => writeln!(
                out,
                "frame {n}: message of {} bytes, user kind {user_kind}: {}",
                message.len(),
                hex(message)
            ),
            None => writeln!(out, "frame {n}: still assembling"),
        }
        .expect("writes to a String");
    }
    out
}

/// A 10 byte message over 8 byte frames, then a 1 byte message of user kind 1 behind its end.
fn split_then_small() -> Vec<Vec<u8>> {
    let mut buf = [0u8; 8];
    let mut tx = Tx::<U2Head, NopChecksum, NopTail>::new(&mut buf);
    let mut frames = Vec::new();
    while !tx.write(0, &counting(10)).expect("fits a head") {
        let len = tx.flush();
        frames.push(tx.buf()[..len].to_vec());
    }
    assert!(tx.write(1, &[0x55]).expect("fits a head"));
    let len = tx.flush();
    frames.push(tx.buf()[..len].to_vec());
    frames
}

/// Frame `n` (0 or 1) of the split message with a small one behind its end.
pub fn split_small(n: usize) -> String {
    frame_fence::<NopChecksum, NopTail, NopPrefix>(&split_then_small()[n], "")
}

/// The framer's checksum and tail of the book's hand-rolled example, for the frames below.
const CRC8: &str = "CRC-8 of the head and message";

/// Two `Full` messages with a tail after each.
pub fn marked_small() -> String {
    let mut buf = [0u8; 16];
    let mut tx = MarkedTx::new(&mut buf);
    assert!(tx.write(0, &[1, 2, 3, 4]).expect("fits"));
    assert!(tx.write(1, &[0x11, 0x12]).expect("fits"));
    let len = tx.flush();
    frame_fence::<crate::Crc8, EndMarker, NopPrefix>(&tx.buf()[..len], CRC8)
}

/// The 20 byte message over 8 byte frames with the CRC-8 and the end marker.
fn marked_split_frames(len: u8) -> Vec<Vec<u8>> {
    let mut buf = [0u8; 8];
    let mut tx = MarkedTx::new(&mut buf);
    let (frames, _) = split_frames(&mut tx, &counting(len));
    let mut assembly = [0u8; 64];
    let mut rx = MarkedRx::new(&mut assembly);
    let mut got = None;
    for frame in &frames {
        rx.stage(frame).expect("room for a frame");
        rx.reassemble();
        if let Some((_, message)) = rx.message() {
            got = Some(message.to_vec());
        }
    }
    assert_eq!(got, Some(counting(len)), "the framer reads its own frames");
    frames
}

/// Frame `n` of the 20 byte message with a CRC-8 and an end marker.
pub fn marked_split(n: usize) -> String {
    frame_fence::<crate::Crc8, EndMarker, NopPrefix>(&marked_split_frames(20)[n], CRC8)
}

/// Frame `n` of a 12 byte message with a CRC-8 and an end marker: the end would not fit one frame earlier.
pub fn marked_twelve(n: usize) -> String {
    frame_fence::<crate::Crc8, EndMarker, NopPrefix>(&marked_split_frames(12)[n], CRC8)
}

/// Frame `n` of the 20 byte message over 8 byte frames with a frame prefix.
pub fn prefixed_split(n: usize) -> String {
    let mut buf = [0u8; 8];
    let mut tx = Tx::<U2Head, NopChecksum, NopTail, SeqPrefix>::new(&mut buf);
    let (frames, _) = split_frames(&mut tx, &counting(20));
    frame_fence::<NopChecksum, NopTail, SeqPrefix>(&frames[n], "")
}

/// The small messages in the first frame of a session, behind a prefix.
pub fn prefixed_small() -> String {
    let mut buf = [0u8; 16];
    let mut tx = Tx::<U2Head, NopChecksum, NopTail, SeqPrefix>::new(&mut buf);
    assert!(tx.write(0, &[0x01, 0x02, 0x03, 0x04]).expect("fits"));
    let len = tx.flush();
    frame_fence::<NopChecksum, NopTail, SeqPrefix>(&tx.buf()[..len], "")
}

/// The UDP frames of a 3 byte and a 12 byte message over 12 byte frames.
fn udp_frames() -> Vec<Vec<u8>> {
    let mut buf = [0u8; 12];
    let mut tx = FramingTx::<UdpFraming>::new(&mut buf);
    let mut frames = Vec::new();
    for bytes in [counting(3), counting(12)] {
        let (kind, payload) = Message::Data {
            channel: 0,
            bytes: &bytes,
        }
        .encode(&mut [])
        .expect("data needs no scratch");
        while !tx.write(kind, payload).expect("fits a head") {
            let len = tx.flush();
            frames.push(tx.buf()[..len].to_vec());
        }
    }
    let len = tx.flush();
    frames.push(tx.buf()[..len].to_vec());
    frames
}

/// Frame `n` of the UDP example: a prefix, a CRC-32 on every message.
pub fn udp(n: usize) -> String {
    type C = <UdpFraming as Framing>::Checksum;
    frame_fence::<C, NopTail, SeqPrefix>(&udp_frames()[n], "CRC-32 of the prefix, head and message")
}
