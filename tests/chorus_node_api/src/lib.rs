//! Two boards on the bus of `chorus_bus_api` (CBUS-3): their APIs differ, the roles in them are the bus's.
#![cfg_attr(not(feature = "std"), no_std)]

/// The board on each joint.
pub mod joint_board {
    use chorus_bus_api::Joint;
    use ww_api::prelude::*;

    /// A joint board: its own items first, so that the role is not at the path it has on another board.
    #[ww_api_root]
    #[effect(edit)]
    pub trait JointBoard {
        /// Blinks the board's light.
        #[effect(actuate)]
        fn identify();
        /// Whether the brake holds the joint.
        property!(ro brake: bool);
        /// The joint.
        ww_impl!(joint: Joint);
    }
}

/// The board in the robot's body.
pub mod torso {
    use chorus_bus_api::Imu;
    use ww_api::prelude::*;

    /// The torso board, which moves no joint.
    #[ww_api_root]
    #[effect(read)]
    pub trait Torso {
        /// Whether the emergency stop is pressed.
        property!(ro stopped: bool);
        /// What the board senses.
        ww_impl!(sensors: Sensors);
    }

    /// Sensors of the torso.
    #[ww_trait]
    #[effect(read)]
    pub trait Sensors {
        /// How the body is tilted.
        ww_impl!(imu: Imu);
    }
}
