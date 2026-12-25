//! A firmware's server of `staged_api` behind a link (API-66), shared by `qemu-staged`, which drives it, and
//! `qemu-flash-staged-link`, which weighs it: a blocking, `no_alloc` server with two shadows per array, on
//! [blocking::Server] with 64-byte packets. Everything big is a `static` set up in place.

use staged_api::{Duty, LimitError};
use static_cell::ConstStaticCell;
use wire_weaver::WireWeaverApiBackend;
use wire_weaver::prelude::*;
use ww_client_server::ResourceIndex;
use ww_device::{LinkConfig, RxBuffer, blocking};
use ww_link::UsbFraming;
use ww_si::Fixed;
use ww_si::prefix::{Deci, Milli};
use ww_si::units::{Second, Volt};

/// Bytes of a packet.
pub const PACKET_LEN: usize = 64;
/// The longest message in either direction.
pub const MESSAGE_LEN_MAX: usize = 128;
/// Packets the server sends before the host reads them.
pub const PACKETS_MAX: usize = 8;
/// Handlers that run before [PowerStage::take_applied].
const APPLIED_MAX: usize = 8;
/// Legs of the stage, as many as have a shadow.
pub const LEGS: usize = 2;

/// What a handler applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    Nothing,
    Voltage(u16),
    Limit(u16),
    Ramp(u16),
    Delay(u32, u8),
    Duty(u32, u8),
    Enabled(u32, bool),
}

/// The server's state: the shadows, and what its handlers applied since the last look.
pub struct PowerStage {
    staged: api_impl::StagedState,
    applied: [Applied; APPLIED_MAX],
    applied_len: usize,
}

impl PowerStage {
    const fn new() -> Self {
        Self {
            staged: api_impl::StagedState::new(),
            applied: [Applied::Nothing; APPLIED_MAX],
            applied_len: 0,
        }
    }

    /// What ran since the last call, in order.
    pub fn take_applied(&mut self) -> &[Applied] {
        &self.applied[..core::mem::take(&mut self.applied_len)]
    }

    fn apply(&mut self, what: Applied) {
        if let Some(slot) = self.applied.get_mut(self.applied_len) {
            *slot = what;
        }
        self.applied_len += 1;
    }

    fn staged_state(&mut self) -> &mut api_impl::StagedState {
        &mut self.staged
    }

    fn valid_indices_root_delay(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..LEGS as u32)
    }

    fn valid_indices_root_leg(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..LEGS as u32)
    }

    fn set_voltage(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: Fixed<Volt, Milli, u16>,
    ) -> SetResult<CommonError<'_>> {
        self.apply(Applied::Voltage(value.get()));
        Set
    }

    fn get_voltage(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<Fixed<Volt, Milli, u16>, CommonError<'_>> {
        Value(Fixed::new(0))
    }

    fn set_limit(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: Fixed<Volt, Milli, u16>,
    ) -> SetResult<wire_weaver::Error<'_, LimitError>> {
        self.apply(Applied::Limit(value.get()));
        Set
    }

    fn get_limit(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<Fixed<Volt, Milli, u16>, wire_weaver::Error<'_, LimitError>> {
        Value(Fixed::new(0))
    }

    fn set_ramp(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: Fixed<Second, Milli, u16>,
    ) -> SetResult<CommonError<'_>> {
        self.apply(Applied::Ramp(value.get()));
        Set
    }

    fn get_ramp(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<Fixed<Second, Milli, u16>, CommonError<'_>> {
        Value(Fixed::new(0))
    }

    fn set_delay(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ResourceIndex; 1],
        value: Fixed<Second, Deci, u8>,
    ) -> SetResult<CommonError<'_>> {
        self.apply(Applied::Delay(index_chain[0].get().0, value.get()));
        Set
    }

    fn set_leg_duty(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ResourceIndex; 1],
        value: Duty,
    ) -> SetResult<CommonError<'_>> {
        self.apply(Applied::Duty(index_chain[0].get().0, value.get()));
        Set
    }

    fn get_leg_duty(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<Duty, CommonError<'_>> {
        Value(Duty::bounded(0))
    }

    fn set_leg_enabled(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ResourceIndex; 1],
        value: bool,
    ) -> SetResult<CommonError<'_>> {
        self.apply(Applied::Enabled(index_chain[0].get().0, value));
        Set
    }

    fn get_leg_enabled(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<bool, CommonError<'_>> {
        Value(false)
    }

    fn set_fan_duty(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _value: Duty,
    ) -> SetResult<CommonError<'_>> {
        Set
    }

    fn get_fan_duty(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<Duty, CommonError<'_>> {
        Value(Duty::bounded(0))
    }
}

pub mod api_impl {
    wire_weaver::ww_codegen!(
        staged_api :: Staged for super::PowerStage,
        server = true, no_alloc = true, use_async = false,
        property_model = "_=get_set",
        omit = ["label"],
        staged_elements = 2,
        introspect = "no_docs",
    );
}

impl WireWeaverApiBackend for PowerStage {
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
        staged_api::STAGED_FULL_GID
    }
}

/// The packets the server sent, for the host to read.
pub struct Packets {
    buf: [[u8; PACKET_LEN]; PACKETS_MAX],
    lens: [usize; PACKETS_MAX],
    len: usize,
}

impl Packets {
    const fn new() -> Self {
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
}

impl blocking::PacketSink for &'static mut Packets {
    type Error = ();
    type Framing = UsbFraming;

    #[inline(never)]
    fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
        let buf = self.buf.get_mut(self.len).ok_or(())?;
        buf.get_mut(..packet.len())
            .ok_or(())?
            .copy_from_slice(packet);
        self.lens[self.len] = packet.len();
        self.len += 1;
        Ok(())
    }
}

impl blocking::LimitWait for &'static mut Packets {
    /// Nothing to limit: a packet is copied to memory.
    fn limit_wait(&mut self, _until: Option<ww_device::Instant>) {}

    fn now(&self) -> Option<ww_device::Instant> {
        None
    }
}

/// The server on its link, before a queue is given to it.
pub type LinkServer = blocking::Server<'static, &'static mut Packets>;

/// The server on its link and the state it serves.
pub fn link_server() -> (LinkServer, &'static mut PowerStage) {
    static TX_FRAME: ConstStaticCell<[u8; PACKET_LEN]> = ConstStaticCell::new([0; PACKET_LEN]);
    static RX: ConstStaticCell<RxBuffer<PACKET_LEN, MESSAGE_LEN_MAX>> =
        ConstStaticCell::new(RxBuffer::new());
    static SCRATCH: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
        ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
    static EVENTS: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
        ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
    static SENT: ConstStaticCell<Packets> = ConstStaticCell::new(Packets::new());
    static STAGE: ConstStaticCell<PowerStage> = ConstStaticCell::new(PowerStage::new());

    let config = LinkConfig::new(
        staged_api::STAGED_FULL_GID,
        staged_api::STAGED_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let server = blocking::Server::new(
        config,
        SENT.take(),
        TX_FRAME.take(),
        RX.take().assembly_buf(PACKET_LEN),
        SCRATCH.take(),
        EVENTS.take(),
    );
    (server, STAGE.take())
}
