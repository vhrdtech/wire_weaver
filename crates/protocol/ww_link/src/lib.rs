//! WireWeaver link layer: message kinds and their payloads carried over [ww_framer] frames.
//!
//! This crate is sans-IO and `no_std`: it only knows how to encode a [Message] into framer
//! messages and how to decode them back. Sending frames, timers and connection state are up to
//! the host ([wire_weaver_client](https://docs.rs/wire_weaver_client)) or device event loops.
//!
//! Frame layout is defined by [ww_framer]: each frame holds one or more link messages, each
//! prefixed with a [U2Head] carrying [Kind] as `user_kind`. Data messages use the compact 2-bit
//! user kind form, all the rest use the extended one.
#![cfg_attr(not(feature = "std"), no_std)]

use shrink_wrap::prelude::*;
use ww_framer::crc::{Crc32IsoHdlc, CrcChecksum};
use ww_framer::framed::U2Head;
use ww_framer::prefix::{FramePrefix, NopPrefix, SeqPrefix};
use ww_framer::traits::{Checksum, Head, NopChecksum, NopTail, Tail};
pub use ww_version::{ApiHashPair, CompactVersion, FullVersion, ImageFacts, WireVersion};
#[cfg(feature = "std")]
pub use ww_version::{ApiHashPairOwned, FullVersionOwned};

pub use wire_weaver::DisconnectReason;

pub mod can;
pub mod hello;
pub mod payload;
pub mod uart;
pub use can::{CanFdFraming, CanForm, CanFraming, CanId};
pub use hello::{Generations, Hello, Role};
pub use uart::{UART_DEVICE_FRAME_LEN_MAX, UART_HOST_FRAME_LEN_MAX, UartFraming};
/// The priority of [CanId] and [CONTROL_PRIORITY].
pub use wire_weaver::Priority;

/// Framer configuration of a frame based medium: both ends of a link must use the same one.
pub trait Framing {
    type Head: Head<UserKind = u8>;
    type Checksum: Checksum;
    type Tail: Tail;
    type Prefix: FramePrefix;

    /// The medium's frozen [hello] frame of `hello` in `buf`, its length; sent alone, never through the framer.
    /// None: the medium has no frozen frame yet, and the hello goes through the framer as a [Kind::Hello] message.
    fn hello_frame(hello: &Hello, buf: &mut [u8; hello::HELLO_FRAME_MAX]) -> Option<usize> {
        let _ = (hello, buf);
        None
    }

    /// The hello in a received frame, read from the medium's frozen positions before the framer sees the frame:
    /// found, the frame is the hello and nothing else. Every received frame is checked.
    fn find_hello(frame: &[u8]) -> Option<Hello> {
        let _ = frame;
        None
    }
}

/// [Framing::hello_frame] on USB: [hello::usb], no frame prefix.
fn usb_hello_frame(hello: &Hello, buf: &mut [u8; hello::HELLO_FRAME_MAX]) -> Option<usize> {
    buf[..hello::usb::FRAME_LEN].copy_from_slice(&hello::usb::frame(hello));
    Some(hello::usb::FRAME_LEN)
}

/// The head bits a frame of a [Framing] carries out of band, in the medium's metadata ([Head::OutOfBand]): `()` but
/// on CAN ([CanFraming]).
pub type OutOfBand<F> = <<F as Framing>::Head as Head>::OutOfBand;

/// [ww_framer::Tx] of a [Framing].
pub type FramingTx<'a, F> = ww_framer::Tx<
    'a,
    <F as Framing>::Head,
    <F as Framing>::Checksum,
    <F as Framing>::Tail,
    <F as Framing>::Prefix,
>;
/// [ww_framer::FramedRx] of a [Framing], with `N` slots for the senders `K` tells apart (one sender by default,
/// see [ww_framer::FramedRx#senders]).
pub type FramingRx<'a, F, K = (), const N: usize = 1> = ww_framer::FramedRx<
    'a,
    <F as Framing>::Head,
    <F as Framing>::Checksum,
    <F as Framing>::Tail,
    <F as Framing>::Prefix,
    K,
    N,
>;
/// [ww_framer::TxOwned] of a [Framing].
#[cfg(feature = "std")]
pub type FramingTxOwned<F> = ww_framer::TxOwned<
    <F as Framing>::Head,
    <F as Framing>::Checksum,
    <F as Framing>::Tail,
    <F as Framing>::Prefix,
>;
/// [ww_framer::FramedRxOwned] of a [Framing], with `N` slots for the senders `K` tells apart (one sender by
/// default, see [ww_framer::FramedRx#senders]).
#[cfg(feature = "std")]
pub type FramingRxOwned<F, K = (), const N: usize = 1> = ww_framer::FramedRxOwned<
    <F as Framing>::Head,
    <F as Framing>::Checksum,
    <F as Framing>::Tail,
    <F as Framing>::Prefix,
    K,
    N,
>;

// Framer configuration for USB
/// Framer head used by the link.
pub type UsbHead = U2Head;
/// No checksum: USB checks every packet with its own CRC and retries, and bulk endpoints deliver in order without
/// losing packets within a session (a full host just NAKs). Frames left over from a previous session are told
/// apart by the link setup token, see [Message::Hello].
pub type UsbChecksum = NopChecksum;
/// Frame based media (USB, CAN, etc.) do not need a delimiter.
pub type UsbTail = NopTail;
/// No prefix by default, see [UsbSeqFraming] for a frame counter as a diagnostic.
pub type UsbPrefix = NopPrefix;

/// USB: one frame per packet, see [UsbHead], [UsbChecksum], [UsbTail], [UsbPrefix].
pub struct UsbFraming;

impl Framing for UsbFraming {
    type Head = UsbHead;
    type Checksum = UsbChecksum;
    type Tail = UsbTail;
    type Prefix = UsbPrefix;

    fn hello_frame(hello: &Hello, buf: &mut [u8; hello::HELLO_FRAME_MAX]) -> Option<usize> {
        usb_hello_frame(hello, buf)
    }

    fn find_hello(frame: &[u8]) -> Option<Hello> {
        hello::usb::find(frame)
    }
}

/// [UsbFraming] with a [SeqPrefix] frame counter, as a diagnostic: counts lost, duplicated or reordered packets
/// (which a working USB stack never has). Off by default, host and device must both turn it on.
pub struct UsbSeqFraming;

