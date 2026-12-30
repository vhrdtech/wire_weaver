//! The medium of a sketch.

use static_cell::{ConstStaticCell, StaticCell};
use ww_device::blocking::PacketSink;
use ww_device::{Instant, LinkConfig, RxBuffer};

use crate::beside::Running;

/// Bytes of the longest packet of a [Port]: a full-speed USB endpoint's.
pub const PACKET_LEN_MAX: usize = 64;

/// Bytes of the longest request and reply.
pub const MESSAGE_LEN: usize = 256;

/// The medium a sketch is served on: packets both ways and the time, all without waiting for a client.
///
/// # Contract
///
/// - Everything but [start](Self::start) is called from [poll](crate::poll), in whatever context that runs.
/// - Its [PacketSink] may wait for room while a client reads, and fails 50 ms after the client stopped: the link goes
///   down and clients connect again. Nothing else is sent before that, so a client that is gone costs this once.
///   [write_packet](PacketSink::write_packet) gets at most [PACKET_LEN_MAX] bytes.
/// - Received packets are kept between two polls, by the hardware or an interrupt of the port's own.
/// - Each type of port has one [Home], a `static` inside its [home](Self::home).
pub trait Port: PacketSink + Send + Sized + 'static {
    /// Called once by [Sketch::start](crate::Sketch::start), before any of the others, with the API that is served from
    /// now on: a USB device tells its name, version and hash to hosts that list devices, and connects only here.
    fn start(&mut self, api: &LinkConfig<'static>) {
        _ = api;
    }

    /// The time since any fixed moment. It never goes back.
    fn now(&mut self) -> Instant;

    /// Whether a host may be there: USB is configured. Always true for a medium that can't tell.
    fn is_connected(&mut self) -> bool;

    /// The next packet received, copied into `packet`, and its length. `None` when there is none; it never waits.
    fn read_packet(&mut self, packet: &mut [u8; PACKET_LEN_MAX]) -> Option<usize>;

    /// Tells what a poll runs in from what runs beside it, so that [App::delay_ms](crate::App::delay_ms) inside a
    /// poll returns instead of waiting for its own end: equal numbers for code that can only interrupt or be
    /// interrupted by each other, different ones for code that runs at the same time.
    ///
    /// By default a thread on a PC and the same number everywhere on a board. The port of a chip whose two cores both
    /// use the sketch gives the number of the core.
    fn context(&self) -> fn() -> usize {
        here
    }

    /// Where the server on this port lives:
    ///
    /// ```ignore
    /// static HOME: Home<MyPort> = Home::new();
    /// &HOME
    /// ```
    fn home() -> &'static Home<Self>;
}

/// The memory of a server on the port `P`, see [Port::home].
pub struct Home<P: Port> {
    pub(crate) buffers: ConstStaticCell<Buffers>,
    pub(crate) running: StaticCell<Running<P>>,
}

/// The buffers of a server.
pub(crate) struct Buffers {
    pub tx_frame: [u8; PACKET_LEN_MAX],
    pub rx: RxBuffer<PACKET_LEN_MAX, MESSAGE_LEN>,
    pub scratch: [u8; MESSAGE_LEN],
    pub events: [u8; MESSAGE_LEN],
}

impl<P: Port> Home<P> {
    /// Empty: it takes RAM and no flash.
    pub const fn new() -> Self {
        Home {
            buffers: ConstStaticCell::new(Buffers {
                tx_frame: [0; PACKET_LEN_MAX],
                rx: RxBuffer::new(),
                scratch: [0; MESSAGE_LEN],
                events: [0; MESSAGE_LEN],
            }),
            running: StaticCell::new(),
        }
    }
}

impl<P: Port> Default for Home<P> {
    fn default() -> Self {
        Self::new()
    }
}

/// The only context of a board with one core.
#[cfg(not(feature = "std"))]
pub(crate) fn here() -> usize {
    0
}

/// The thread, by the address of a byte of its own.
#[cfg(feature = "std")]
pub(crate) fn here() -> usize {
    std::thread_local! {
        static BYTE: u8 = const { 0 };
    }
    BYTE.with(|byte| core::ptr::from_ref(byte).addr())
}
