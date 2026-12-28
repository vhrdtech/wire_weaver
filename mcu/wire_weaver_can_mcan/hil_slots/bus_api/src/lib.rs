//! The bus of the slots bench (CBUS-23): two boards, each with two values in slots of their own every 10 ms.
//!
//! The role is the `Joint` of `chorus_bus_api`, as a role needs an id in the `ww_global` ledger. Its values have 2 bytes,
//! so the frame of a slot has 6.
#![cfg_attr(not(feature = "std"), no_std)]

use chorus_bus_api::Joint;
use ww_api::prelude::*;

/// The bus of the bench.
#[chorus_bus]
#[effect(edit)]
pub trait Bench {
    ww_impl!(joint: Joint);
    /// B129A is rank 0, B135B rank 1.
    group!(boards: Joint, members = 2);
    /// The staged properties of the role.
    sync!(step: joint.torque, joint.limits.max);
    /// Both values of both boards, once in each cycle.
    schedule!(control, every = 10 ms, at_least = 500 kbit/s / 2 Mbit/s, boards.angle, boards.torque);
}
