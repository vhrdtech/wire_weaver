//! Servers of `arming_api::Machine`, async and blocking, which record what their handlers did. The async one shows the
//! property `state` of the trait, the blocking one leaves it out.

use crate::device::leak;
use lifecycle_api::Percent;
use std::cell::RefCell;
use wire_weaver::lifecycle::{ArmTable, Gate, Instant, Levels, Lifecycle, ResetCause, Step};
use wire_weaver::lock::{AccessMode, NodeLock};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::ww_api::mount::MountPresence;
use wire_weaver::ww_version::{ApiHashPair, FullVersion};
use wire_weaver::{
    BlockingEventQueue, CallContext, CriticalSectionRawMutex, EventQueue, WireWeaverApiBackend,
    WireWeaverAsyncApiBackend,
};
use ww_client_server::mount::{MountAnswer, MountRequest};
use ww_client_server::{ResourceIndex, StreamSideband};
use ww_device::arming::Arms;
use ww_si::Millis;
use ww_stream::sink::SinkCredit;

/// Axes the machine has: the last one has no place, see `hold_elements`.
pub const AXES: usize = 3;

/// The table of a machine: motor, axis 0, axis 1, laser, fan.
pub type MachineArms = Arms<PLACES>;

pub const PLACES: usize = async_impl::PLACES;

// --8<-- [start:hook]
/// Brings the motor to a stop before its bridge goes off: asks again every 100 ms whether it stands still.
#[derive(Default)]
pub struct Brake {
    fails: bool,
    is_still: bool,
}

impl Lifecycle for Brake {
    fn on_host_lost(&mut self, _now: Instant) -> Step {
        if self.fails {
            return Step::Failed;
        }
        if self.is_still {
            return Step::Done;
        }
        Step::Again(Millis::new(100))
    }
}
// --8<-- [end:hook]

/// A lock after a software reset, so it is closed. No test opens it, so its clock stands still.
fn started(mode: AccessMode) -> &'static NodeLock {
    let lock = leak(NodeLock::new(|| Instant::from_millis(0)));
    lock.start(mode, ResetCause::Software);
    lock
}

fn axis(index_chain: [ResourceIndex; 1]) -> u32 {
    index_chain[0].get().0
}

