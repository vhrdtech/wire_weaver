//! A server of `lifecycle_api::Machine` as a firmware has it, which records what its handlers did.

use lifecycle_api::Percent;
use std::cell::RefCell;
use wire_weaver::lifecycle::{Gate, Instant, Lifecycle, Step};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::ww_api::mount::MountPresence;
use ww_client_server::mount::{MountAnswer, MountRequest};
use ww_client_server::{ResourceIndex, StreamSideband};
use ww_device::lifecycle::Holds;
use ww_si::Millis;
use ww_stream::sink::SinkCredit;

/// Axes the machine has: the last one has no place, see `hold_elements`.
pub const AXES: usize = 3;

// --8<-- [start:steps]
/// Brings the motor to a stop before its bridge goes off.
#[derive(Default)]
pub struct Ramp {
    /// Speed in tenths of the full one.
    pub speed: u8,
}

impl Lifecycle for Ramp {
    fn on_host_lost(&mut self, _now: Instant) -> Step {
        self.speed = self.speed.saturating_sub(5);
        if self.speed == 0 {
            Step::Done
        } else {
            Step::Again(Millis::new(100))
        }
    }
}
// --8<-- [end:steps]

pub struct Machine {
    holds: &'static Holds<{ api_impl::PLACES }>,
    pub ramp: Ramp,
    staged: api_impl::StagedState,
    pub plan: [SinkCredit; AXES],
    /// What the handlers did, in the order they ran.
    log: RefCell<Vec<String>>,
}

fn axis(index_chain: [ResourceIndex; 1]) -> u32 {
    index_chain[0].get().0
}

impl Machine {
    /// A machine at rest, with a table of holds of its own.
    pub fn new() -> Self {
        Machine {
            holds: Box::leak(Box::new(Holds::new())),
            ramp: Ramp::default(),
            staged: api_impl::StagedState::new(),
            plan: [const { SinkCredit::new(64) }; AXES],
            log: RefCell::default(),
        }
    }

    /// What ran since the last call.
    pub fn ran(&self) -> Vec<String> {
        self.log.take()
    }

    fn note(&self, what: String) {
        self.log.borrow_mut().push(what);
    }

    // --8<-- [start:accessor]
    pub fn lifecycle_gate(&self) -> &Gate {
        self.holds.gate()
    }

    fn motor_lifecycle(&mut self) -> &mut impl Lifecycle {
        &mut self.ramp
    }
    // --8<-- [end:accessor]

    fn staged_state(&mut self) -> &mut api_impl::StagedState {
        &mut self.staged
    }

    fn valid_indices_root_axis(&self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..AXES as u32)
    }

    fn set_motor_enabled(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: bool,
    ) -> SetResult<CommonError<'_>> {
        self.note(format!("motor.enabled {value}"));
        Set
    }

    fn get_motor_enabled(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<bool, CommonError<'_>> {
        Value(false)
    }

    fn set_axis_speed(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ResourceIndex; 1],
        value: Percent,
    ) -> SetResult<CommonError<'_>> {
        self.note(format!("axis[{}].speed {}", axis(index_chain), value.get()));
        Set
    }

    fn get_axis_speed(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<Percent, CommonError<'_>> {
        Value(Percent::bounded(0))
    }

    fn set_axis_inverted(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ResourceIndex; 1],
        value: bool,
    ) -> SetResult<CommonError<'_>> {
        self.note(format!("axis[{}].inverted {value}", axis(index_chain)));
        Set
    }

    fn get_axis_inverted(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<bool, CommonError<'_>> {
        Value(false)
    }

    fn axis_jog(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<()> {
        self.note(format!("axis[{}].jog", axis(index_chain)));
        Ready(())
    }

    /// Shared: served through the `&self` dispatch too.
    fn axis_home(
        &self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<()> {
        self.note(format!("axis[{}].home", axis(index_chain)));
        Ready(())
    }

    fn credit_axis_plan(&mut self, index_chain: [ResourceIndex; 1]) -> &mut SinkCredit {
        &mut self.plan[axis(index_chain) as usize]
    }

    fn sideband_axis_plan(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
        _sideband: StreamSideband,
    ) -> Option<StreamSideband> {
        None
    }

    fn write_axis_plan(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ResourceIndex; 1],
        data: &TailBytes<'_>,
    ) {
        self.note(format!("axis[{}].plan {:?}", axis(index_chain), data.0));
        self.plan[axis(index_chain) as usize].free(data.0.len() as u32);
    }

    fn set_axis_brake_released(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ResourceIndex; 1],
        value: bool,
    ) -> SetResult<CommonError<'_>> {
        self.note(format!(
            "axis[{}].brake.released {value}",
            axis(index_chain)
        ));
        Set
    }

    fn get_axis_brake_released(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<bool, CommonError<'_>> {
        Value(false)
    }

    fn set_axis_lamp_on(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ResourceIndex; 1],
        value: bool,
    ) -> SetResult<CommonError<'_>> {
        self.note(format!("axis[{}].lamp.on {value}", axis(index_chain)));
        Set
    }

    fn get_axis_lamp_on(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<bool, CommonError<'_>> {
        Value(false)
    }

    fn set_laser_power(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        value: Percent,
    ) -> SetResult<CommonError<'_>> {
        self.note(format!("laser.power {}", value.get()));
        Set
    }

    fn get_laser_power(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<Percent, CommonError<'_>> {
        Value(Percent::bounded(0))
    }

    fn get_laser_head_presence(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<MountPresence<'static>, CommonError<'_>> {
        Value(MountPresence::Absent)
    }

    fn laser_head_request(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _request: MountRequest<'_, '_>,
    ) -> MountAnswer<'_> {
        self.note("laser.head".into());
        MountAnswer::Forwarded
    }

    fn restart(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
        self.note("restart".into());
        Ready(())
    }
}

pub mod api_impl {
    wire_weaver::ww_codegen!(
        lifecycle_api :: Machine for super::Machine,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
        property_model = "_=get_set",
        receiver_model = "axis.home=shared",
        multi_req = true,
        hold_elements = 2,
    );
}
