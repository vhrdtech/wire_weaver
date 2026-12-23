//! The link layer and the framer by hand, on one PC and with no device: link messages packed into USB packets and
//! read back, the frozen hello of each medium, and the frame prefix of UDP finding a lost datagram.
//!
//! The book's chapters on the link layer and the framer show what [transcript] prints and the figure [frames_svg]
//! draws; `tests/it/book.rs` writes both into `docs/generated/link_tour/`.

pub mod can_wire;
pub mod wire;

use shrink_wrap::{BufReader, BufWriter};
use std::fmt::Write;
use ww_framer::crc::{Crc16Usb, Crc32IsoHdlc, CrcAlgorithm, CrcChecksum, crc_of};
use ww_framer::framed::U2Head;
use ww_framer::pieces::pieces;
use ww_framer::prefix::FrameReport;
use ww_framer::traits::MessageKind;
use ww_framer::traits::{ByteTail, Checksum, NopChecksum, NopTail, RdError, Tail, WrError};
use ww_framer::{FramedRx, Tx};
use ww_link::hello;
use ww_link::{Framing, FramingRx, FramingTx, Hello, Kind, Message, Role, UdpFraming, UsbFraming};

/// Size of a packet on a full-speed USB bus, and so of every frame [send] writes.
pub const USB_FS_PACKET: usize = 64;

/// The setup token of the example: a host picks a random, non-zero one per connection.
pub const TOKEN: u64 = 0x1122_3344_5566_7788;

/// Bytes of the example's data messages, filled with their number so a frame dump shows where each one is.
fn data(id: u8, len: usize) -> Vec<u8> {
    vec![id; len]
}

/// The messages the example sends: a request, an event, an answer too big for one packet, and a ping.
pub fn messages(payloads: &[Vec<u8>; 3]) -> [Message<'_>; 4] {
    [
        Message::Data {
            channel: 0,
            bytes: &payloads[0],
        },
        Message::Data {
            channel: 2,
            bytes: &payloads[1],
        },
        Message::Data {
            channel: 2,
            bytes: &payloads[2],
        },
        Message::Ping,
    ]
}

/// The payloads of [messages]: 12, 20 and 150 bytes.
pub fn payloads() -> [Vec<u8>; 3] {
    [data(0x11, 12), data(0x22, 20), data(0x33, 150)]
}