macro_rules! machine {
    ($Machine:ident, $api_impl:ident, $Out:ident) => {
        pub struct $Machine {
            arms: &'static MachineArms,
            brake: Brake,
            staged: $api_impl::StagedState,
            observe: $api_impl::ObserveState,
            plan: [SinkCredit; AXES],
            /// The laser refuses every power.
            laser_fails: bool,
            /// The lock of the machine (CBUS-26), open unless a test locks it.
            lock: &'static NodeLock,
            /// What the handlers did, in the order they ran.
            log: RefCell<Vec<String>>,
        }

        served!($Machine, $api_impl, $Out);

        impl $Machine {
            /// A machine at rest.
            fn at_rest(arms: &'static MachineArms) -> Self {
                $Machine {
                    arms,
                    brake: Brake::default(),
                    staged: $api_impl::StagedState::new(),
                    observe: $api_impl::ObserveState::new(Default::default()),
                    plan: [const { SinkCredit::new(64) }; AXES],
                    laser_fails: false,
                    lock: started(AccessMode::Open),
                    log: RefCell::default(),
                }
            }

            fn note(&self, what: String) {
                self.log.borrow_mut().push(what);
            }

            // --8<-- [start:gate]
            fn lifecycle_gate(&self) -> &Gate {
                self.arms.gate()
            }
            // --8<-- [end:gate]

            fn node_lock(&self) -> &NodeLock {
                self.lock
            }

            fn motor_lifecycle(&mut self) -> &mut impl Lifecycle {
                &mut self.brake
            }

            fn staged_state(&mut self) -> &mut $api_impl::StagedState {
                &mut self.staged
            }

            fn observe_state(&mut self) -> &mut $api_impl::ObserveState {
                &mut self.observe
            }

            fn valid_indices_root_axis(&self) -> ValidIndices<'_> {
                ValidIndices::range_u32(0..AXES as u32)
            }

            fn set_motor_enabled(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                value: bool,
            ) -> SetResult<CommonError<'_>> {
                self.note(format!("motor.enabled {value}"));
                Set
            }

            fn get_motor_enabled(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
            ) -> GetResult<bool, CommonError<'_>> {
                Value(false)
            }

            fn set_axis_speed(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                index_chain: [ResourceIndex; 1],
                value: Percent,
            ) -> SetResult<CommonError<'_>> {
                self.note(format!("axis[{}].speed {}", axis(index_chain), value.get()));
                Set
            }

            fn get_axis_speed(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                _index_chain: [ResourceIndex; 1],
            ) -> GetResult<Percent, CommonError<'_>> {
                Value(Percent::bounded(0))
            }

            fn set_axis_inverted(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                index_chain: [ResourceIndex; 1],
                value: bool,
            ) -> SetResult<CommonError<'_>> {
                self.note(format!("axis[{}].inverted {value}", axis(index_chain)));
                Set
            }

            fn get_axis_inverted(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                _index_chain: [ResourceIndex; 1],
            ) -> GetResult<bool, CommonError<'_>> {
                Value(false)
            }

            fn axis_jog(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                index_chain: [ResourceIndex; 1],
            ) -> RpcResult<()> {
                self.note(format!("axis[{}].jog", axis(index_chain)));
                Ready(())
            }

            fn axis_home(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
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
                _cx: &mut Context<'_, impl $Out>,
                index_chain: [ResourceIndex; 1],
                sideband: StreamSideband,
            ) -> Option<StreamSideband> {
                self.note(format!("axis[{}].plan {sideband:?}", axis(index_chain)));
                None
            }

            fn axis_sweep(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                index_chain: [ResourceIndex; 1],
            ) -> RpcResult<()> {
                self.note(format!("axis[{}].sweep", axis(index_chain)));
                Ready(())
            }

            fn close_axis_sweep(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                index_chain: [ResourceIndex; 1],
            ) {
                self.note(format!("axis[{}].sweep closed", axis(index_chain)));
            }

            fn sideband_axis_sweep(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                index_chain: [ResourceIndex; 1],
                sideband: StreamSideband,
            ) -> Option<StreamSideband> {
                self.note(format!("axis[{}].sweep {sideband:?}", axis(index_chain)));
                None
            }

            fn write_axis_plan(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                index_chain: [ResourceIndex; 1],
                data: &TailBytes<'_>,
            ) {
                self.note(format!("axis[{}].plan {:?}", axis(index_chain), data.0));
                self.plan[axis(index_chain) as usize].free(data.0.len() as u32);
            }

            fn set_axis_brake_released(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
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
                _cx: &mut Context<'_, impl $Out>,
                _index_chain: [ResourceIndex; 1],
            ) -> GetResult<bool, CommonError<'_>> {
                Value(false)
            }

            fn set_axis_lamp_on(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                index_chain: [ResourceIndex; 1],
                value: bool,
            ) -> SetResult<CommonError<'_>> {
                self.note(format!("axis[{}].lamp.on {value}", axis(index_chain)));
                Set
            }

            fn get_axis_lamp_on(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                _index_chain: [ResourceIndex; 1],
            ) -> GetResult<bool, CommonError<'_>> {
                Value(false)
            }

            fn set_laser_power(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                value: Percent,
            ) -> SetResult<CommonError<'_>> {
                self.note(format!("laser.power {}", value.get()));
                if self.laser_fails {
                    return SetResult::SetError(CommonError::Busy);
                }
                Set
            }

            fn get_laser_power(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
            ) -> GetResult<Percent, CommonError<'_>> {
                Value(Percent::bounded(0))
            }

            fn get_laser_head_presence(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
            ) -> GetResult<MountPresence<'static>, CommonError<'_>> {
                Value(MountPresence::Absent)
            }

            fn laser_head_request(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                _request: MountRequest<'_, '_>,
            ) -> MountAnswer<'_> {
                self.note("laser.head".into());
                MountAnswer::Forwarded
            }

            fn set_fan_on(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                value: bool,
            ) -> SetResult<CommonError<'_>> {
                self.note(format!("fan.on {value}"));
                Set
            }

            fn get_fan_on(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
            ) -> GetResult<bool, CommonError<'_>> {
                Value(false)
            }

            fn restart(&mut self, _cx: &mut Context<'_, impl $Out>) -> RpcResult<()> {
                self.note("restart".into());
                Ready(())
            }
        }
    };
}