impl Framing for UsbSeqFraming {
    type Head = UsbHead;
    type Checksum = UsbChecksum;
    type Tail = UsbTail;
    type Prefix = SeqPrefix;

    /// Without the frame counter: the hello is outside the framer.
    fn hello_frame(hello: &Hello, buf: &mut [u8; hello::HELLO_FRAME_MAX]) -> Option<usize> {
        usb_hello_frame(hello, buf)
    }

    fn find_hello(frame: &[u8]) -> Option<Hello> {
        hello::usb::find(frame)
    }
}

/// USB interface protocol (`bInterfaceProtocol`, class 0xFF, subclass 0) of a WireWeaver interface with
/// [UsbFraming]: the host picks the framing from it.
pub const USB_INTERFACE_PROTOCOL: u8 = 0x37;
/// USB interface protocol of a WireWeaver interface with [UsbSeqFraming].
pub const USB_INTERFACE_PROTOCOL_SEQ: u8 = 0x38;

/// A framing a USB device can use, and the interface protocol that tells the host about it: [UsbFraming] or
/// [UsbSeqFraming].
pub trait UsbFramingProtocol: Framing {
    /// `bInterfaceProtocol` of the WireWeaver interface.
    const INTERFACE_PROTOCOL: u8;
}

impl UsbFramingProtocol for UsbFraming {
    const INTERFACE_PROTOCOL: u8 = USB_INTERFACE_PROTOCOL;
}

impl UsbFramingProtocol for UsbSeqFraming {
    const INTERFACE_PROTOCOL: u8 = USB_INTERFACE_PROTOCOL_SEQ;
}

// USB vendor-specific descriptors every WireWeaver USB stack writes identically (`wire_weaver_usb_embassy`,
// `bedrock_usb`), so a parity test between them has one definition to check against (TR-23).

/// `bDescriptorType` of the vendor-specific descriptor carrying the USB stack crate's own name and version
/// (its wire bytes: [usb_self_id_version_descriptor]).
#[allow(
    clippy::identity_op,
    reason = "the offset is spelled out next to its sibling descriptor types"
)]
pub const CUSTOM_DESCRIPTOR_TYPE_VENDOR_SPECIFIC_SELF_ID_VERSION: u8 = 0x40 + 0;
/// `bDescriptorType` of the vendor-specific descriptor carrying the user API's crate name (`FullVersion::crate_id`,
/// as bytes, no fixed length).
pub const CUSTOM_DESCRIPTOR_TYPE_VENDOR_SPECIFIC_USER_CRATE: u8 = 0x40 + 1;
/// `bDescriptorType` of the vendor-specific descriptor carrying the user API's version (its wire bytes:
/// [usb_version_descriptor]).
pub const CUSTOM_DESCRIPTOR_TYPE_VENDOR_SPECIFIC_USER_VERSION: u8 = 0x40 + 2;

/// MS OS 2.0 `DeviceInterfaceGUIDs` every WireWeaver USB function advertises at the device and function level, so
/// Windows binds WinUSB to it without a driver install.
pub const USB_DEVICE_CLASS_GUID: &str = "{4987DAA6-F852-4B79-A4C8-8C0E0648C845}";

/// Encodes the [CUSTOM_DESCRIPTOR_TYPE_VENDOR_SPECIFIC_SELF_ID_VERSION] payload: a 4-byte ASCII tag naming the USB
/// stack crate that built the descriptors (`wire_weaver_usb_embassy` uses `*b"wwue"`), then its own
/// major.minor.patch, each saturated to `u8::MAX`. Lets a host tell which stack and version produced a device's
/// descriptors without opening its firmware.
pub const fn usb_self_id_version_descriptor(
    tag: [u8; 4],
    major: u32,
    minor: u32,
    patch: u32,
) -> [u8; 7] {
    let [major, minor, patch] = usb_version_descriptor(major, minor, patch);
    [tag[0], tag[1], tag[2], tag[3], major, minor, patch]
}

/// Encodes a [CUSTOM_DESCRIPTOR_TYPE_VENDOR_SPECIFIC_USER_VERSION] payload: major.minor.patch, each saturated to
/// `u8::MAX`.
pub const fn usb_version_descriptor(major: u32, minor: u32, patch: u32) -> [u8; 3] {
    const fn saturate(v: u32) -> u8 {
        if v > u8::MAX as u32 { u8::MAX } else { v as u8 }
    }
    [saturate(major), saturate(minor), saturate(patch)]
}

// Framer configuration for RTT (SEGGER Real-Time Transfer over a debug probe)
/// RTT is a byte stream, so only `Full` messages are used (see `Tx::write_full` in [ww_framer]).
pub type RttHead = U2Head;
/// RTT channels are ring buffers in RAM read by the debug probe: nothing gets corrupted, and
/// `NoBlockSkip` mode writes each chunk atomically, so nothing is lost mid-message either.
pub type RttChecksum = NopChecksum;
/// No delimiter, see [RttChecksum].
pub type RttTail = NopTail;

// Framer configuration for UDP: one frame per datagram
/// Datagrams keep their boundaries, so messages are packed and split as over USB.
pub type UdpHead = U2Head;
/// CRC-32 on every message, with the frame prefix and the head folded in: datagrams get lost, duplicated or
/// reordered and nothing is retried, the UDP checksum is a 16-bit sum (optional over IPv4) and Ethernet's CRC only
/// covers each hop. shrink_wrap is dense, so a flipped bit often still parses: the CRC is the real guard.
pub type UdpChecksum = CrcChecksum<Crc32IsoHdlc, true>;
/// Datagrams do not need a delimiter.
pub type UdpTail = NopTail;
/// Frame counter and session epoch: lost, duplicated, reordered and previous-session datagrams are told apart.
pub type UdpPrefix = SeqPrefix;

/// UDP: one frame per datagram, see [UdpHead], [UdpChecksum], [UdpTail], [UdpPrefix].
pub struct UdpFraming;

impl Framing for UdpFraming {
    type Head = UdpHead;
    type Checksum = UdpChecksum;
    type Tail = UdpTail;
    type Prefix = UdpPrefix;

    /// Without the frame prefix, with a CRC-32: [hello::udp].
    fn hello_frame(hello: &Hello, buf: &mut [u8; hello::HELLO_FRAME_MAX]) -> Option<usize> {
        buf[..hello::udp::FRAME_LEN].copy_from_slice(&hello::udp::frame(hello));
        Some(hello::udp::FRAME_LEN)
    }

