//! Flash and static memory of a server behind its link whose levels can be held (SRV-118), over the same server without
//! a declaration: `fw_budget --holds`. Built only, never run: the packet and the clock are opaque, so nothing of the
//! server is dropped.
#![no_main]
#![no_std]

#[path = "../quiet_panic.rs"]
mod quiet_panic;

use core::hint::black_box;
use cortex_m_rt::entry;
use static_cell::ConstStaticCell;
use wire_weaver::WireWeaverApiBackend;
use wire_weaver::prelude::*;
use ww_device::{Instant, LinkConfig, RxBuffer, blocking};
use ww_link::UsbFraming;

const PACKET_LEN: usize = 64;
const MESSAGE_LEN_MAX: usize = 128;

/// The outputs; the pins are opaque.
struct Board {
    #[cfg(feature = "holds-declared")]
    holds: &'static dyn ww_device::lifecycle::HoldTable,
}

macro_rules! outputs {
    ($($get:ident $set:ident),*) => {
        impl Board {
            $(
                #[inline(never)]
                fn $set(
                    &mut self,
                    _cx: &mut Context<'_, impl BlockingEventOut>,
                    value: bool,
                ) -> SetResult<CommonError<'_>> {
                    black_box(value);
                    Set
                }

                #[inline(never)]
                fn $get(
                    &mut self,
                    _cx: &mut Context<'_, impl BlockingEventOut>,
                ) -> GetResult<bool, CommonError<'_>> {
                    Value(black_box(false))
                }
            )*
        }
    };
}

outputs!(get_o0_on set_o0_on);
#[cfg(feature = "holds-five")]
outputs!(get_o1_on set_o1_on, get_o2_on set_o2_on, get_o3_on set_o3_on, get_o4_on set_o4_on);

macro_rules! server {
    ($root:ident) => {
        wire_weaver::ww_codegen!(
            flash_budget_api :: $root for super::Board,
            server = true, no_alloc = true, use_async = false,
            property_model = "_=get_set",
            introspect = "no_docs",
        );
    };
}

mod api_impl {
    #[cfg(all(feature = "holds-declared", feature = "holds-five"))]
    server!(Held5);
    #[cfg(all(feature = "holds-declared", not(feature = "holds-five")))]
    server!(Held1);
    #[cfg(all(not(feature = "holds-declared"), feature = "holds-five"))]
    server!(Outputs5);
    #[cfg(all(not(feature = "holds-declared"), not(feature = "holds-five")))]
    server!(Outputs1);
}

#[cfg(feature = "holds-declared")]
impl Board {
    fn lifecycle_gate(&self) -> &wire_weaver::lifecycle::Gate {
        self.holds.gate()
    }
}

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

#[entry]
fn main() -> ! {
    static TX_FRAME: ConstStaticCell<[u8; PACKET_LEN]> = ConstStaticCell::new([0; PACKET_LEN]);
    static RX: ConstStaticCell<RxBuffer<PACKET_LEN, MESSAGE_LEN_MAX>> =
        ConstStaticCell::new(RxBuffer::new());
    static SCRATCH: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
        ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
    static EVENTS: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
        ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
    let config = LinkConfig::new(
        flash_budget_api::FLOOR_FULL_GID,
        flash_budget_api::FLOOR_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let server = blocking::Server::new(
        config,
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
        static HOLDS: Holds<{ api_impl::PLACES }, BYTES> = Holds::new();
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
