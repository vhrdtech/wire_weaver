//! Story 05: a command that must arrive.
//!
//! **The scene.** The rover's mast is held down by a burn wire, and so is the hopper's cradle. A wire fires once. The
//! command that fires it can't be lost to a broken cable, so the avionics and the rover's computer are
//! on two CAN cables.
//!
//! **A hand-made protocol** would send on one cable and switch to the other when answers stop. The command that was on
//! the way at the break is lost, or it is sent again and runs twice, and every caller has to handle both.
//!
//! **WireWeaver** sends every CAN frame on both cables and takes the first copy (redundant CAN). The API and the calling
//! code are those of a board on one cable. Only the setup of the link names the cables.
//!
//! **What it costs.** Two buses take 8.2 KB of flash and 0.9 KB of RAM more on a Cortex-M0+ at `fw-z`, and every frame
//! is handled once per bus. A board on one cable pays nothing. No byte is added to a frame.
//!
//! `cargo run -p story_05_two_cables`
//!
//! Both boards run in this process, on the simulated CAN buses of `ww_can_sim`, so the cuts happen at the same point of
//! each run.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::Fixed;
use ww_si::prefix::One;
use ww_si::units::Item;

// --8<-- [start:api]
/// The rover's avionics: its burn wires.
#[ww_api_root]
pub trait Avionics {
    /// Fires a burn wire, and returns whether it fired now. A wire fires once.
    #[effect(actuate)]
    fn burn(wire: BurnWire) -> bool;
    /// How many wires have fired.
    #[effect(read)]
    fn burnt() -> Fixed<Item, One, u8>;
}

/// The wires.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, Clone, Copy, PartialEq, Eq), ww_repr = u4)]
pub enum BurnWire {
    /// Holds the mast down.
    Mast,
    /// Holds the hopper's cradle.
    Cradle,
}
// --8<-- [end:api]

#[cfg(feature = "std")]
mod computer;
#[cfg(feature = "std")]
mod device;
#[cfg(feature = "std")]
mod mission;

#[cfg(feature = "std")]
pub use mission::{Report, run};