    fn find_hello(frame: &[u8]) -> Option<Hello> {
        hello::udp::find(frame)
    }
}

/// Largest datagram payload the host sends: 1500 B Ethernet MTU - 40 B IPv6 header - 8 B UDP header, so that
/// datagrams are not fragmented over IPv4 or IPv6. A device must be able to receive datagrams of this size.
pub const UDP_MAX_DATAGRAM_LEN: usize = 1452;

/// Version of this crate, sent in [DeviceInfo::dev_link_version].
pub const LINK_VERSION: CompactVersion = CompactVersion::new(
    ww_global::WIRE_WEAVER_USB_LINK,
    parse_u32(env!("CARGO_PKG_VERSION_MAJOR")),
    parse_u32(env!("CARGO_PKG_VERSION_MINOR")),
    parse_u32(env!("CARGO_PKG_VERSION_PATCH")),
);

const fn parse_u32(s: &str) -> u32 {
    let b = s.as_bytes();
    let mut i = 0;
    let mut n = 0u32;
    while i < b.len() {
        n = n * 10 + (b[i] - b'0') as u32;
        i += 1;
    }
    n
}

/// Priority of the link's own messages (hello, link setup, pings, disconnect): urgent, as they are flushed at once
/// anyway, and on CAN they win arbitration over batched traffic.
pub const CONTROL_PRIORITY: wire_weaver::Priority = wire_weaver::Priority::URGENT;

/// How often to send [Kind::Ping] when there is no other traffic.
pub const PING_INTERVAL_MS: u64 = 3000;
/// Peer is considered gone if nothing at all was received for this long.
pub const PEER_TIMEOUT_MS: u64 = 10_000;

/// Message kinds, carried as [ww_framer] `user_kind`.
///
/// A kind says which side of a session sent the message, on every medium ([sender_of]): two peers that each serve
/// and call hold a session both ways on one link, and a message of one never reads as a message of the other.
///
/// The three data kinds split the traffic between two protocols: `ww_client_server` (one host and one device in a
/// session) has [Data0](Self::Data0) and [Data2](Self::Data2), Chorus (one node to many, no session) has
/// [Data1](Self::Data1). Their order matters on CAN: the kind stands right after the priority in the identifier
/// ([CanId]), and the lower one wins the bus. So of messages of one priority a request goes before a Chorus message,
/// and a sync or a setpoint of Chorus goes before a device's answers and streams.
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Kind {
    /// Requests: ww_client_server bytes from a host. The first data kind on CAN, so they go before what others send.
    Data0 = 0,
    /// Chorus, the bus API: a `ww_chorus::ChorusMessage`, outside of any session. A device without a Chorus node
    /// drops it. Before [Data2](Self::Data2) on CAN, so no stream delays the bus's time or a value for all nodes.
    Data1 = 1,
    /// What a server sends: ww_client_server bytes from a device, its answers, events and stream items. The last data
    /// kind on CAN: it is most of the traffic, and it can wait.
    Data2 = 2,

    /// Empty message sent right before link setup and forced out immediately.
    /// If USB data toggle bits are messed up after re-connection, this ensures no useful packets are lost.
    Nop = 3,

    /// The frozen [Hello] that opens link setup, sent both ways: by the host with its [setup token](Message::Hello),
    /// by the device in answer, echoing it. Starts a new session on the device: its transmit framer drops whatever
    /// is left of the previous one.
    Hello = 4,
    /// Sent from device to host right after its [Kind::Hello] when every generation matches, with [DeviceInfo],
    /// echoing the token.
    DeviceInfo = 5,

    /// Sent from host to device with its link, client server, and user versions ([LinkSetup]).
    LinkSetup = 6,
    /// Sent from device to host to let it know that it received LinkSetup and that protocol version is compatible,
    /// echoing the token. Otherwise, Disconnect with DisconnectReason::IncompatibleVersion is sent.
    /// Guard against host starting to send before device received LinkSetup to avoid losing messages.
    LinkReady = 7,

    /// Sent by a host that sent nothing else for [PING_INTERVAL_MS]. A device sends [Kind::DevicePing].
    Ping = 8,

    /// Sent from host to device, if requested by user
    GetStats = 9,
    /// Sent in response to GetStats from device side
    Stats = 10,

    /// Sent by a host to test hardware and software stack by sending lots of data back and forth. A device answers with
    /// [Kind::DeviceLoopback].
    /// Payload is two u32's in LE and then test data till the end of a message.
    /// | repeat | seq | data ... |
    ///
    /// repeat:
    /// * 0 - only count incoming packets, do not answer (used to measure host->device speed)
    /// * 1 and up - send one or more copies back (1 used to test the link integrity, more than 1 to test device-> host speed).
    Loopback = 11,

    /// Sent by a host to let the device know that the driver or application is stopping, and by a device to let the
    /// host know that it is rebooting, e.g. to perform fw update.
    ///
    /// Payload is [DisconnectReason], then the sender's [Role] byte as in the [Hello].
    Disconnect = 12,

    /// Sent by a device that sent nothing else for [PING_INTERVAL_MS].
    DevicePing = 13,
    /// A device's answer to [Kind::Loopback], the same payload with a `repeat` of 0.
    DeviceLoopback = 14,
}

impl Kind {
    pub fn from_repr(repr: u8) -> Option<Self> {
        Some(match repr {
            0 => Kind::Data0,
            1 => Kind::Data1,
            2 => Kind::Data2,
            3 => Kind::Nop,
            4 => Kind::Hello,
            5 => Kind::DeviceInfo,
            6 => Kind::LinkSetup,
            7 => Kind::LinkReady,
            8 => Kind::Ping,
            9 => Kind::GetStats,
            10 => Kind::Stats,
            11 => Kind::Loopback,
            12 => Kind::Disconnect,
            13 => Kind::DevicePing,
            14 => Kind::DeviceLoopback,
            _ => return None,
        })
    }
}

