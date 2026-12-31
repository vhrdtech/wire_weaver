//! A serial line (UART, RS-485 between two ends, a USB-serial bridge): [ww_framer::uart] gives it whole and checked
//! packets, and [UartFraming] packs messages into them as into the packets of USB.
//!
//! The line loses bytes and nothing is sent again, as on UDP: a lost request times out, a lost event is gone.

use ww_framer::framed::U2Head;
use ww_framer::prefix::SeqPrefix;
use ww_framer::traits::{NopChecksum, NopTail};

use crate::Framing;
use crate::hello::{self, Hello};

/// Head of a message on a serial line.
pub type UartHead = U2Head;
/// None: every packet has a CRC-32 of its own ([ww_framer::uart]).
pub type UartChecksum = NopChecksum;
/// Packets don't need a delimiter of messages.
pub type UartTail = NopTail;
/// Frame counter and session epoch: a corrupted packet is dropped whole, and without the counter the pieces of two
/// split messages around the gap could be joined.
pub type UartPrefix = SeqPrefix;

/// A serial line: one frame per packet of [ww_framer::uart], see [UartHead], [UartChecksum], [UartTail],
/// [UartPrefix].
pub struct UartFraming;

impl Framing for UartFraming {
    type Head = UartHead;
    type Checksum = UartChecksum;
    type Tail = UartTail;
    type Prefix = UartPrefix;

    fn hello_frame(hello: &Hello, buf: &mut [u8; hello::HELLO_FRAME_MAX]) -> Option<usize> {
        buf[..hello::uart::FRAME_LEN].copy_from_slice(&hello::uart::frame(hello));
        Some(hello::uart::FRAME_LEN)
    }

    fn find_hello(frame: &[u8]) -> Option<Hello> {
        hello::uart::find(frame)
    }
}

/// Longest frame the host sends, so a device must take frames of this length. As short as a full-speed USB packet:
/// it is on the line for 6 ms at 115200 baud, and a device needs little RAM for it.
pub const UART_HOST_FRAME_LEN_MAX: usize = 64;

/// Longest frame a device may send, so a host must take frames of this length. The device picks its own up to this:
/// a longer one has less overhead, and costs more when a byte of it is lost.
pub const UART_DEVICE_FRAME_LEN_MAX: usize = 1024;
