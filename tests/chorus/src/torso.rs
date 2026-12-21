//! The board in the robot's body.

use chorus_bus_api::Angle;
use wire_weaver::prelude::*;
use wire_weaver::{CallContext, EventQueue, NoopRawMutex, WireWeaverAsyncApiBackend};

/// A torso board.
#[derive(Default)]
pub struct Torso {
    /// Its tilt.
    pub tilt: Angle,
}

/// The generated server.
pub mod api_impl {
    wire_weaver::ww_codegen!(
        chorus_node_api :: torso :: Torso for super::Torso,
        server = true, no_alloc = true, use_async = true,
        chorus = chorus_bus_api::Robot,
        debug_to_file = "../../target/chorus_torso.rs",
    );
}

impl Torso {
    async fn get_stopped(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<bool, CommonError<'_>> {
        Value(false)
    }

    async fn get_sensors_imu_tilt(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Angle, CommonError<'_>> {
        Value(self.tilt)
    }
}

impl WireWeaverAsyncApiBackend for Torso {
    type Medium = ();
    type Lock = NoopRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut EventQueue<'_, NoopRawMutex>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        chorus_node_api::torso::TORSO_FULL_GID
    }
}
