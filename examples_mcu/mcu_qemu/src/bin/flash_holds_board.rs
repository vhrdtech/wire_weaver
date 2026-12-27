//! Flash and static memory of holds (SRV-118) in the firmware of a whole board: an API with three outputs that also
//! observes and streams, and two async servers in one task, each on a medium of its own. The levels can be held with
//! the feature `holds-declared`, or armed through the trait `Arming` (SRV-122) with `arming`; weighed over the same board without it: `fw_budget --holds`. Built only, never run:
//! the packets and the clock are opaque, so nothing of the servers is dropped.
#![no_main]
#![no_std]

#[path = "../quiet_panic.rs"]
mod quiet_panic;

use core::future::{Future, poll_fn};
use core::hint::black_box;
use core::task::{Context as TaskContext, Poll, Waker};

use cortex_m_rt::entry;
use embassy_futures::select::{Either, select};
use static_cell::{ConstStaticCell, StaticCell};
use wire_weaver::WireWeaverAsyncApiBackend;
use wire_weaver::prelude::*;
use ww_device::transport::{PacketSink, PacketSource};
use ww_device::{Clock, FramedRx, FramedTx, Instant, LinkConfig, RxBuffer, Server};
use ww_link::UsbFraming;
use ww_stream::observe::ObserveLimits;

const PACKET_LEN: usize = 64;
const MESSAGE_LEN_MAX: usize = 256;
#[cfg(feature = "holds-declared")]
const SERVERS: usize = 2;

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

/// Gives the table what a person chose for the levels, as a firmware does with the choices in its flash.
#[cfg(feature = "holds-choices")]
fn apply_choices(board: &mut Board) {
    use ww_client_server::hold::WithoutHost;
    use ww_client_server::ww_si::Millis;

    /// The key of the level and the element, whether it keeps going, and its time in ms or 0.
    struct Choice(wire_weaver::lifecycle::LevelKey, u8, bool, u32);
    static STORED: ConstStaticCell<[Choice; api_impl::PLACES]> = ConstStaticCell::new(
        [const { Choice(wire_weaver::lifecycle::LevelKey::new(0), 0, false, 0) }; api_impl::PLACES],
    );
    let stored = black_box(STORED.take());
    for level in wire_weaver::lifecycle::Levels::levels(board) {
        for Choice(_, element, keeps_going, time) in stored
            .iter()
            .filter(|choice| choice.0 == level.key && choice.1 < level.elements.get())
        {
            let Some(place) =
                wire_weaver::lifecycle::Place::new(level.first.number() as u8 + element)
            else {
                continue;
            };
            HOLDS.set_time(place, (*time != 0).then(|| Millis::new(*time)));
            HOLDS.set_without_host(
                place,
                if *keeps_going {
                    WithoutHost::KeepGoing
                } else {
                    WithoutHost::Stop
                },
            );
        }
    }
}

/// Looks at what a display of the board shows.
#[cfg(feature = "holds-shown")]
fn show_holds(now: Instant) {
    if black_box(HOLDS.open_changes()) != 0 {
        for hold in HOLDS.open_holds() {
            black_box(hold);
        }
    }
    black_box(HOLDS.last_action(now));
}

/// The outputs and what they are observed with; the pins are opaque.
struct Board {
    observe: &'static mut api_impl::ObserveState,
}

mod api_impl {
    #[cfg(feature = "holds-false")]
    wire_weaver::ww_codegen!(
        flash_budget_api :: HeldBoard3 for super::Board,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
        property_model = "_=get_set",
        introspect = "no_docs",
        medium = "u8",
        holds = false,
    );
    #[cfg(not(any(
        feature = "holds-declared",
        feature = "holds-false",
        feature = "arming"
    )))]
    wire_weaver::ww_codegen!(
        flash_budget_api :: Board3 for super::Board,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
        property_model = "_=get_set",
        introspect = "no_docs",
        medium = "u8",
    );
    #[cfg(feature = "holds-declared")]
    wire_weaver::ww_codegen!(
        flash_budget_api :: HeldBoard3 for super::Board,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
        property_model = "_=get_set",
        introspect = "no_docs",
        medium = "u8",
    );
    #[cfg(all(feature = "arming", not(feature = "arming-no-state")))]
    wire_weaver::ww_codegen!(
        flash_budget_api :: ArmedBoard3 for super::Board,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
        property_model = "_=get_set",
        introspect = "no_docs",
        medium = "u8",
    );
    #[cfg(feature = "arming-no-state")]
    wire_weaver::ww_codegen!(
        flash_budget_api :: ArmedBoard3 for super::Board,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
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
            _cx: &mut Context<'_, impl EventOut, u8>,
            value: bool,
        ) -> SetResult<CommonError<'_>> {
            black_box(value);
            Set
        }

        #[inline(never)]
        fn $get(&mut self, _cx: &mut Context<'_, impl EventOut, u8>) -> GetResult<bool, CommonError<'_>> {
            Value(black_box(false))
        }
    )*};
}

impl Board {
    outputs!(get_o0_on set_o0_on, get_o1_on set_o1_on, get_o2_on set_o2_on);

