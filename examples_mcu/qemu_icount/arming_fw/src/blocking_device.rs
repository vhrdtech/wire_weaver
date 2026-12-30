//! The board on the blocking server.

use core::cell::RefCell;

use static_cell::ConstStaticCell;
use ww_device::timed::TimedRequests;
use ww_device::{Instant, blocking};
use ww_link::UsbFraming;

use crate::board::{Board, Buffers, OUTPUTS, PACKET_LEN, Packets, config};
use crate::host::Drive;

pub struct Wire(Packets);

impl blocking::PacketSink for &'static mut Wire {
    type Error = ();
    type Framing = UsbFraming;

    #[inline(never)]
    fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
        self.0.push(packet)
    }
}

/// The server and its board.
pub struct Device<Q> {
    server: blocking::Server<'static, &'static mut Wire, (), Q>,
    board: Board,
    is_on: &'static RefCell<[bool; OUTPUTS]>,
    now: Instant,
}

impl<Q: TimedRequests> Drive for Device<Q> {
    fn now(&self) -> Instant {
        self.now
    }

    fn set_now(&mut self, now: Instant) {
        self.now = now;
    }

    /// A packet comes in, and is answered.
    #[inline(always)]
    fn packet(&mut self, packet: &[u8; PACKET_LEN], len: usize) {
        let packet = packet.get(..len).unwrap_or_default();
        core::hint::black_box(self.server.on_packet(self.now, packet, &mut self.board));
    }

    /// What the main loop does when nothing came in: looks at the deadlines, and when to look next.
    #[inline(always)]
    fn idle(&mut self) {
        core::hint::black_box(self.server.poll_timed(self.now, &mut self.board));
        core::hint::black_box(self.server.timed_timeout());
    }

    fn plan(&mut self, _at: Instant) {}

    fn is_on(&self) -> [bool; OUTPUTS] {
        *self.is_on.borrow()
    }

    fn sent<R>(&mut self, read: impl FnOnce(&mut Packets) -> R) -> R {
        read(&mut self.server.sink_mut().0)
    }
}

/// Runs `bench` on the board after its start.
pub fn with_device() {
    static WIRE: ConstStaticCell<Wire> = ConstStaticCell::new(Wire(Packets::new()));
    let Buffers {
        frame,
        rx,
        scratch,
        events,
    } = Buffers::take();
    let rx = rx.assembly_buf(PACKET_LEN);
    let server = blocking::Server::new(config(), WIRE.take(), frame, rx, scratch, events);
    let (board, is_on) = Board::new();
    #[cfg(feature = "arming")]
    let server = server.with_arming(&crate::board::ARMS);
    let mut device = Device {
        server,
        board,
        is_on,
        now: crate::STARTED,
    };
    #[cfg(feature = "arming")]
    device
        .server
        .on_device_start(crate::STARTED, crate::board::START, &mut device.board);
    device.server.on_transport_up(crate::STARTED);
    crate::bench(device);
}