/// The side that sent a message, read from its kind and, for a hello and a disconnect, its role byte.
///
/// Each side of a session drops what its own side sent before it looks further: such a message belongs to the session
/// the other way, and neither opens this one nor keeps it alive. `None` for a message of no session
/// ([Kind::Data1], [Kind::Nop]), of an unknown kind or with an unknown role.
pub fn sender_of(user_kind: u8, payload: &[u8]) -> Option<Role> {
    match Kind::from_repr(user_kind)? {
        Kind::Data0 | Kind::LinkSetup | Kind::Ping | Kind::GetStats | Kind::Loopback => {
            Some(Role::Host)
        }
        Kind::Data2
        | Kind::DeviceInfo
        | Kind::LinkReady
        | Kind::Stats
        | Kind::DevicePing
        | Kind::DeviceLoopback => Some(Role::Device),
        Kind::Hello => Hello::role_of(payload),
        Kind::Disconnect => payload.last().copied().and_then(Role::from_byte),
        Kind::Data1 | Kind::Nop => None,
    }
}

/// Sent from device to host after its [Kind::Hello], when every generation matched the host's.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format)),
    derive(Debug, Clone)
)]
pub struct DeviceInfo<'i> {
    /// This crate version on the device side
    pub dev_link_version: CompactVersion,
    /// E.g., ww_client_server version on the device side
    pub api_model_version: CompactVersion,
    /// User API crate version on the device side, for display: nothing decides on it, see [DeviceInfo::user_api_wire]
    pub user_api_version: FullVersion<'i>,
    /// First 8 bytes for SHA256 of ww_self bytes with and without doc comments
    pub hash: ApiHashPair<'i>,
    /// Maximum length message that device can process
    pub dev_max_message_len: u32,
    /// Configures host side to use the same value
    pub packet_accumulation_time_us: u16,
    /// The token of the host's [Kind::Hello] this answers, see [Message::Hello].
    #[default = 0]
    pub token: u64,
    /// What this firmware image chose at build time and the API doesn't show, outside [DeviceInfo::hash]. All zero
    /// from a device built before it existed: the host asks as usual, and the device's answers still decide.
    #[default = Default::default()]
    pub image_facts: ImageFacts,
    /// Wire version of the device's API root (EVO-25), what the host decides on: the same line connects, another
    /// line is refused, and `#[since]` items newer than its revision are refused before anything is sent.
    /// [DeviceInfo::user_api_version] is the crate version, for display only. `None` from a device built before it
    /// existed: a host with a generated client refuses it, a dynamic one goes on.
    #[default = None]
    pub user_api_wire: Option<WireVersion>,
    /// The device reads `ww_client_server`'s request contexts and `RequestKind::Cancel` (SRV-47), and answers with
    /// the error kinds added with them to a host whose [LinkSetup::host_model_wire] knows them. A host sends a
    /// context or a cancel only when this is set: an older reader, a firmware too, takes the context's flag for the
    /// reserved bit and reads on from the wrong place. `false` from a device built before it existed.
    #[default = false]
    pub request_context: bool,
    /// Frames of requests a host may have in flight to this device, for a medium without flow control (TR-37, CAN):
    /// what its receive FIFO holds, less what other hosts and the link's pings take. A longer request goes alone. A
    /// host doesn't limit itself at 0, as from a device built before it existed.
    #[default = 0]
    pub rx_frames: u8,
}

#[cfg(feature = "std")]
impl DeviceInfo<'_> {
    pub fn make_owned(&self) -> DeviceInfoOwned {
        DeviceInfoOwned {
            dev_link_version: self.dev_link_version,
            api_model_version: self.api_model_version,
            user_api_version: self.user_api_version.make_owned(),
            hash: self.hash.make_owned(),
            dev_max_message_len: self.dev_max_message_len,
            packet_accumulation_time_us: self.packet_accumulation_time_us,
            token: self.token,
            image_facts: self.image_facts,
            user_api_wire: self.user_api_wire,
            request_context: self.request_context,
            rx_frames: self.rx_frames,
        }
    }
}

/// Sent from host to device after receiving [DeviceInfo].
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format)),
    derive(Debug, Clone)
)]
pub struct LinkSetup<'i> {
    /// User API crate version on the host side, empty crate id for a dynamic host
    pub host_user_version: FullVersion<'i>,
    /// Maximum length message that host can process
    pub host_max_message_len: u32,
    /// The host's setup token, echoed in [Message::LinkReady]. 0 from a host built before the token existed, which
    /// the device refuses.
    #[default = 0]
    pub token: u64,
    /// Who connects (CLT-41): program, user, host, pid. `None` from a host built before it existed, or one that
    /// chose not to say. The device may log it (`ww_device`'s `DeviceLink::peer_meta`), a hub shows it.
    #[default = None]
    pub client_meta: Option<ClientMeta<'i>>,
    /// Wire version of the API root the host's client was generated from (EVO-25), what the device decides on: the
    /// same line connects, another line is refused with [DisconnectReason::IncompatibleVersion].
    /// [LinkSetup::host_user_version] is the crate version, for display only. `None` from a dynamic host (an empty
    /// crate id, it works through introspection), which every device takes, and from a host with a generated client
    /// built before it existed, which the device refuses.
    #[default = None]
    pub host_user_wire: Option<WireVersion>,
    /// Wire version of the host's `ww_client_server` (`ww_client_server::WIRE_VERSION`, SRV-47): a device answers
    /// with the error kinds this version reads, older ones get their text instead. `None` from a host built before
    /// it existed, which reads none of the kinds added since `w2.0`.
    #[default = None]
    pub host_model_wire: Option<WireVersion>,
}

/// What kind of program a client is, for lists of who holds or uses a device.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format)),
    derive(Copy, Clone, Debug, Eq, PartialEq),
    ww_repr = u8,
    future_version = Newer
)]
pub enum ClientKind {
    /// A command line tool (the default).
    Cli,
    /// A program with a window.
    Gui,
    /// A Python notebook or script through `wire_weaver_py`.
    Notebook,
    /// A long-running background program.
    Service,
    /// A ww hub forwarding for other clients.
    Hub,
    /// A test run.
    Test,
    /// A kind this version has no name for.
    Unknown,
}

