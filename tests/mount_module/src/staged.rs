//! The power stage of `staged_api` as a module: its `#[staged]` values wait in the module for a commit.

use std::sync::{Arc, Mutex};

use staged_api::{Duty, LimitError};
use wire_weaver::prelude::*;
use ww_client_server::ResourceIndex;
use ww_device::mount::Linked;
use ww_si::Fixed;
use ww_si::prefix::{Deci, Milli};
use ww_si::units::{Second, Volt};

type Voltage = Fixed<Volt, Milli, u16>;

/// The voltages the handlers applied, for the test.
pub type Applied = Arc<Mutex<Vec<u16>>>;

pub struct Stage {
    staged: api_impl::StagedState,
    applied: Applied,
    voltage: Voltage,
    ramp: Fixed<Second, Milli, u16>,
    leg_duty: [Duty; 1],
    fan_duty: Duty,
}

impl Stage {
    pub fn linked(applied: Applied) -> Linked<Stage> {
        Linked {
            server: Stage {
                staged: api_impl::StagedState::new(),
                applied,
                voltage: Fixed::new(0),
                ramp: Fixed::new(0),
                leg_duty: [Duty::bounded(0)],
                fan_duty: Duty::bounded(0),
            },
            model: &api_impl::WW_SELF_BYTES_NO_DOCS,
        }
    }

    fn staged_state(&mut self) -> &mut api_impl::StagedState {
        &mut self.staged
    }

    fn set_voltage(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: Voltage,
    ) -> SetResult<CommonError<'_>> {
        self.voltage = value;
        self.applied.lock().unwrap().push(value.get());
        Set
    }

    fn get_voltage(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<Voltage, CommonError<'_>> {
        Value(self.voltage)
    }

    fn set_limit(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _value: Voltage,
    ) -> SetResult<wire_weaver::Error<'_, LimitError>> {
        SetError(LimitError::BelowVoltage.into())
    }

    fn get_limit(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<Voltage, wire_weaver::Error<'_, LimitError>> {
        Value(Fixed::new(0))
    }

    fn valid_indices_root_delay(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..0)
    }

    fn set_delay(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
        _value: Fixed<Second, Deci, u8>,
    ) -> SetResult<CommonError<'_>> {
        Set
    }

    fn valid_indices_root_leg(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..0)
    }

    fn changed_leg_duty(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) {
    }

    fn set_leg_enabled(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
        _value: bool,
    ) -> SetResult<CommonError<'_>> {
        Set
    }

    fn get_leg_enabled(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<bool, CommonError<'_>> {
        Value(false)
    }

    fn changed_ramp(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {}

    fn changed_fan_duty(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {}
}

pub mod api_impl {
    wire_weaver::ww_codegen!(
        staged_api :: Staged for super::Stage,
        server = true, no_alloc = true, use_async = false,
        property_model = "ramp=value_on_changed, duty=value_on_changed, _=get_set",
        omit = ["label"],
        staged_elements = 1,
        introspect = "no_docs"
    );
}

impl wire_weaver::WireWeaverApiBackend for Stage {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::BlockingEventQueue<'_>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
    }

    fn version(&self) -> FullVersion<'_> {
        staged_api::STAGED_FULL_GID
    }
}
