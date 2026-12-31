//! Three boards, two of them on the bus of `chorus_bus_api` (CBUS-3): their APIs differ, the roles in them are the bus's.
//! The third has an item of each effect, for the lock of a node (CBUS-26).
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

/// A board with an item of each effect (CBUS-26).
pub mod locked_board {
    use ww_api::prelude::*;

    /// The board of one valve.
    #[ww_api_root]
    #[effect(edit)]
    pub trait LockedBoard {
        /// The valve.
        ww_impl!(valve: Valve);
        /// A new firmware, kept as it comes.
        #[effect(persist)]
        #[credit]
        sink!(image: [u8]);
    }

    /// A valve: daily control first, lasting changes from `save` to `offset`.
    #[ww_trait]
    #[effect(edit)]
    pub trait Valve {
        /// Whether the valve should be open.
        property!(rw setpoint: bool);
        /// Closes the valve at once.
        #[effect(actuate)]
        fn stop();
        /// Keeps the setpoint over reboots.
        #[effect(persist)]
        fn save();
        /// Clears the log of the valve.
        #[effect(destructive)]
        fn erase();
        /// Blows the fuse that ends the production mode.
        #[effect(permanent)]
        fn burn();
        /// Starts the firmware again.
        #[effect(reset)]
        fn restart();
        /// Whether the sensor is mounted the other way round, kept over reboots.
        #[effect(edit, persist)]
        property!(rw reversed: bool);
        /// Tells the other boards of the state.
        #[effect(outbound)]
        fn publish();
        /// Starts a measurement.
        #[effect(job)]
        fn measure();
        /// Lifts the limit of the pressure until the next start.
        #[effect(unprotect)]
        fn lift();
    }
}
