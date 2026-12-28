//! A bus API (CBUS-1): the robot of the Chorus page. Its roles are `Joint` and `Imu`, whose ids in the `ww_global`
//! ledger name them on the bus (517 and 518). It has four legs of three joints and a spine of two, and a step that
//! applies the joints' torques and limits together. The IMU publishes within 100 ms,
//! and each joint its angle every 10 ms.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::Fixed;
use ww_si::prefix::{Centi, Milli};
use ww_si::units::{Degree, Torque};

/// A joint's torque, in steps of a thousandth of a newton metre.
pub type JointTorque = Fixed<Torque, Milli, i16>;

/// An angle in steps of a hundredth of a degree.
pub type Angle = Fixed<Degree, Centi, i16>;

// --8<-- [start:roles]
/// A joint of the robot.
#[ww_trait]
#[effect(edit)]
pub trait Joint {
    /// The torque the joint applies, from the next step on.
    #[staged]
    property!(rw torque: JointTorque);
    /// The joint's angle.
    property!(ro angle: Angle);
    /// Holds the joint where it is.
    #[effect(actuate)]
    fn freeze();
    /// The joint's limits.
    ww_impl!(limits: Limits);
}

/// Limits of a joint.
#[ww_trait]
#[effect(edit)]
pub trait Limits {
    /// The highest torque, from the next step on.
    #[staged]
    property!(rw max: JointTorque);
}

/// An inertial sensor.
#[ww_trait]
#[effect(read)]
pub trait Imu {
    /// The body's tilt.
    property!(ro tilt: Angle);
}
// --8<-- [end:roles]

// --8<-- [start:bus]
/// The robot's bus.
#[chorus_bus]
#[effect(edit)]
pub trait Robot {
    ww_impl!(joint: Joint);
    ww_impl!(imu: Imu);
    /// The legs, front left first: hip, knee and ankle.
    group!(leg[4]: Joint, members = 3);
    /// The spine.
    group!(spine: Joint, members = 2);
    /// One step: the joints take their new torques and limits together.
    sync!(step: joint.torque, joint.limits.max);
    /// The balance loop needs a fresh tilt.
    liveliness!(imu, within = 100 ms);
    /// The control cycle: every joint sends its angle in a slot of its own.
    schedule!(control, every = 10 ms, at_least = 500 kbit/s / 2 Mbit/s, leg.angle, spine.angle);
}
// --8<-- [end:bus]
