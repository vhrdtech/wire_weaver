//! The firmware's side: the three outputs of `flash_budget_api`'s board, armed through the trait `Arming` or not, and
//! the packets of its medium.

use core::cell::RefCell;

use static_cell::{ConstStaticCell, StaticCell};
use wire_weaver::prelude::*;
#[cfg(feature = "arming")]
use ww_device::arming::Arms;
use ww_device::{LinkConfig, RxBuffer};
use ww_stream::observe::ObserveLimits;

/// Bytes of a packet.
pub const PACKET_LEN: usize = 64;
/// The longest message in either direction.
pub const MESSAGE_LEN_MAX: usize = 256;
/// Packets the device sends before the host reads them.
const PACKETS_MAX: usize = 4;
/// Outputs of the board, each a level of its own.
pub const OUTPUTS: usize = 3;

#[cfg(feature = "arming")]
pub static ARMS: Arms<{ api_impl::PLACES }> = Arms::new(&api_impl::ARMING);

#[cfg(all(feature = "arming", not(feature = "use-async")))]
pub mod api_impl {
    wire_weaver::ww_codegen!(
        flash_budget_api :: ArmedBoard3 for super::Board,
        server = true, no_alloc = true, use_async = false,
        property_model = "_=get_set",
        introspect = "no_docs",
    );
}
#[cfg(all(feature = "arming", feature = "use-async"))]
pub mod api_impl {
    wire_weaver::ww_codegen!(
        flash_budget_api :: ArmedBoard3 for super::Board,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
        property_model = "_=get_set",
        introspect = "no_docs",
    );
}
#[cfg(all(not(feature = "arming"), not(feature = "use-async")))]
pub mod api_impl {
    wire_weaver::ww_codegen!(
        flash_budget_api :: Board3 for super::Board,
        server = true, no_alloc = true, use_async = false,
        property_model = "_=get_set",
        introspect = "no_docs",
    );
}
#[cfg(all(not(feature = "arming"), feature = "use-async"))]
pub mod api_impl {
    wire_weaver::ww_codegen!(
        flash_budget_api :: Board3 for super::Board,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
        property_model = "_=get_set",
        introspect = "no_docs",
    );
}

#[cfg(not(feature = "use-async"))]
use wire_weaver::prelude::BlockingEventOut as AnyEventOut;
#[cfg(feature = "use-async")]
use wire_weaver::prelude::EventOut as AnyEventOut;

/// The outputs, and what they are observed with.
pub struct Board {
    observe: &'static mut api_impl::ObserveState,
    is_on: &'static RefCell<[bool; OUTPUTS]>,
}

macro_rules! outputs {
    ($($get:ident $set:ident $number:literal),*) => {$(
        fn $set(&mut self, _cx: &mut Context<'_, impl AnyEventOut>, value: bool) -> SetResult<CommonError<'_>> {
            self.is_on.borrow_mut()[$number] = value;
            Set
        }

        fn $get(&mut self, _cx: &mut Context<'_, impl AnyEventOut>) -> GetResult<bool, CommonError<'_>> {
            Value(self.is_on.borrow()[$number])
        }
    )*};
}

impl Board {
    /// The board and its outputs, which the bench looks at.
    pub fn new() -> (Self, &'static RefCell<[bool; OUTPUTS]>) {
        static OBSERVE: StaticCell<api_impl::ObserveState> = StaticCell::new();
        static IS_ON: StaticCell<RefCell<[bool; OUTPUTS]>> = StaticCell::new();
        let is_on = IS_ON.init(RefCell::new([false; OUTPUTS]));
        let observe = api_impl::ObserveState::init(OBSERVE.uninit(), ObserveLimits::DEFAULT);
        (Self { observe, is_on }, is_on)
    }

    outputs!(get_o0_on set_o0_on 0, get_o1_on set_o1_on 1, get_o2_on set_o2_on 2);

    fn get_level(
        &mut self,
        _cx: &mut Context<'_, impl AnyEventOut>,
    ) -> GetResult<i32, CommonError<'_>> {
        Value(1)
    }

    fn readings(&mut self, _cx: &mut Context<'_, impl AnyEventOut>) -> RpcResult<()> {
        RpcResult::Ready(())
    }

    fn close_readings(&mut self, _cx: &mut Context<'_, impl AnyEventOut>) {}

    fn sideband_readings(
        &mut self,
        _cx: &mut Context<'_, impl AnyEventOut>,
        sideband: ww_client_server::StreamSideband,
    ) -> Option<ww_client_server::StreamSideband> {
        Some(sideband)
    }

    fn observe_state(&mut self) -> &mut api_impl::ObserveState {
        self.observe
    }

    #[cfg(feature = "arming")]
    fn lifecycle_gate(&self) -> &wire_weaver::lifecycle::Gate {
        ARMS.gate()
    }

    #[cfg(feature = "arming")]
    fn arming(&self) -> &Arms<{ api_impl::PLACES }> {
        &ARMS
    }
}

#[cfg(not(feature = "use-async"))]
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

    #[cfg(feature = "arming")]
    fn levels(&mut self) -> Option<&mut dyn wire_weaver::lifecycle::Levels> {
        Some(self)
    }
}

#[cfg(feature = "use-async")]
impl wire_weaver::WireWeaverAsyncApiBackend for Board {
    type Medium = ();
    type Lock = wire_weaver::NoopRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        flash_budget_api::FLOOR_FULL_GID
    }

    #[cfg(feature = "arming")]
    fn levels(&mut self) -> Option<&mut dyn wire_weaver::lifecycle::Levels> {
        Some(self)
    }
}

