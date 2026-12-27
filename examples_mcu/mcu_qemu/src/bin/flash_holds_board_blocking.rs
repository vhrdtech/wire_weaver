//! Flash and static memory of holds (SRV-118) and of levels armed through the trait `Arming` (SRV-122), in the firmware
//! of `qemu-flash-holds-board` with one blocking server instead of two async ones. Built only, never run: the packets
//! and the clock are opaque, so nothing is dropped.
#![no_main]
#![no_std]

#[path = "../quiet_panic.rs"]
mod quiet_panic;

use core::hint::black_box;

use cortex_m_rt::entry;
use static_cell::{ConstStaticCell, StaticCell};
use wire_weaver::WireWeaverApiBackend;
use wire_weaver::prelude::*;
use ww_device::{Instant, LinkConfig, RxBuffer, blocking};
use ww_link::UsbFraming;
use ww_stream::observe::ObserveLimits;

const PACKET_LEN: usize = 64;
const MESSAGE_LEN_MAX: usize = 256;
#[cfg(feature = "holds-declared")]
const SERVERS: usize = 1;

/// The bytes of a part of the table, 0 when it is left out.
#[cfg(feature = "holds-declared")]
const fn len_unless(is_left_out: bool, len: usize) -> usize {
    if is_left_out { 0 } else { len }
}

#[cfg(feature = "holds-declared")]
static HOLDS: ww_device::lifecycle::Holds<
    { api_impl::PLACES },
    {
        len_unless(
            cfg!(feature = "holds-no-values"),
            ww_device::lifecycle::VALUES_LEN,
        )
    },
    SERVERS,
    {
        len_unless(
            cfg!(feature = "holds-no-report"),
            ww_device::lifecycle::FAILED_LEN,
        )
    },
> = ww_device::lifecycle::Holds::new();

#[cfg(feature = "arming")]
static HOLDS: ww_device::arming::Arms<{ api_impl::PLACES }> =
    ww_device::arming::Arms::new(&api_impl::ARMING);

/// The outputs and what they are observed with; the pins are opaque.
struct Board {
    observe: &'static mut api_impl::ObserveState,
}

mod api_impl {
    #[cfg(not(any(feature = "holds-declared", feature = "arming")))]
    wire_weaver::ww_codegen!(
        flash_budget_api :: Board3 for super::Board,
        server = true, no_alloc = true, use_async = false,
        property_model = "_=get_set",
        introspect = "no_docs",
        medium = "u8",
    );
    #[cfg(feature = "holds-declared")]
    wire_weaver::ww_codegen!(
        flash_budget_api :: HeldBoard3 for super::Board,
        server = true, no_alloc = true, use_async = false,
        property_model = "_=get_set",
        introspect = "no_docs",
        medium = "u8",
    );
    #[cfg(all(feature = "arming", not(feature = "arming-no-state")))]
    wire_weaver::ww_codegen!(
        flash_budget_api :: ArmedBoard3 for super::Board,
        server = true, no_alloc = true, use_async = false,
        property_model = "_=get_set",
        introspect = "no_docs",
        medium = "u8",
    );
    #[cfg(feature = "arming-no-state")]
    wire_weaver::ww_codegen!(
        flash_budget_api :: ArmedBoard3 for super::Board,
        server = true, no_alloc = true, use_async = false,
        property_model = "_=get_set",
        introspect = "no_docs",
        medium = "u8",
        omit = ["o0.arming.state", "o1.arming.state", "o2.arming.state"],
    );
}

macro_rules! outputs {
    ($($get:ident $set:ident),*) => {$(
        #[inline(never)]
        fn $set(
            &mut self,
            _cx: &mut Context<'_, impl BlockingEventOut, u8>,
            value: bool,
        ) -> SetResult<CommonError<'_>> {
            black_box(value);
            Set
        }

        #[inline(never)]
        fn $get(&mut self, _cx: &mut Context<'_, impl BlockingEventOut, u8>) -> GetResult<bool, CommonError<'_>> {
            Value(black_box(false))
        }
    )*};
}

impl Board {
    outputs!(get_o0_on set_o0_on, get_o1_on set_o1_on, get_o2_on set_o2_on);