    #[inline(never)]
    fn get_level(
        &mut self,
        _cx: &mut Context<'_, impl EventOut, u8>,
    ) -> GetResult<i32, CommonError<'_>> {
        Value(black_box(1))
    }

    #[inline(never)]
    fn readings(&mut self, _cx: &mut Context<'_, impl EventOut, u8>) -> RpcResult<()> {
        black_box(RpcResult::Ready(()))
    }

    #[inline(never)]
    fn close_readings(&mut self, _cx: &mut Context<'_, impl EventOut, u8>) {
        black_box(());
    }

    #[inline(never)]
    fn sideband_readings(
        &mut self,
        _cx: &mut Context<'_, impl EventOut, u8>,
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

impl WireWeaverAsyncApiBackend for Board {
    type Medium = u8;
    type Lock = wire_weaver::NoopRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        medium: u8,
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        flash_budget_api::FLOOR_FULL_GID
    }

    #[cfg(any(feature = "holds-declared", feature = "arming"))]
    fn levels(&mut self) -> Option<&mut dyn wire_weaver::lifecycle::Levels> {
        Some(self)
    }
}

/// Waits until the peripheral is done: opaque, so every state machine around it stays.
async fn done<const MEDIUM: u8>() -> Result<(), ()> {
    poll_fn(|cx| {
        black_box((cx.waker(), MEDIUM));
        black_box(Poll::Ready(Ok(())))
    })
    .await
}

/// A medium with one host at a time.
struct Medium<const MEDIUM: u8>;

impl<const MEDIUM: u8> PacketSink for Medium<MEDIUM> {
    type Error = ();
    type Framing = UsbFraming;
    type Key = ();

    fn switch_to(&mut self, _to: ()) {}

    async fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
        black_box(packet);
        done::<MEDIUM>().await
    }
}

impl<const MEDIUM: u8> PacketSource for Medium<MEDIUM> {
    type Error = ();
    type Framing = UsbFraming;
    type Key = ();

    fn max_packet_len(&self) -> usize {
        PACKET_LEN
    }

    async fn read_packet(&mut self, buf: &mut [u8]) -> Result<(usize, ()), ()> {
        done::<MEDIUM>().await?;
        black_box(&mut *buf);
        Ok((black_box(PACKET_LEN).min(buf.len()), ()))
    }

    async fn wait_connected(&mut self) {
        _ = done::<MEDIUM>().await;
    }
}

struct OpaqueClock;

impl Clock for OpaqueClock {
    fn now(&self) -> Instant {
        Instant::from_micros(black_box(0))
    }

    async fn wait_until(&self, at: Instant) {
        poll_fn(|cx| {
            black_box((cx.waker(), at));
            black_box(Poll::Pending)
        })
        .await
    }
}

type BoardServer<const MEDIUM: u8> = Server<
    'static,
    FramedTx<'static, Medium<MEDIUM>>,
    FramedRx<'static, Medium<MEDIUM>>,
    OpaqueClock,
    u8,
>;

fn config() -> LinkConfig<'static> {
    LinkConfig::new(
        flash_budget_api::FLOOR_FULL_GID,
        flash_budget_api::FLOOR_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    )
}

macro_rules! server {
    ($medium:literal) => {{
        static FRAME: ConstStaticCell<[u8; PACKET_LEN]> = ConstStaticCell::new([0; PACKET_LEN]);
        static RX: ConstStaticCell<RxBuffer<PACKET_LEN, MESSAGE_LEN_MAX>> =
            ConstStaticCell::new(RxBuffer::new());
        static SCRATCH: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
            ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
        static EVENTS: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
            ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
        let server: BoardServer<$medium> = Server::new(
            config(),
            FramedTx::new(Medium::<$medium>, FRAME.take()),
            FramedRx::new(Medium::<$medium>, RX.take().assembly_buf(PACKET_LEN)),
            OpaqueClock,
            SCRATCH.take(),
            EVENTS.take(),
        )
        .with_medium($medium);
        #[cfg(feature = "holds-declared")]
        let server = server.with_lifecycle(&HOLDS);
        #[cfg(feature = "arming")]
        let server = server.with_arming(&HOLDS);
        #[cfg(feature = "arming-send-limit")]
        let server = server.with_send_limit(core::time::Duration::from_millis(100));
        server
    }};
}

async fn serve() {
    static OBSERVE: StaticCell<api_impl::ObserveState> = StaticCell::new();
    let mut board = Board {
        observe: api_impl::ObserveState::init(OBSERVE.uninit(), ObserveLimits::DEFAULT),
    };
    let mut a = server!(0);
    let mut b = server!(1);
    #[cfg(any(feature = "holds-declared", feature = "arming"))]
    {
        use wire_weaver::lifecycle::{ResetCause, Start};
        let start = Start {
            cause: ResetCause::Unknown,
            was_held: false,
        };
        a.on_device_start(start, &mut board).await;
        #[cfg(feature = "holds-choices")]
        apply_choices(&mut board);
    }
    let mut buf = [0; 64];
    loop {
        let now = black_box(0);
        let wake = board.observe.next_wake(now).map(Instant::from_micros);
        match select(a.wait_until(wake), b.wait_until(wake)).await {
            Either::First(ready) => {
                black_box(a.handle(ready, &mut board).await);
            }
            Either::Second(ready) => {
                black_box(b.handle(ready, &mut board).await);
            }
        }
        #[cfg(feature = "holds-shown")]
        show_holds(Instant::from_micros(now));
        let reading = flash_budget_api::Reading(black_box(1));
        let stream = api_impl::stream_data_ser();
        _ = stream.readings_send(&reading, &mut a.sink()).await;
        _ = stream.readings_send(&reading, &mut b.sink()).await;
        _ = board.poll_properties(&mut a.sink(), 0, now, &mut buf).await;
        _ = board.poll_properties(&mut b.sink(), 1, now, &mut buf).await;
    }
}

#[entry]
fn main() -> ! {
    let mut task = core::pin::pin!(serve());
    loop {
        _ = black_box(
            task.as_mut()
                .poll(&mut TaskContext::from_waker(black_box(Waker::noop()))),
        );
    }
}
