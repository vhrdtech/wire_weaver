//! The generated client of the robot's bus (CBUS-4).

pub(crate) use client::{Joint, Leg, RobotBus, Spine};

// --8<-- [start:codegen]
/// The generated client.
pub mod client {
    wire_weaver::ww_codegen!(
        chorus_bus_api :: Robot for RobotBus,
        client = "bus_client",
    );
}

impl Leg {
    /// The front right leg, the second one in the bus API.
    pub const FRONT_RIGHT: Self = Self::new(1).expect("a robot has four legs");
}
// --8<-- [end:codegen]
