//! The blocking half of `qemu-flash-holds`: its backend, its medium and its loop.

use super::{Board, MESSAGE_LEN_MAX, config};
use core::hint::black_box;
use static_cell::ConstStaticCell;
use wire_weaver::WireWeaverApiBackend;
use wire_weaver::prelude::*;
use ww_device::{Instant, RxBuffer, blocking};
use ww_link::UsbFraming;

const PACKET_LEN: usize = 64;

impl WireWeaverApiBackend for Board {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::BlockingEventQueue<'_>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
        self.process_request_from(origin, data, scratch, out, medium)
    }

    fn version(&self) -> FullVersion<'_> {
        flash_budget_api::FLOOR_FULL_GID
    }

    #[cfg(feature = "holds-declared")]
    fn levels(&mut self) -> Option<&mut dyn wire_weaver::lifecycle::Levels> {
        Some(self)
    }
}

/// The medium: takes every packet.
struct Wire;

impl blocking::PacketSink for Wire {
    type Error = ();
    type Framing = UsbFraming;

    #[inline(never)]
    fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
        black_box(packet);
        Ok(())
    }
}

impl blocking::LimitWait for Wire {
    /// Nothing to limit: the write is opaque and returns at once.
    fn limit_wait(&mut self, _until: Option<ww_device::Instant>) {}

    fn now(&self) -> Option<ww_device::Instant> {
        None
    }
}

/// Serves opaque packets.
pub fn run() -> ! {
    static TX_FRAME: ConstStaticCell<[u8; PACKET_LEN]> = ConstStaticCell::new([0; PACKET_LEN]);
    static RX: ConstStaticCell<RxBuffer<PACKET_LEN, MESSAGE_LEN_MAX>> =
        ConstStaticCell::new(RxBuffer::new());
    static SCRATCH: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
        ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
    static EVENTS: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
        ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
    let server = blocking::Server::new(
        config(),
        Wire,
        TX_FRAME.take(),
        RX.take().assembly_buf(PACKET_LEN),
        SCRATCH.take(),
        EVENTS.take(),
    );
    #[cfg(feature = "holds-declared")]
    let (mut server, mut board) = {
        use ww_device::lifecycle::{Holds, VALUES_LEN};
        const BYTES: usize = if cfg!(feature = "holds-no-values") {
            0
        } else {
            VALUES_LEN
        };
        static HOLDS: Holds<{ super::api_impl::PLACES }, BYTES> = Holds::new();
        (server.with_lifecycle(&HOLDS), Board { holds: &HOLDS })
    };
    #[cfg(not(feature = "holds-declared"))]
    let (mut server, mut board) = (server, Board {});
    let packet = [0u8; PACKET_LEN];
    server.on_transport_up(Instant::from_micros(black_box(0)));
    loop {
        let now = Instant::from_micros(black_box(0));
        black_box(server.on_packet(now, black_box(&packet), &mut board));
        black_box(server.poll(now));
        black_box(server.poll_timed(now, &mut board));
        black_box(server.poll_timeout());
        black_box(server.timed_timeout());
    }
}
