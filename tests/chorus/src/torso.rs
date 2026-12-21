//! The board in the robot's body.

use chorus_bus_api::Angle;
use wire_weaver::prelude::*;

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
