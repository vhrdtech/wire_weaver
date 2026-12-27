//! Servers of `lifecycle_api::Machine`, async and blocking, which record what their handlers did.

use lifecycle_api::Percent;
use std::cell::RefCell;
use wire_weaver::lifecycle::{Gate, Instant, Levels, Lifecycle, Place, Step};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::ww_api::mount::MountPresence;
use wire_weaver::ww_version::{ApiHashPair, FullVersion};
use wire_weaver::{
    BlockingEventQueue, CallContext, CriticalSectionRawMutex, EventQueue, WireWeaverApiBackend,
    WireWeaverAsyncApiBackend,
};
use ww_arming::{ArmId, ArmState, End, Take};
use ww_client_server::mount::{MountAnswer, MountRequest};
use ww_client_server::{ResourceIndex, StreamSideband};
use ww_device::tiny_holds::{TinyHolds, WHO_LEN_MAX};
use ww_si::Millis;
use ww_stream::sink::SinkCredit;

/// Axes the machine has: the last one has no place, see `hold_elements`.
pub const AXES: usize = 3;

/// The table of a machine: motor, axis 0, axis 1, laser.
pub type MachineHolds = TinyHolds<PLACES>;

pub const PLACES: usize = async_impl::PLACES;

/// Brings the motor to a stop before its bridge goes off: one wait of 100 ms.
#[derive(Default)]
pub struct Brake {
    fails: bool,
}

impl Lifecycle for Brake {
    fn on_host_lost(&mut self, _now: Instant) -> Step {
        if self.fails {
            return Step::Failed;
        }
        Step::Again(Millis::new(100))
    }
}

fn axis(index_chain: [ResourceIndex; 1]) -> u32 {
    index_chain[0].get().0
}

macro_rules! machine {
    ($Machine:ident, $api_impl:ident, $Out:ident $(, $arming:ident, $len:ident)?) => {
        pub struct $Machine {
            holds: &'static MachineHolds,
            brake: Brake,
            staged: $api_impl::StagedState,
            observe: $api_impl::ObserveState,
            plan: [SinkCredit; AXES],
            /// The laser refuses every power.
            laser_fails: bool,
            /// What the handlers did, in the order they ran.
            log: RefCell<Vec<String>>,
            $(/// The name of a holder in an answer.
            name: [u8; $len],)?
        }

        $($arming!($Machine, $Out);)?

        served!($Machine, $api_impl, $Out);

        impl $Machine {
            /// A machine at rest.
            fn at_rest(holds: &'static MachineHolds) -> Self {
                $Machine {
                    holds,
                    brake: Brake::default(),
                    staged: $api_impl::StagedState::new(),
                    observe: $api_impl::ObserveState::new(Default::default()),
                    plan: [const { SinkCredit::new(64) }; AXES],
                    laser_fails: false,
                    log: RefCell::default(),
                    $(name: [0; $len],)?
                }
            }

            fn note(&self, what: String) {
                self.log.borrow_mut().push(what);
            }

            fn lifecycle_gate(&self) -> &Gate {
                self.holds.gate()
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

            fn restart(&mut self, _cx: &mut Context<'_, impl $Out>) -> RpcResult<()> {
                self.note("restart".into());
                Ready(())
            }
        }
    };
}

/// The handlers of `Arming` in each level: what a code generator that binds the trait to the table would write.
macro_rules! arming {
    ($Machine:ident, $Out:ident) => {
        impl $Machine {
            arming_of!(
                $Out,
                [],
                Place::new(0),
                motor_arming_arm motor_arming_disarm get_motor_arming_state
            );
            arming_of!(
                $Out,
                [index_chain: [ResourceIndex; 1],],
                axis_place(index_chain),
                axis_arming_arm axis_arming_disarm get_axis_arming_state
            );
            arming_of!(
                $Out,
                [],
                Place::new(3),
                laser_arming_arm laser_arming_disarm get_laser_arming_state
            );
        }
    };
}

macro_rules! arming_of {
    (
        $Out:ident, [$($index:ident: $Index:ty,)?], $place:expr, $arm:ident $disarm:ident $state:ident
    ) => {
        fn $arm(
            &mut self,
            _cx: &mut Context<'_, impl $Out>,
            $($index: $Index,)?
            id: ArmId,
            take: Option<Take<'_>>,
        ) -> RpcResult<Result<Millis<UNib32>, CommonError<'_>>> {
            Ready(self.holds.arm($place, id, take, &mut self.name))
        }

        fn $disarm(
            &mut self,
            _cx: &mut Context<'_, impl $Out>,
            $($index: $Index,)?
            id: ArmId,
            how: End,
        ) -> RpcResult<Result<(), CommonError<'_>>> {
            Ready(self.holds.disarm($place, id, how))
        }

        fn $state(
            &mut self,
            _cx: &mut Context<'_, impl $Out>,
            $($index: $Index,)?
        ) -> GetResult<ArmState<'_>, CommonError<'_>> {
            Value(self.holds.state($place, &mut self.name))
        }
    };
}