/// Who a client is, sent in [LinkSetup::client_meta] and written to holder lock files. Free text is for people to
/// read (lists, logs), nothing decides on it.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format)),
    derive(Debug, Clone)
)]
pub struct ClientMeta<'i> {
    /// Program name, e.g. the executable's file name.
    pub program: &'i str,
    /// Version of the program, free text, empty if unknown.
    pub app_version: &'i str,
    /// A name the user gave this client, empty if none.
    pub label: &'i str,
    pub kind: ClientKind,
    /// Operating system process id, 0 if unknown.
    pub pid: u32,
    /// Login name of the user running the program, empty if unknown.
    pub user: &'i str,
    /// Host name of the PC running the program, empty if unknown.
    pub host: &'i str,
    /// What the program is doing with the device, e.g. "DFU update", for people.
    pub purpose: Option<&'i str>,
    /// Random number picked per client object, shared by all its connections: tells two clients of the same
    /// program and pid apart, and one client's several devices together. 0 if unknown.
    pub instance_id: u64,
}

/// Decoded link message, see [Kind] for details on each.
#[derive(Debug)]
pub enum Message<'i> {
    /// `channel` is 0..=2 ([Kind::Data0] to [Kind::Data2]): a host's requests, Chorus, what a device sends
    Data {
        channel: u8,
        bytes: &'i [u8],
    },
    Nop,
    /// The frozen hello, see [hello]. Its `token` is a random, non-zero number the host picks per connection. The
    /// device echoes it in its own hello, [DeviceInfo::token] and [Message::LinkReady], and the host drops everything
    /// that arrives before the device's hello carrying it: whatever was still on the way from a previous session (an
    /// answer already in the device's IN buffer, a half-sent message) is never taken for the new one.
    Hello(Hello),
    DeviceInfo(DeviceInfo<'i>),
    LinkSetup(LinkSetup<'i>),
    /// `token` echoes [LinkSetup::token] (`u64`, little endian), 0 (no payload) from a device built before it existed.
    LinkReady {
        token: u64,
    },
    Ping,
    GetStats,
    /// Not defined yet, raw bytes
    Stats(&'i [u8]),
    Loopback {
        repeat: u32,
        seq: u32,
        data: &'i [u8],
    },
    Disconnect {
        from: Role,
        reason: DisconnectReason,
    },
    /// A device's [Message::Ping].
    DevicePing,
    /// A device's answer to [Message::Loopback].
    DeviceLoopback {
        repeat: u32,
        seq: u32,
        data: &'i [u8],
    },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    /// `user_kind` is not a known [Kind]
    UnknownKind(u8),
    /// Payload could not be deserialized, e.g. [DeviceInfo] from a device with a different link version
    Malformed(Kind),
    /// Scratch buffer provided to [Message::encode] is too small
    ScratchTooSmall,
}

impl<'i> Message<'i> {
    pub fn kind(&self) -> Kind {
        match self {
            Message::Data { channel, .. } => match channel {
                0 => Kind::Data0,
                1 => Kind::Data1,
                _ => Kind::Data2,
            },
            Message::Nop => Kind::Nop,
            Message::Hello(_) => Kind::Hello,
            Message::DeviceInfo(_) => Kind::DeviceInfo,
            Message::LinkSetup(_) => Kind::LinkSetup,
            Message::LinkReady { .. } => Kind::LinkReady,
            Message::Ping => Kind::Ping,
            Message::GetStats => Kind::GetStats,
            Message::Stats(_) => Kind::Stats,
            Message::Loopback { .. } => Kind::Loopback,
            Message::Disconnect { .. } => Kind::Disconnect,
            Message::DevicePing => Kind::DevicePing,
            Message::DeviceLoopback { .. } => Kind::DeviceLoopback,
        }
    }

    /// Decode a message returned by the framer.
    ///
    /// Firmware is one side of its link: with [Kind::from_repr] and [payload] it links only what the other one sends.
    pub fn decode(user_kind: u8, payload: &'i [u8]) -> Result<Self, Error> {
        let kind = Kind::from_repr(user_kind).ok_or(Error::UnknownKind(user_kind))?;
        Ok(match kind {
            Kind::Data0 | Kind::Data1 | Kind::Data2 => Message::Data {
                channel: user_kind,
                bytes: payload,
            },
            Kind::Nop => Message::Nop,
            Kind::Hello => Message::Hello(payload::hello(payload)?),
            Kind::DeviceInfo => Message::DeviceInfo(payload::device_info(payload)?),
            Kind::LinkSetup => Message::LinkSetup(payload::link_setup(payload)?),
            Kind::LinkReady => Message::LinkReady {
                token: payload::link_ready(payload)?,
            },
            Kind::Ping => Message::Ping,
            Kind::GetStats => Message::GetStats,
            Kind::Stats => Message::Stats(payload),
            Kind::Loopback => {
                let (repeat, seq, data) = payload::loopback(kind, payload)?;
                Message::Loopback { repeat, seq, data }
            }
            Kind::Disconnect => {
                let (from, reason) = payload::disconnect(payload)?;
                Message::Disconnect { from, reason }
            }
            Kind::DevicePing => Message::DevicePing,
            Kind::DeviceLoopback => {
                let (repeat, seq, data) = payload::loopback(kind, payload)?;
                Message::DeviceLoopback { repeat, seq, data }
            }
        })
    }

    /// Encode this message into `(user_kind, payload)` to be passed to the framer's `write`.
    ///
    /// Payloads that are already bytes ([Message::Data], [Message::Stats]) are returned as is,
    /// others are serialized into `scratch`.
    pub fn encode<'s>(&self, scratch: &'s mut [u8]) -> Result<(u8, &'s [u8]), Error>
    where
        'i: 's,
    {
        let kind = self.kind() as u8;
        match self {
            Message::LinkSetup(setup) => {
                return Ok((kind, payload::write_link_setup(setup, scratch)?));
            }
            Message::Disconnect { from, reason } => {
                return Ok((kind, payload::write_disconnect(*from, *reason, scratch)?));
            }
            Message::DeviceInfo(info) => {
                return Ok((kind, payload::write_device_info(info, scratch)?));
            }
            Message::LinkReady { token } => {
                return Ok((kind, payload::write_link_ready(*token, scratch)?));
            }
            _ => {}
        }
        let mut wr = BufWriter::new(scratch);
        let too_small = |_| Error::ScratchTooSmall;
        match self {
            Message::Data { bytes, .. } => return Ok((kind, bytes)),
            Message::Stats(bytes) => return Ok((kind, bytes)),
            Message::Nop | Message::Ping | Message::DevicePing | Message::GetStats => {}
            // written above
            Message::LinkSetup(_)
            | Message::Disconnect { .. }
            | Message::DeviceInfo(_)
            | Message::LinkReady { .. } => {}
            Message::Hello(hello) => wr.write_raw_slice(&hello.to_bytes()).map_err(too_small)?,
            Message::Loopback { repeat, seq, data }
            | Message::DeviceLoopback { repeat, seq, data } => {
                wr.write_u32(*repeat).map_err(too_small)?;
                wr.write_u32(*seq).map_err(too_small)?;
                wr.write_raw_slice(data).map_err(too_small)?;
            }
        }
        Ok((kind, wr.finish_and_take().map_err(too_small)?))
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    fn test_meta() -> ClientMeta<'static> {
        ClientMeta {
            program: "ww",
            app_version: "0.5.1",
            label: "bench",
            kind: ClientKind::Notebook,
            pid: 4711,
            user: "roman",
            host: "pc1",
            purpose: Some("dfu"),
            instance_id: 0x0102_0304_0506_0708,
        }
    }

    /// [payload::setup_brief] gives what [payload::link_setup] gives, also from a host that sends no newer fields.
    #[test]
    fn setup_brief_reads_what_link_setup_does() {
        let version = FullVersion::new("test_api", ww_version::Version::new(1, 2, 3));
        for client_meta in [None, Some(test_meta())] {
            for host_user_wire in [None, Some(WireVersion::new(2, 3))] {
                let setup = LinkSetup {
                    host_user_version: version,
                    host_max_message_len: 1000,
                    token: 77,
                    client_meta: client_meta.clone(),
                    host_user_wire,
                    host_model_wire: Some(WireVersion::new(3, 1)),
                };
                let mut scratch = [0u8; 256];
                let bytes = payload::write_link_setup(&setup, &mut scratch).unwrap();
                for len in 0..=bytes.len() {
                    let cut = &bytes[..len];
                    let (full, brief) = (payload::link_setup(cut), payload::setup_brief(cut));
                    let Ok(full) = full else {
                        continue;
                    };
                    let brief = brief.unwrap_or_else(|e| panic!("cut to {len}: {e:?}"));
                    let name = full.host_user_version.crate_id.as_bytes();
                    assert_eq!(brief.host_user_version.crate_id, name);
                    assert_eq!(brief.host_max_message_len, full.host_max_message_len);
                    assert_eq!(brief.token, full.token);
                    assert_eq!(brief.host_user_wire, full.host_user_wire, "cut to {len}");
                }
            }
        }
        assert!(payload::setup_brief(&[]).is_err());
    }

    fn round_trip(msg: Message<'_>) {
        let mut scratch = [0u8; 256];
        let (kind, payload) = msg.encode(&mut scratch).unwrap();
        let payload = payload.to_vec();
        let decoded = Message::decode(kind, &payload).unwrap();
        assert_eq!(std::format!("{msg:?}"), std::format!("{decoded:?}"));
    }

    /// `DeviceInfo` as a device built before `image_facts` sends it (SRV-56), the fields it had then.
    #[derive_shrink_wrap(derive(Debug))]
    struct DeviceInfoBeforeFacts<'i> {
        dev_link_version: CompactVersion,
        api_model_version: CompactVersion,
        user_api_version: FullVersion<'i>,
        hash: ApiHashPair<'i>,
        dev_max_message_len: u32,
        packet_accumulation_time_us: u16,
        token: u64,
    }

    /// Both ways across the appended field: an old device reads as making no special choice, an old host reads the
    /// new message and steps over the facts.
    #[test]
    fn image_facts_across_versions() {
        let version = FullVersion::new("test", ww_version::Version::new(0, 1, 0));
        let link = CompactVersion::new(ww_global::WIRE_WEAVER_USB_LINK, 1, 2, 3);
        let mut scratch = [0u8; 256];
        let old = DeviceInfoBeforeFacts {
            dev_link_version: link,
            api_model_version: link,
            user_api_version: version,
            hash: ApiHashPair::empty(),
            dev_max_message_len: 2048,
            packet_accumulation_time_us: 1000,
            token: 7,
        };
        let mut wr = BufWriter::new(&mut scratch);
        old.ser_shrink_wrap(&mut wr).unwrap();
        let bytes = wr.finish_and_take().unwrap();
        let mut rd = BufReader::new(bytes);
        let read = DeviceInfo::des_shrink_wrap(&mut rd).unwrap();
        assert_eq!(read.token, 7);
        assert_eq!(read.image_facts, ImageFacts::default());
        assert_eq!(read.rx_frames, 0);
        assert_brief(bytes);

        let mut scratch = [0u8; 256];
        let new = DeviceInfo {
            dev_link_version: link,
            api_model_version: link,
            user_api_version: version,
            hash: ApiHashPair::empty(),
            dev_max_message_len: 2048,
            packet_accumulation_time_us: 1000,
            token: 7,
            image_facts: ImageFacts {
                no_observe_samples: true,
            },
            user_api_wire: Some(WireVersion::new(2, 3)),
            request_context: true,
            rx_frames: 3,
        };
        let mut wr = BufWriter::new(&mut scratch);
        new.ser_shrink_wrap(&mut wr).unwrap();
        let bytes = wr.finish_and_take().unwrap();
        let mut rd = BufReader::new(bytes);
        assert!(
            DeviceInfo::des_shrink_wrap(&mut rd)
                .unwrap()
                .image_facts
                .no_observe_samples
        );
        let mut rd = BufReader::new(bytes);
        let read = DeviceInfoBeforeFacts::des_shrink_wrap(&mut rd).unwrap();
        assert_eq!(read.token, 7);
        assert_brief(bytes);
    }

    /// [payload::device_brief] reads what [payload::device_info] does, and takes every message that does.
    fn assert_brief(bytes: &[u8]) {
        let info = payload::device_info(bytes).unwrap();
        let brief = payload::device_brief(bytes).unwrap();
        assert!(brief.dev_link_version == info.dev_link_version);
        assert!(brief.user_api_version == info.user_api_version);
        assert_eq!(brief.dev_max_message_len, info.dev_max_message_len);
        assert_eq!(
            brief.packet_accumulation_time_us,
            info.packet_accumulation_time_us
        );
        assert_eq!(brief.token, info.token);
        assert_eq!(brief.user_api_wire, info.user_api_wire);
        assert_eq!(brief.request_context, info.request_context);
        assert_eq!(brief.rx_frames, info.rx_frames);
        for len in 0..bytes.len() {
            let cut = &bytes[..len];
            assert!(
                payload::device_brief(cut).is_ok() || payload::device_info(cut).is_err(),
                "the first {len} bytes"
            );
        }
    }

    #[test]
    fn encode_decode() {
        round_trip(Message::Data {
            channel: 1,
            bytes: &[1, 2, 3],
        });
        round_trip(Message::Nop);
        round_trip(Message::Hello(Hello::new(
            Role::Host,
            1,
            0x0123_4567_89AB_CDEF,
        )));
        round_trip(Message::DeviceInfo(DeviceInfo {
            dev_link_version: CompactVersion::new(ww_global::WIRE_WEAVER_USB_LINK, 1, 2, 3),
            api_model_version: CompactVersion::new(ww_global::WW_CLIENT_SERVER, 0, 2, 0),
            user_api_version: FullVersion::new("test", ww_version::Version::new(0, 1, 0)),
            hash: ApiHashPair::empty(),
            dev_max_message_len: 2048,
            packet_accumulation_time_us: 1000,
            token: u64::MAX,
            image_facts: ImageFacts {
                no_observe_samples: true,
            },
            user_api_wire: Some(WireVersion::new(2, 3)),
            request_context: false,
            rx_frames: 3,
        }));
        round_trip(Message::LinkSetup(LinkSetup {
            host_user_version: FullVersion::new("test", ww_version::Version::new(0, 1, 0)),
            host_max_message_len: 4096,
            token: 7,
            client_meta: None,
            host_user_wire: Some(WireVersion::new(2, 3)),
            host_model_wire: None,
        }));
        round_trip(Message::LinkSetup(LinkSetup {
            host_user_version: FullVersion::new("test", ww_version::Version::new(0, 1, 0)),
            host_max_message_len: 4096,
            token: 7,
            client_meta: Some(test_meta()),
            host_user_wire: Some(WireVersion::new(2, 3)),
            host_model_wire: None,
        }));
        round_trip(Message::LinkReady { token: 7 });
        round_trip(Message::Ping);
        round_trip(Message::Loopback {
            repeat: 1,
            seq: 7,
            data: &[0xAA; 10],
        });
        for from in [Role::Host, Role::Device] {
            round_trip(Message::Disconnect {
                from,
                reason: DisconnectReason::RequestByUser,
            });
            round_trip(Message::Disconnect {
                from,
                reason: DisconnectReason::Other(b'H'),
            });
        }
        round_trip(Message::DevicePing);
        round_trip(Message::DeviceLoopback {
            repeat: 0,
            seq: 7,
            data: &[0xAA; 10],
        });
    }

    /// The sender of every kind, told without decoding the message.
    #[test]
    fn each_kind_tells_its_sender() {
        let host = [
            Kind::Data0,
            Kind::LinkSetup,
            Kind::Ping,
            Kind::GetStats,
            Kind::Loopback,
        ];
        let device = [
            Kind::Data2,
            Kind::DeviceInfo,
            Kind::LinkReady,
            Kind::Stats,
            Kind::DevicePing,
            Kind::DeviceLoopback,
        ];
        assert!(
            host.iter()
                .all(|&k| sender_of(k as u8, &[]) == Some(Role::Host))
        );
        assert!(
            device
                .iter()
                .all(|&k| sender_of(k as u8, &[]) == Some(Role::Device))
        );
        for kind in [Kind::Data1, Kind::Nop, Kind::Hello, Kind::Disconnect] {
            assert_eq!(sender_of(kind as u8, &[]), None);
        }
        assert_eq!(sender_of(200, &[]), None);
        for from in [Role::Host, Role::Device] {
            let mut scratch = [0u8; 16];
            let hello = Message::Hello(Hello::new(from, 1, 7));
            let (kind, payload) = hello.encode(&mut scratch).unwrap();
            assert_eq!(sender_of(kind, payload), Some(from));
            let disconnect = Message::Disconnect {
                from,
                reason: DisconnectReason::Other(3),
            };
            let (kind, payload) = disconnect.encode(&mut scratch).unwrap();
            assert_eq!(sender_of(kind, payload), Some(from));
        }
    }

    /// The reason comes first, as before link generation 2; without a readable role a disconnect is refused.
    #[test]
    fn disconnect_bytes() {
        let mut scratch = [0u8; 4];
        let message = Message::Disconnect {
            from: Role::Device,
            reason: DisconnectReason::IncompatibleVersion,
        };
        let (kind, payload) = message.encode(&mut scratch).unwrap();
        assert_eq!((kind, payload), (12, &[3, b'D'][..]));
        for payload in [&[3][..], &[3, b'X']] {
            assert!(matches!(
                Message::decode(12, payload),
                Err(Error::Malformed(Kind::Disconnect))
            ));
        }
    }

    #[test]
    fn token_bytes_and_peers_without_one() {
        let mut scratch = [0u8; 16];
        let (kind, payload) = Message::Hello(Hello::new(Role::Host, 1, 0x0102))
            .encode(&mut scratch)
            .unwrap();
        assert_eq!(kind, Kind::Hello as u8);
        assert_eq!(&payload[8..], &[0x02, 0x01, 0, 0, 0, 0, 0, 0]);
        // a host from before the hello sent the token alone: not a hello
        assert!(matches!(
            Message::decode(Kind::Hello as u8, &[0x02, 0x01, 0, 0, 0, 0, 0, 0]),
            Err(Error::Malformed(Kind::Hello))
        ));
        assert!(matches!(
            Message::decode(Kind::LinkReady as u8, &[]),
            Ok(Message::LinkReady { token: 0 })
        ));
        assert!(matches!(
            Message::decode(Kind::LinkReady as u8, &[1, 2, 3]),
            Err(Error::Malformed(Kind::LinkReady))
        ));
        // LinkSetup (and DeviceInfo) of an older peer end before the token: read as 0
        #[derive_shrink_wrap(borrowed, derive(Debug))]
        struct OldLinkSetup<'i> {
            host_user_version: FullVersion<'i>,
            host_max_message_len: u32,
        }
        let old = OldLinkSetup {
            host_user_version: FullVersion::new("test", ww_version::Version::new(0, 1, 0)),
            host_max_message_len: 4096,
        };
        let mut buf = [0u8; 64];
        let bytes = old.to_ww_bytes(&mut buf).unwrap().to_vec();
        let Ok(Message::LinkSetup(read)) = Message::decode(Kind::LinkSetup as u8, &bytes) else {
            panic!("an older LinkSetup must still decode");
        };
        assert_eq!((read.host_max_message_len, read.token), (4096, 0));
    }

    #[test]
    fn client_meta_bytes_and_older_peers() {
        // an older device reads the longer LinkSetup, a newer host reads the older one without client_meta
        #[derive_shrink_wrap(borrowed, derive(Debug))]
        struct NoMetaLinkSetup<'i> {
            host_user_version: FullVersion<'i>,
            host_max_message_len: u32,
            #[default = 0]
            token: u64,
        }
        let setup = LinkSetup {
            host_user_version: FullVersion::new("test", ww_version::Version::new(0, 1, 0)),
            host_max_message_len: 4096,
            token: 7,
            client_meta: Some(test_meta()),
            host_user_wire: Some(WireVersion::new(2, 3)),
            host_model_wire: None,
        };
        let mut buf = [0u8; 256];
        let with = setup.to_ww_bytes(&mut buf).unwrap().to_vec();
        let old = NoMetaLinkSetup::from_ww_bytes(&with).expect("an older device must read it");
        assert_eq!((old.host_max_message_len, old.token), (4096, 7));

        let without = NoMetaLinkSetup {
            host_user_version: FullVersion::new("test", ww_version::Version::new(0, 1, 0)),
            host_max_message_len: 4096,
            token: 7,
        };
        let mut buf = [0u8; 64];
        let bytes = without.to_ww_bytes(&mut buf).unwrap().to_vec();
        let Ok(Message::LinkSetup(read)) = Message::decode(Kind::LinkSetup as u8, &bytes) else {
            panic!("a LinkSetup without client_meta must still decode");
        };
        assert!(read.client_meta.is_none());
        assert_eq!(read.token, 7);
    }

    /// The wire versions are appended (EVO-25): a peer from before them reads as `None`, and reads the longer
    /// messages by stepping over them.
    #[test]
    fn wire_versions_and_older_peers() {
        #[derive_shrink_wrap(borrowed, derive(Debug))]
        struct NoWireLinkSetup<'i> {
            host_user_version: FullVersion<'i>,
            host_max_message_len: u32,
            #[default = 0]
            token: u64,
            #[default = None]
            client_meta: Option<ClientMeta<'i>>,
        }
        let setup = LinkSetup {
            host_user_version: FullVersion::new("test", ww_version::Version::new(0, 2, 0)),
            host_max_message_len: 4096,
            token: 7,
            client_meta: None,
            host_user_wire: Some(WireVersion::new(2, 3)),
            host_model_wire: None,
        };
        let mut buf = [0u8; 64];
        let with = setup.to_ww_bytes(&mut buf).unwrap().to_vec();
        let old = NoWireLinkSetup::from_ww_bytes(&with).expect("an older device must read it");
        assert_eq!(old.token, 7);
        let Ok(Message::LinkSetup(read)) = Message::decode(Kind::LinkSetup as u8, &with) else {
            panic!("LinkSetup must decode");
        };
        assert_eq!(read.host_user_wire, Some(WireVersion::new(2, 3)));

        let without = NoWireLinkSetup {
            host_user_version: FullVersion::new("test", ww_version::Version::new(0, 2, 0)),
            host_max_message_len: 4096,
            token: 7,
            client_meta: None,
        };
        let mut buf = [0u8; 64];
        let bytes = without.to_ww_bytes(&mut buf).unwrap().to_vec();
        let Ok(Message::LinkSetup(read)) = Message::decode(Kind::LinkSetup as u8, &bytes) else {
            panic!("a LinkSetup without a wire version must still decode");
        };
        assert_eq!((read.token, read.host_user_wire), (7, None));

        let info = DeviceInfo {
            dev_link_version: CompactVersion::new(ww_global::WIRE_WEAVER_USB_LINK, 1, 2, 3),
            api_model_version: CompactVersion::new(ww_global::WW_CLIENT_SERVER, 0, 2, 0),
            user_api_version: FullVersion::new("test", ww_version::Version::new(0, 2, 0)),
            hash: ApiHashPair::empty(),
            dev_max_message_len: 2048,
            packet_accumulation_time_us: 1000,
            token: 7,
            image_facts: ImageFacts::default(),
            user_api_wire: None,
            request_context: false,
            rx_frames: 3,
        };
        let mut buf = [0u8; 128];
        let bytes = info.to_ww_bytes(&mut buf).unwrap().to_vec();
        let Ok(Message::DeviceInfo(read)) = Message::decode(Kind::DeviceInfo as u8, &bytes) else {
            panic!("DeviceInfo must decode");
        };
        assert_eq!(read.user_api_wire, None);
        let mut buf = [0u8; 128];
        let bytes = DeviceInfo {
            user_api_wire: Some(WireVersion::new(3, 0)),
            ..info
        }
        .to_ww_bytes(&mut buf)
        .unwrap()
        .to_vec();
        let Ok(Message::DeviceInfo(read)) = Message::decode(Kind::DeviceInfo as u8, &bytes) else {
            panic!("DeviceInfo must decode");
        };
        assert_eq!(read.user_api_wire, Some(WireVersion::new(3, 0)));
        assert_eq!(read.rx_frames, 3);
    }

    #[test]
    fn unknown_kind() {
        assert_eq!(
            Message::decode(200, &[]).err(),
            Some(Error::UnknownKind(200))
        );
    }

    #[test]
    fn udp_crc32_is_crc32_iso_hdlc_over_header_and_message() {
        use ww_framer::crc::CrcAlgorithm;
        assert_eq!(Crc32IsoHdlc::checksum(b"", b"123456789"), 0xcbf4_3926);
        assert_eq!(Crc32IsoHdlc::checksum(b"1234", b"56789"), 0xcbf4_3926);
    }

    #[test]
    fn usb_self_id_version_descriptor_encodes_tag_and_version() {
        assert_eq!(
            usb_self_id_version_descriptor(*b"wwue", 0, 2, 0),
            [b'w', b'w', b'u', b'e', 0, 2, 0]
        );
    }

    #[test]
    fn usb_version_descriptor_saturates_at_u8_max() {
        assert_eq!(usb_version_descriptor(1, 2, 3), [1, 2, 3]);
        assert_eq!(usb_version_descriptor(300, 0, 1000), [255, 0, 255]);
    }
}
