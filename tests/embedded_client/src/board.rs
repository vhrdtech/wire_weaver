//! The device the clients call, and the client under test.

use embedded_client_api::{
    BLOCK_LEN_MAX, BOARD_FULL_GID, BOARD_WIRE_VERSION, Block, Brightness, InputId, LimitError,
    MeasureError, Voltage,
};
use tests_common::blocking_line::{Medium, Packets, Sim};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::Error as ShrinkWrapError;
use wire_weaver::ww_version::{FullVersion, WireVersion};
use wire_weaver::{BlockingEventQueue, CallContext, WireWeaverApiBackend};
use ww_client_server::ResourceIndex;
use ww_device::client::blocking::Buffers;
use ww_si::{Bytes, Millis};

use embedded::{MESSAGE_LEN, MainMcu};

/// The generated client.
pub mod embedded {
    wire_weaver::ww_codegen!(
        embedded_client_api :: Board for MainMcu,
        client = "embedded", use_async = false,
    );
}

/// The device's state.
pub struct Board {
    greeting: String,
    stored: (Bytes<u32>, Vec<u8>),
    label: String,
    limit: Voltage,
    pub brightness: Brightness,
    pub ramp: Millis<u16>,
    outputs: [Voltage; 2],
    alarms: [Voltage; 2],
    staged: api_impl::StagedState,
}

impl Board {
    pub fn new() -> Self {
        Self {
            greeting: String::new(),
            stored: (Bytes::new(0), vec![]),
            label: "main".into(),
            limit: Voltage::new(3300),
            brightness: Brightness::bounded(0),
            ramp: Millis::new(0),
            outputs: [Voltage::new(0); 2],
            alarms: [Voltage::new(0); 2],
            staged: api_impl::StagedState::new(),
        }
    }

    fn staged_state(&mut self) -> &mut api_impl::StagedState {
        &mut self.staged
    }

    fn valid_indices_root_channel(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..2)
    }

    fn ping(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
        Ready(())
    }

    fn greet(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        name: MaxLen<&'_ str, 16>,
    ) -> RpcResult<MaxLen<&'_ str, 32>> {
        self.greeting = format!("hello {}", *name);
        Ready(MaxLen::new_unchecked(&self.greeting))
    }

    fn measure(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        input: InputId,
    ) -> RpcResult<Result<Voltage, wire_weaver::Error<'_, MeasureError>>> {
        Ready(match input.0 {
            0 => Ok(Voltage::new(1234)),
            1 => Err(CommonError::InUse {
                by: Detail::text("ADC1"),
            }
            .into()),
            _ => Err(MeasureError::NoInput.into()),
        })
    }

    fn calibrate(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> RpcResult<Result<(), CommonError<'_>>> {
        Ready(Err(CommonError::Busy))
    }

    fn store(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        offset: Bytes<u32>,
        data: MaxLen<RefVec<'_, u8>, BLOCK_LEN_MAX>,
    ) -> RpcResult<Bytes<u32>> {
        self.stored = (offset, data.as_slice().to_vec());
        Ready(Bytes::new(data.len() as u32))
    }

    fn load(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<Block<'_>> {
        let (offset, data) = &self.stored;
        Ready(Block {
            offset: *offset,
            data: MaxLen::new_unchecked(RefVec::new_bytes(data)),
        })
    }

    fn self_test(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<bool> {
        Ready(true)
    }

    fn get_label(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<MaxLen<&'_ str, 16>, CommonError<'_>> {
        Value(MaxLen::new_unchecked(&self.label))
    }

    fn set_label(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: MaxLen<&'_ str, 16>,
    ) -> SetResult<CommonError<'_>> {
        self.label = value.to_string();
        Set
    }

    fn get_limit(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<Voltage, wire_weaver::Error<'_, LimitError>> {
        Value(self.limit)
    }

    fn set_limit(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: Voltage,
    ) -> SetResult<wire_weaver::Error<'_, LimitError>> {
        if value > Voltage::new(5000) {
            return SetError(LimitError::TooHigh.into());
        }
        self.limit = value;
        Set
    }

    fn get_uptime(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<Millis<u32>, CommonError<'_>> {
        Value(Millis::new(86_400_000))
    }

    fn set_brightness(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: Brightness,
    ) -> SetResult<CommonError<'_>> {
        self.brightness = value;
        Set
    }

    fn get_ramp(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<Millis<u16>, CommonError<'_>> {
        Value(self.ramp)
    }

    fn set_ramp(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: Millis<u16>,
    ) -> SetResult<CommonError<'_>> {
        self.ramp = value;
        Set
    }

    fn get_channel_output(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index: [ResourceIndex; 1],
    ) -> GetResult<Voltage, CommonError<'_>> {
        Value(self.outputs[index[0].get().0 as usize])
    }

    fn set_channel_output(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index: [ResourceIndex; 1],
        value: Voltage,
    ) -> SetResult<CommonError<'_>> {
        self.outputs[index[0].get().0 as usize] = value;
        Set
    }

    fn channel_name(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index: [ResourceIndex; 1],
    ) -> RpcResult<MaxLen<&'_ str, 8>> {
        Ready(MaxLen::new_unchecked(
            ["OUT A", "OUT B"][index[0].get().0 as usize],
        ))
    }

    fn channel_alarm_arm(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index: [ResourceIndex; 1],
        at: Voltage,
    ) -> RpcResult<Voltage> {
        let alarm = &mut self.alarms[index[0].get().0 as usize];
        Ready(std::mem::replace(alarm, at))
    }
}

pub mod api_impl {
    wire_weaver::ww_codegen!(
        embedded_client_api :: Board for super::Board,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
        property_model = "_=get_set",
    );
}

impl WireWeaverApiBackend for Board {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut BlockingEventQueue<'_>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
    }

    fn version(&self) -> FullVersion<'_> {
        BOARD_FULL_GID
    }
}

impl tests_common::TestProcessEvents for Board {
    type Medium = ();

    fn process_request_from<'a>(
        &mut self,
        origin: &CallContext,
        bytes: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl BlockingEventOut,
        medium: (),
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, bytes, scratch, out, medium)
    }
}

/// The simulation the tests run in.
pub type World = Sim<Packets, Board>;
/// The client under test.
pub type Client<'b> = MainMcu<'b, <Packets as Medium>::Host, World>;
/// Its memory.
pub type Memory = Buffers<MESSAGE_LEN>;

/// A device that says it is of the wire version `wire`.
pub fn world_of(wire: WireVersion) -> World {
    Sim::new(
        ww_device::LinkConfig::new(
            BOARD_FULL_GID,
            wire,
            api_impl::api_hash(),
            api_impl::image_facts(),
            ww_client_server::COMPACT_VERSION,
        ),
        Board::new(),
    )
}

/// The device as it is.
pub fn world() -> World {
    world_of(BOARD_WIRE_VERSION)
}

/// Different for each call, as random bits are.
pub fn token() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0x0123_4567_89ab_cdef);
    NEXT.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed)
}

/// A client of the device in `world`, connected.
pub fn connect<'b>(world: &World, memory: &'b mut Memory) -> Client<'b> {
    MainMcu::connect(
        world.line(),
        world.clone(),
        embedded::link_config(token),
        memory,
    )
    .expect("the device answers link setup")
}