    #[inline(never)]
    fn get_level(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut, u8>,
    ) -> GetResult<i32, CommonError<'_>> {
        Value(black_box(1))
    }

    #[inline(never)]
    fn readings(&mut self, _cx: &mut Context<'_, impl BlockingEventOut, u8>) -> RpcResult<()> {
        black_box(RpcResult::Ready(()))
    }

    #[inline(never)]
    fn close_readings(&mut self, _cx: &mut Context<'_, impl BlockingEventOut, u8>) {
        black_box(());
    }

    #[inline(never)]
    fn sideband_readings(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut, u8>,
        sideband: ww_client_server::StreamSideband,
    ) -> Option<ww_client_server::StreamSideband> {
        black_box(Some(sideband))
    }

    fn observe_state(&mut self) -> &mut api_impl::ObserveState {
        self.observe
    }

    #[cfg(any(feature = "holds-declared", feature = "arming"))]
    fn lifecycle_gate(&self) -> &wire_weaver::lifecycle::Gate {
        HOLDS.gate()
    }

    #[cfg(all(feature = "arming", not(feature = "arming-no-state")))]
    fn arming(&self) -> &ww_device::arming::Arms<{ api_impl::PLACES }> {
        &HOLDS
    }
}

impl WireWeaverApiBackend for Board {
    type Medium = u8;

    fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::BlockingEventQueue<'_>,
        medium: u8,
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
        self.process_request_from(origin, data, scratch, out, medium)
    }

    fn version(&self) -> FullVersion<'_> {
        flash_budget_api::FLOOR_FULL_GID
    }

    #[cfg(any(feature = "holds-declared", feature = "arming"))]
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
        black_box(Ok(()))
    }
}

impl blocking::LimitWait for Wire {
    fn limit_wait(&mut self, until: Option<Instant>) {
        black_box(until);
    }

    fn now(&self) -> Option<Instant> {
        black_box(Some(Instant::from_micros(0)))
    }
}

fn config() -> LinkConfig<'static> {
    LinkConfig::new(
        flash_budget_api::FLOOR_FULL_GID,
        flash_budget_api::FLOOR_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    )
}

#[entry]
fn main() -> ! {
    static OBSERVE: StaticCell<api_impl::ObserveState> = StaticCell::new();
    static FRAME: ConstStaticCell<[u8; PACKET_LEN]> = ConstStaticCell::new([0; PACKET_LEN]);
    static RX: ConstStaticCell<RxBuffer<PACKET_LEN, MESSAGE_LEN_MAX>> =
        ConstStaticCell::new(RxBuffer::new());
    static SCRATCH: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
        ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
    static EVENTS: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
        ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
    let mut board = Board {
        observe: api_impl::ObserveState::init(OBSERVE.uninit(), ObserveLimits::DEFAULT),
    };
    let server = blocking::Server::new(
        config(),
        Wire,
        FRAME.take(),
        RX.take().assembly_buf(PACKET_LEN),
        SCRATCH.take(),
        EVENTS.take(),
    )
    .with_medium(0);
    #[cfg(feature = "holds-declared")]
    let server = server.with_lifecycle(&HOLDS);
    #[cfg(feature = "arming")]
    let server = server.with_arming(&HOLDS);
    #[cfg(feature = "arming-send-limit")]
    let server = server.with_send_limit(core::time::Duration::from_millis(100));
    let mut server = server;
    let now = || Instant::from_micros(black_box(0));
    #[cfg(any(feature = "holds-declared", feature = "arming"))]
    {
        use wire_weaver::lifecycle::{ResetCause, Start};
        let start = Start {
            cause: ResetCause::Unknown,
            was_held: false,
        };
        server.on_device_start(now(), start, &mut board);
    }
    let packet = [0u8; PACKET_LEN];
    let mut buf = [0; 64];
    server.on_transport_up(now());
    loop {
        let now = now();
        black_box(server.on_packet(now, black_box(&packet), &mut board));
        black_box(server.poll(now));
        black_box(server.poll_timed(now, &mut board));
        black_box(server.poll_timeout());
        black_box(server.timed_timeout());
        black_box(board.observe.next_wake(now.as_micros()));
        let reading = flash_budget_api::Reading(black_box(1));
        let stream = api_impl::stream_data_ser();
        _ = stream.readings_send_blocking(&reading, &mut server.sink(now));
        _ = board.poll_properties(&mut server.sink(now), 0, now.as_micros(), &mut buf);
    }
}