/// The place of an axis, `None` for the last one.
fn axis_place(index_chain: [ResourceIndex; 1]) -> Option<Place> {
    let axis = axis(index_chain);
    (axis < 2).then(|| Place::new(1 + axis as u8))?
}

/// What the tests do with a machine, whatever its API.
pub trait Machine {
    /// Of its generated server.
    const NESTED: bool;

    fn new(holds: &'static MachineHolds) -> Self;

    /// What ran since the last call.
    fn ran(&self) -> Vec<String>;

    /// The step of the motor, or the power of the laser, fails from now on.
    fn fail(&mut self);

    fn api_hash() -> ApiHashPair<'static>;
}

macro_rules! served {
    ($Machine:ident, $api_impl:ident, $Out:ident) => {
        impl Machine for $Machine {
            const NESTED: bool = $api_impl::NESTED;

            fn new(holds: &'static MachineHolds) -> Self {
                Self::at_rest(holds)
            }

            fn ran(&self) -> Vec<String> {
                self.log.take()
            }

            fn fail(&mut self) {
                self.brake.fails = true;
                self.laser_fails = true;
            }

            fn api_hash() -> ApiHashPair<'static> {
                $api_impl::api_hash()
            }
        }
    };
}

machine!(AsyncMachine, async_impl, EventOut);
machine!(BlockingMachine, blocking_impl, BlockingEventOut);
machine!(AsyncArming, async_arming, EventOut, arming, WHO_LEN_MAX);
machine!(
    BlockingArming,
    blocking_arming,
    BlockingEventOut,
    arming,
    WHO_LEN_MAX
);

const _: () = assert!(PLACES == async_arming::PLACES);
const _: () = assert!(PLACES == blocking_impl::PLACES);
const _: () = assert!(PLACES == blocking_arming::PLACES);

pub mod async_impl {
    wire_weaver::ww_codegen!(
        lifecycle_api :: Machine for super::AsyncMachine,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
        method_model = "_=immediate",
        property_model = "_=get_set",
        hold_elements = 2,
    );
}

pub mod blocking_impl {
    wire_weaver::ww_codegen!(
        lifecycle_api :: Machine for super::BlockingMachine,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
        property_model = "_=get_set",
        hold_elements = 2,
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
        lifecycle_api::MACHINE_FULL_GID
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
        lifecycle_api::MACHINE_FULL_GID
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}

pub mod async_arming {
    wire_weaver::ww_codegen!(
        tiny_arming_api :: Machine for super::AsyncArming,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
        method_model = "_=immediate",
        property_model = "_=get_set",
        hold_elements = 2,
    );
}

pub mod blocking_arming {
    wire_weaver::ww_codegen!(
        tiny_arming_api :: Machine for super::BlockingArming,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
        property_model = "_=get_set",
        hold_elements = 2,
    );
}

impl WireWeaverAsyncApiBackend for AsyncArming {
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
        tiny_arming_api::MACHINE_FULL_GID
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}

impl WireWeaverApiBackend for BlockingArming {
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
        tiny_arming_api::MACHINE_FULL_GID
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}
