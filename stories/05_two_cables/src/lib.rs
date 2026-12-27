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

mod computer;
mod device;
mod mission;

pub use mission::{Report, run};
pub use story_05_two_cables_api::BurnWire;