/// The packets the device sent, for the host to read.
pub struct Packets {
    buf: [[u8; PACKET_LEN]; PACKETS_MAX],
    lens: [usize; PACKETS_MAX],
    len: usize,
}

impl Packets {
    pub const fn new() -> Self {
        Self {
            buf: [[0; PACKET_LEN]; PACKETS_MAX],
            lens: [0; PACKETS_MAX],
            len: 0,
        }
    }

    /// What was sent since [clear](Self::clear).
    pub fn iter(&self) -> impl Iterator<Item = &[u8]> {
        let sent = self.buf.iter().zip(&self.lens).take(self.len);
        sent.map(|(packet, len)| &packet[..*len])
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn push(&mut self, packet: &[u8]) -> Result<(), ()> {
        let buf = self.buf.get_mut(self.len).ok_or(())?;
        buf.get_mut(..packet.len())
            .ok_or(())?
            .copy_from_slice(packet);
        self.lens[self.len] = packet.len();
        self.len += 1;
        Ok(())
    }
}

/// The buffers of the server's link.
pub struct Buffers {
    pub frame: &'static mut [u8; PACKET_LEN],
    pub rx: &'static mut RxBuffer<PACKET_LEN, MESSAGE_LEN_MAX>,
    pub scratch: &'static mut [u8; MESSAGE_LEN_MAX],
    pub events: &'static mut [u8; MESSAGE_LEN_MAX],
}

impl Buffers {
    pub fn take() -> Self {
        static FRAME: ConstStaticCell<[u8; PACKET_LEN]> = ConstStaticCell::new([0; PACKET_LEN]);
        static RX: ConstStaticCell<RxBuffer<PACKET_LEN, MESSAGE_LEN_MAX>> =
            ConstStaticCell::new(RxBuffer::new());
        static SCRATCH: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
            ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
        static EVENTS: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
            ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
        Self {
            frame: FRAME.take(),
            rx: RX.take(),
            scratch: SCRATCH.take(),
            events: EVENTS.take(),
        }
    }
}

/// The default link, but for an answer that is sent at once: a step then has all of its costs.
pub fn config() -> LinkConfig<'static> {
    let mut config = LinkConfig::new(
        flash_budget_api::FLOOR_FULL_GID,
        flash_budget_api::FLOOR_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    config.accumulation_time = core::time::Duration::ZERO;
    config
}

/// What the firmware tells its levels when it starts.
#[cfg(feature = "arming")]
pub const START: wire_weaver::lifecycle::Start = wire_weaver::lifecycle::Start {
    cause: wire_weaver::lifecycle::ResetCause::Unknown,
    was_held: false,
};