// --8<-- [start:send]
/// Packs `messages` into frames of `packet.len()` bytes, the endpoint's packet size, and hands each one to `out`.
///
/// # Panics
///
/// When a message is too long for the framer's heads: 16 MiB with the `very_large` feature `ww_link` turns on.
pub fn send(messages: &[Message<'_>], packet: &mut [u8], mut out: impl FnMut(&[u8])) {
    let mut tx = FramingTx::<UsbFraming>::new(packet);
    let mut scratch = [0u8; 64];
    for message in messages {
        // data comes back as it is, link control messages are serialized into `scratch`
        let (kind, payload) = message
            .encode(&mut scratch)
            .expect("scratch holds every control message");
        // `false`: the frame is full, the rest of the message goes into the next one
        while !tx.write(kind, payload).expect("the message fits a head") {
            let len = tx.flush();
            out(&tx.buf()[..len]);
        }
    }
    let len = tx.flush();
    if len > 0 {
        out(&tx.buf()[..len]);
    }
}
// --8<-- [end:send]

// --8<-- [start:receive]
/// Reads every message of one received frame, a split message once its last piece came, and returns how many
/// messages were dropped.
///
/// # Panics
///
/// When `rx`'s buffer has no room for the frame: it must hold the largest message plus one frame.
pub fn receive(
    rx: &mut FramingRx<'_, UsbFraming>,
    frame: &[u8],
    mut handle: impl FnMut(Message<'_>),
) -> usize {
    rx.stage(frame).expect("room for one more frame");
    let mut dropped = 0;
    loop {
        rx.reassemble();
        let Some((kind, payload)) = rx.message() else {
            break;
        };
        match Message::decode(kind, payload) {
            Ok(message) => handle(message),
            // a kind of a newer peer, or a payload that doesn't read: dropped, the link goes on
            Err(_) => dropped += 1,
        }
    }
    dropped
}
// --8<-- [end:receive]

/// The bytes as hex, separated by spaces.
pub fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A link message in a line: its kind and, for data, its length.
fn describe(message: &Message<'_>) -> String {
    match message {
        Message::Data { channel, bytes } => format!("Data{channel}, {} bytes", bytes.len()),
        other => format!("{:?}", other.kind()),
    }
}

/// The name of a message kind of the link layer, from a framer `user_kind`.
fn kind_name(user_kind: u8) -> String {
    Kind::from_repr(user_kind).map_or_else(|| format!("kind {user_kind}"), |k| format!("{k:?}"))
}

/// The frames [send] writes for [messages] on a full-speed USB bus.
pub fn usb_frames() -> Vec<Vec<u8>> {
    let payloads = payloads();
    let mut frames = Vec::new();
    let mut packet = [0u8; USB_FS_PACKET];
    send(&messages(&payloads), &mut packet, |f| {
        frames.push(f.to_vec())
    });
    frames
}

/// The packing part of [transcript]: each frame [send] writes, cut into its pieces, then what [receive] reads back.
pub fn packing() -> String {
    let mut out = String::new();
    let frames = usb_frames();
    for (n, frame) in frames.iter().enumerate() {
        writeln!(out, "packet {}, {} bytes", n + 1, frame.len()).expect("writes to a String");
        for piece in pieces::<
            <UsbFraming as Framing>::Head,
            <UsbFraming as Framing>::Checksum,
            <UsbFraming as Framing>::Tail,
        >(frame)
        {
            let piece = piece.expect("the framer reads its own frames");
            writeln!(
                out,
                "  {:<8} {:<5} head {:<8} payload {:>3} bytes",
                format!("{:?}", piece.kind),
                kind_name(piece.user_kind),
                hex(&frame[piece.head.clone()]),
                piece.payload.len()
            )
            .expect("writes to a String");
        }
    }
    let mut assembly = [0u8; 256 + USB_FS_PACKET];
    let mut rx = FramingRx::<UsbFraming>::new(&mut assembly);
    writeln!(out, "received").expect("writes to a String");
    for frame in &frames {
        let dropped = receive(&mut rx, frame, |m| {
            writeln!(out, "  {}", describe(&m)).expect("writes to a String");
        });
        assert_eq!(dropped, 0, "every message the example sent decodes");
    }
    out
}

/// The hello part of [transcript]: the payload of the host's hello with its fields, then its frame on each medium.
pub fn hellos() -> String {
    let mut out = String::new();
    // --8<-- [start:hello]
    let host = Hello::new(Role::Host, ww_client_server::GENERATION, TOKEN);
    let payload = host.to_bytes();
    // --8<-- [end:hello]
    let g = &host.generations;
    writeln!(
        out,
        "host hello, {} bytes: {}",
        payload.len(),
        hex(&payload)
    )
    .expect("writes to a String");
    writeln!(out, "  57 57        magic WW").expect("writes to a String");
    writeln!(out, "  48           role H, host").expect("writes to a String");
    writeln!(out, "  04           4 generations follow").expect("writes to a String");
    writeln!(out, "  {}  {g}", hex(&payload[4..8])).expect("writes to a String");
    writeln!(out, "  {}  setup token {TOKEN:#018x}", hex(&payload[8..16]))
        .expect("writes to a String");
    let frames: [(&str, Vec<u8>); 4] = [
        ("USB", hello::usb::frame(&host).to_vec()),
        ("RTT", hello::rtt::frame(&host).to_vec()),
        ("UDP", hello::udp::frame(&host).to_vec()),
        ("WebSocket", hello::ws::frame(&host).to_vec()),
    ];
    for (medium, frame) in frames {
        writeln!(out, "{medium:<9} {:>2} bytes: {}", frame.len(), hex(&frame))
            .expect("writes to a String");
    }
    let device = Hello::new(Role::Device, ww_client_server::GENERATION, TOKEN);
    writeln!(
        out,
        "device's answer on USB: {}",
        hex(&hello::usb::frame(&device))
    )
    .expect("writes to a String");
    out
}

/// What a host learns from the hello of a device whose framer is one generation newer.
pub fn mismatch() -> String {
    let ours = Hello::new(Role::Host, ww_client_server::GENERATION, TOKEN);
    let mut theirs = Hello::new(Role::Device, ww_client_server::GENERATION, TOKEN);
    theirs.generations.framer += 1;
    // --8<-- [start:mismatch]
    let found =
        hello::usb::find(&hello::usb::frame(&theirs)).expect("a hello reads at any generation");
    if let Some(m) = ours.generations.mismatch(&found.generations) {
        return format!(
            "{} generation differs: ours {}, the device's {}\n",
            m.layer.name(),
            m.ours,
            m.theirs
        );
    }
    // --8<-- [end:mismatch]
    "every generation matches\n".into()
}

/// The prefix part of [transcript]: four UDP datagrams, the second lost and the fourth received twice.
pub fn udp_prefix() -> String {
    let mut out = String::new();
    let mut buf = [0u8; 128];
    let mut tx = FramingTx::<UdpFraming>::new(&mut buf);
    let mut datagrams = Vec::new();
    for n in 1..=4u8 {
        let request = [n; 8];
        let (kind, payload) = Message::Data {
            channel: 0,
            bytes: &request,
        }
        .encode(&mut [])
        .expect("data needs no scratch");
        assert!(
            tx.write(kind, payload).expect("fits a head"),
            "8 bytes fit a datagram"
        );
        let len = tx.flush();
        datagrams.push(tx.buf()[..len].to_vec());
    }
    for (n, d) in datagrams.iter().enumerate() {
        writeln!(out, "datagram {}, {} bytes: {}", n + 1, d.len(), hex(d))
            .expect("writes to a String");
    }
    let mut assembly = [0u8; 256];
    let mut rx = FramingRx::<UdpFraming>::new(&mut assembly);
    // the second datagram is lost on the way, the fourth arrives twice
    for n in [1, 3, 4, 4] {
        let report = rx.stage(&datagrams[n - 1]).expect("room for a datagram");
        let mut got = Vec::new();
        loop {
            rx.reassemble();
            let Some((_, payload)) = rx.message() else {
                break;
            };
            got.push(payload[0]);
        }
        let shown = match report {
            FrameReport::Synced(_) => "Synced".to_string(),
            FrameReport::Gap { lost } => format!("Gap {{ lost: {lost} }}"),
            other => format!("{other:?}"),
        };
        writeln!(out, "received datagram {n}: {shown:<16} messages {got:?}")
            .expect("writes to a String");
    }
    let stats = rx.prefix_stats();
    writeln!(
        out,
        "frames {}, lost {}, duplicate {}",
        stats.frames, stats.lost, stats.duplicate
    )
    .expect("writes to a String");
    out
}

// --8<-- [start:framings]
/// CAN with the heads in the data: the bus checks each 8 byte frame, but a frame lost between the pieces of a split
/// message would go unseen, so split messages carry a CRC-16. `ww_link::CanFraming` keeps the heads in the identifier.
pub type CanTx<'a> = Tx<'a, U2Head, CrcChecksum<Crc16Usb>, NopTail>;
/// The receiving side of [CanTx]: the same head, checksum and tail.
pub type CanRx<'a> = FramedRx<'a, U2Head, CrcChecksum<Crc16Usb>, NopTail>;

/// A link over a UART: every message gets a CRC-32 and an end marker, since a byte stream checks nothing.
pub type UartTx<'a> = Tx<'a, U2Head, CrcChecksum<Crc32IsoHdlc, true>, ByteTail<0x7E>>;
// --8<-- [end:framings]

// --8<-- [start:own_crc]
/// CRC-8/AUTOSAR from the `crc` catalog, its table computed at compile time.
static CRC8_AUTOSAR: ww_crc::Crc<u8> = ww_crc::Crc::<u8>::new(&ww_crc::crc::CRC_8_AUTOSAR);

/// A checksum algorithm the framer doesn't come with.
pub struct Crc8Autosar;

impl CrcAlgorithm for Crc8Autosar {
    type Width = u8;
    fn checksum(header: &[u8], message: &[u8]) -> u8 {
        crc_of(&CRC8_AUTOSAR, header, message)
    }
}

/// A link with a one byte CRC on split messages.
pub type SmallTx<'a> = Tx<'a, U2Head, CrcChecksum<Crc8Autosar>, NopTail>;
// --8<-- [end:own_crc]

// --8<-- [start:plain]
/// The framer as USB uses it: a head before each message, no checksum, no tail, no prefix.
pub type LinkTx<'a> = Tx<'a, U2Head, NopChecksum, NopTail>;
/// The receiving side of [LinkTx].
pub type LinkRx<'a> = FramedRx<'a, U2Head, NopChecksum, NopTail>;
// --8<-- [end:plain]

/// CRC-8/SMBUS, polynomial `0x07`.
static CRC8_SMBUS: ww_crc::Crc<u8> = ww_crc::Crc::<u8>::new(&ww_crc::crc::CRC_8_SMBUS);

// --8<-- [start:hand_rolled]
/// A one byte CRC on split messages only: the medium checks whole frames, but may lose one between pieces.
pub struct Crc8;

impl Checksum for Crc8 {
    const LEN_BYTES_FULL: usize = 0;
    const LEN_BYTES_SPLIT: usize = 1;

    fn write(
        header: &[u8],
        message: &[u8],
        is_split: bool,
        wr: &mut BufWriter<'_>,
    ) -> Result<(), WrError> {
        if is_split {
            wr.write_u8(crc_of(&CRC8_SMBUS, header, message))?;
        }
        Ok(())
    }

    fn read(
        header: &[u8],
        message: &[u8],
        is_split: bool,
        rd: &mut BufReader<'_>,
    ) -> Result<(), RdError> {
        if is_split && rd.read_u8()? != crc_of(&CRC8_SMBUS, header, message) {
            return Err(RdError::ChecksumMismatch);
        }
        Ok(())
    }
}

/// The byte `0x7E` after every message.
pub struct EndMarker;

impl Tail for EndMarker {
    const LEN_BYTES: usize = 1;

    fn write(wr: &mut BufWriter<'_>) -> Result<(), WrError> {
        wr.write_u8(0x7E)?;
        Ok(())
    }

    fn read(rd: &mut BufReader<'_>) -> Result<(), RdError> {
        if rd.read_u8()? == 0x7E {
            Ok(())
        } else {
            Err(RdError::BadTail)
        }
    }
}

/// A link with both.
pub type MarkedTx<'a> = Tx<'a, U2Head, Crc8, EndMarker>;
/// The receiving side of [MarkedTx].
pub type MarkedRx<'a> = FramedRx<'a, U2Head, Crc8, EndMarker>;
// --8<-- [end:hand_rolled]

/// A 20 byte message over 8 byte CAN frames, then the same frames with one lost: the CRC of the end refuses the
/// message.
///
/// # Panics
///
/// When the framer can't write or read its own frames.
pub fn can_split() -> String {
    let mut out = String::new();
    let message: Vec<u8> = (1..=20).collect();
    let mut buf = [0u8; 8];
    let mut tx = CanTx::new(&mut buf);
    let mut frames = Vec::new();
    loop {
        let done = tx.write(0, &message).expect("20 bytes fit a head");
        let len = tx.flush();
        frames.push(tx.buf()[..len].to_vec());
        if done {
            break;
        }
    }
    for (n, f) in frames.iter().enumerate() {
        let piece = pieces::<U2Head, CrcChecksum<Crc16Usb>, NopTail>(f)
            .next()
            .expect("a frame has a piece")
            .expect("the framer reads its own frames");
        writeln!(out, "frame {}: {:<23}  {:?}", n + 1, hex(f), piece.kind)
            .expect("writes to a String");
    }
    for (label, lost) in [("all frames", None), ("frame 2 lost", Some(1))] {
        let mut assembly = [0u8; 64];
        let mut rx = CanRx::new(&mut assembly);
        let mut got = Vec::new();
        for (n, f) in frames.iter().enumerate() {
            if Some(n) == lost {
                continue;
            }
            rx.stage(f).expect("room for a frame");
            loop {
                rx.reassemble();
                let Some((_, m)) = rx.message() else { break };
                got.push(m.len());
            }
        }
        let shown = if got.is_empty() {
            "no message".to_string()
        } else {
            format!("messages of {got:?} bytes")
        };
        writeln!(out, "received, {label}: {shown}").expect("writes to a String");
    }
    let mut uart = [0u8; 32];
    let mut tx = UartTx::new(&mut uart);
    assert!(tx.write_full(0, &[0xAA; 4]).expect("fits"), "4 bytes fit");
    let len = tx.flush();
    writeln!(out, "UART, 4 bytes: {}", hex(&tx.buf()[..len])).expect("writes to a String");
    let mut small = [0u8; 8];
    let mut tx = SmallTx::new(&mut small);
    while !tx.write(0, &message).expect("fits a head") {
        tx.flush();
    }
    let len = tx.flush();
    writeln!(out, "own CRC-8, last frame: {}", hex(&tx.buf()[..len])).expect("writes to a String");
    let mut marked = [0u8; 16];
    let mut tx = MarkedTx::new(&mut marked);
    assert!(tx.write(0, &[1, 2, 3]).expect("fits"), "3 bytes fit");
    let len = tx.flush();
    let frame = tx.buf()[..len].to_vec();
    let mut assembly = [0u8; 32];
    let mut rx = MarkedRx::new(&mut assembly);
    rx.stage(&frame).expect("room for a frame");
    rx.reassemble();
    let read = rx.message().map(|(_, m)| m.to_vec());
    writeln!(
        out,
        "hand-rolled tail, 3 bytes: {}, read back {read:?}",
        hex(&frame)
    )
    .expect("writes to a String");
    let mut plain = [0u8; 16];
    let mut tx = LinkTx::new(&mut plain);
    assert!(tx.write(0, &[1, 2, 3]).expect("fits"), "3 bytes fit");
    let len = tx.flush();
    let mut assembly = [0u8; 32];
    let mut rx = LinkRx::new(&mut assembly);
    rx.stage(&tx.buf()[..len]).expect("room for a frame");
    rx.reassemble();
    writeln!(out, "plain, 3 bytes: {}", hex(&tx.buf()[..len])).expect("writes to a String");
    out
}

/// Everything the example prints: packing on USB, the hellos, a generation mismatch and the UDP prefix.
pub fn transcript() -> String {
    format!(
        "{}\n{}\n{}\n{}\n{}",
        packing(),
        hellos(),
        mismatch(),
        udp_prefix(),
        can_split()
    )
}

/// Class of a piece's box in [frames_svg]: whole messages one tint, pieces of the split one another.
fn piece_class(kind: MessageKind) -> &'static str {
    match kind {
        MessageKind::Full => "tint-blue",
        _ => "tint-amber",
    }
}

/// The figure of [packing]: each packet a row of 64 byte cells, its heads and payloads as boxes.
///
/// # Panics
///
/// When the framer can't read a frame it wrote.
pub fn frames_svg() -> String {
    const BYTE: usize = 8;
    const LEFT: usize = 90;
    const ROW: usize = 56;
    let frames = usb_frames();
    let width = LEFT + USB_FS_PACKET * BYTE + 20;
    let height = 40 + frames.len() * ROW + 30;
    let mut svg = format!(
        "<svg class=\"vz-svg\" viewBox=\"0 0 {width} {height}\" width=\"{width}\" height=\"{height}\" role=\"img\" \
         aria-labelledby=\"frames-title frames-desc\" xmlns=\"http://www.w3.org/2000/svg\">\n  \
         <title id=\"frames-title\">Messages packed into 64 byte USB packets</title>\n  \
         <desc id=\"frames-desc\">Four link messages sent over full-speed USB: a 12 byte request and a 20 byte event \
         share the first packet, a 150 byte answer starts in the rest of it, fills the next packet and ends in a \
         third one, which also carries a ping of a head alone. Each message and each piece starts with its \
         head.</desc>\n"
    );
    writeln!(
        svg,
        "  <text x=\"{LEFT}\" y=\"22\" class=\"small soft\">one cell per byte; a short box before each payload is its head</text>"
    )
    .expect("writes to a String");
    for (n, frame) in frames.iter().enumerate() {
        let y = 40 + n * ROW;
        writeln!(
            svg,
            "  <text x=\"{}\" y=\"{}\" text-anchor=\"end\" class=\"small\">packet {}</text>",
            LEFT - 10,
            y + 18,
            n + 1
        )
        .expect("writes to a String");
        writeln!(
            svg,
            "  <rect x=\"{LEFT}.5\" y=\"{y}.5\" width=\"{}\" height=\"26\" class=\"hollow dash\"/>",
            USB_FS_PACKET * BYTE
        )
        .expect("writes to a String");
        for piece in pieces::<
            <UsbFraming as Framing>::Head,
            <UsbFraming as Framing>::Checksum,
            <UsbFraming as Framing>::Tail,
        >(frame)
        {
            let piece = piece.expect("the framer reads its own frames");
            let hx = LEFT + piece.head.start * BYTE;
            let hw = piece.head.len() * BYTE;
            writeln!(
                svg,
                "  <rect x=\"{hx}.5\" y=\"{y}.5\" width=\"{hw}\" height=\"26\" class=\"tint-ink\"/>"
            )
            .expect("writes to a String");
            if !piece.payload.is_empty() {
                let px = LEFT + piece.payload.start * BYTE;
                let pw = piece.payload.len() * BYTE;
                writeln!(
                    svg,
                    "  <rect x=\"{px}.5\" y=\"{y}.5\" width=\"{pw}\" height=\"26\" class=\"{}\"/>",
                    piece_class(piece.kind)
                )
                .expect("writes to a String");
                let label = match piece.kind {
                    MessageKind::Full => format!("{} bytes", piece.payload.len()),
                    k => format!("{k:?}: {}", piece.payload.len()),
                };
                writeln!(
                    svg,
                    "  <text x=\"{}\" y=\"{}\" text-anchor=\"middle\" class=\"small\">{label}</text>",
                    px + pw / 2,
                    y + 18
                )
                .expect("writes to a String");
            }
        }
        writeln!(
            svg,
            "  <text x=\"{}\" y=\"{}\" class=\"small soft\">{} of {USB_FS_PACKET} bytes</text>",
            LEFT,
            y + 42,
            frame.len()
        )
        .expect("writes to a String");
    }
    let y = 40 + frames.len() * ROW + 8;
    writeln!(
        svg,
        "  <rect x=\"{LEFT}.5\" y=\"{y}.5\" width=\"14\" height=\"14\" class=\"tint-blue\"/>\n  \
         <text x=\"{}\" y=\"{}\" class=\"small\">whole message</text>\n  \
         <rect x=\"{}.5\" y=\"{y}.5\" width=\"14\" height=\"14\" class=\"tint-amber\"/>\n  \
         <text x=\"{}\" y=\"{}\" class=\"small\">piece of a split message</text>",
        LEFT + 20,
        y + 12,
        LEFT + 150,
        LEFT + 170,
        y + 12
    )
    .expect("writes to a String");
    svg.push_str("</svg>\n");
    svg
}