/// What the tests do with a machine, whatever its API.
pub trait Machine {
    /// `ARMING` of its generated server.
    const TABLE: &'static ArmTable;

    fn new(arms: &'static MachineArms) -> Self;

    /// What ran since the last call.
    fn ran(&self) -> Vec<String>;

    /// The step of the motor, or the power of the laser, fails from now on.
    fn fail(&mut self);

    /// The machine is locked from now on, its lock closed.
    fn lock(&mut self);

    fn api_hash() -> ApiHashPair<'static>;
}

macro_rules! served {
    ($Machine:ident, $api_impl:ident, $Out:ident) => {
        impl Machine for $Machine {
            const TABLE: &'static ArmTable = &$api_impl::ARMING;

            fn new(arms: &'static MachineArms) -> Self {
                Self::at_rest(arms)
            }

            fn ran(&self) -> Vec<String> {
                self.log.take()
            }

            fn fail(&mut self) {
                self.brake.fails = true;
                self.laser_fails = true;
            }

            fn lock(&mut self) {
                self.lock = started(AccessMode::Locked);
            }

            fn api_hash() -> ApiHashPair<'static> {
                $api_impl::api_hash()
            }
        }
    };
}

machine!(AsyncMachine, async_impl, EventOut);
machine!(BlockingMachine, blocking_impl, BlockingEventOut);

impl AsyncMachine {
    /// Sends what observed properties have to say to the hosts of one server.
    pub async fn poll_observed(&mut self, out: &mut impl EventOut, now_us: u64) {
        let mut buf = [0; 128];
        let sent = self.poll_properties(out, (), now_us, &mut buf).await;
        sent.expect("room for an update");
    }

    /// The motor stands still whenever its brake looks, else it never does.
    pub fn stand_still(&mut self) {
        self.brake.is_still = true;
    }

    /// The table, for the server that serves the machine.
    pub fn arms_table(&self) -> &'static MachineArms {
        self.arms
    }

    // --8<-- [start:state]
    /// The generated server reads the property `state` here.
    fn arming(&self) -> &MachineArms {
        self.arms
    }
    // --8<-- [end:state]
}

const _: () = assert!(PLACES == blocking_impl::PLACES);

pub mod async_impl {
    wire_weaver::ww_codegen!(
        arming_api :: Machine for super::AsyncMachine,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
        method_model = "_=immediate",
        property_model = "_=get_set",
        hold_elements = 2,
        lock = true,
        multi_req = true,
        introspect = "with_docs",
    );
}

pub mod blocking_impl {
    wire_weaver::ww_codegen!(
        arming_api :: Machine for super::BlockingMachine,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
        property_model = "_=get_set",
        hold_elements = 2,
        lock = true,
        omit = ["motor.arming.state", "axis.arming.state", "laser.arming.state", "fan.arming.state"],
    );
}

impl WireWeaverAsyncApiBackend for AsyncMachine {
    type Medium = ();
    type Lock = CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut EventQueue<'_, Self::Lock>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        arming_api::MACHINE_FULL_GID
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}

impl WireWeaverApiBackend for BlockingMachine {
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
        arming_api::MACHINE_FULL_GID
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}
