//! API of the console example: a device whose shell writes text, carried to the host the way a UART carries a shell
//! or a TUI.
//!
//! The shell's output is a counted stream of byte chunks. Text compresses well, so the device sends the chunks
//! compressed when the host doesn't ask for them as they are; the API is the same either way, because whether a
//! stream compresses is the device's choice, made by the state it keeps for the stream.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::One;
use ww_si::units::{Byte, Frame};
use ww_si::{Fixed, Range};

/// The console.
#[ww_api_root]
#[effect(edit)]
pub trait Console {
    // --8<-- [start:api]
    /// What the shell writes, in chunks of at most `chunk` bytes, the way a UART's receive buffer hands them over.
    /// The device keeps none of it: chunks it can't send are counted. Unit: byte.
    #[counted]
    stream!(output: [u8]);

    /// Runs `command` in the shell; what it prints goes out on `output`. Returns how many bytes it printed.
    fn run(command: Command) -> Fixed<Byte, One, u32>;

    /// The most bytes one event of `output` carries.
    property!(rw chunk: ChunkLen);
    // --8<-- [end:api]
}

/// Bytes of one chunk of the shell's output.
pub type ChunkLen = Fixed<Byte, One, u16, Range<16, 512>>;

/// Screens of `top`.
pub type Frames = Fixed<Frame, One, u16, Range<1, 1000>>;

// --8<-- [start:command]
/// A command the shell runs.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy),
    ww_repr = u4
)]
pub enum Command {
    /// Prints the kernel's boot log: lines of a timestamp and a message, many of them alike.
    Dmesg,
    /// Draws `top`, a full-screen view of the running tasks, `frames` times: each frame moves the cursor home with
    /// escape codes and redraws the screen with the numbers that changed.
    Top {
        /// Screens drawn.
        frames: Frames,
    },
}
// --8<-- [end:command]
