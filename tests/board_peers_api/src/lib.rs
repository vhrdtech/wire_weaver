//! Test API of `tests/board_peers`: what two boards call of each other (CLT-14).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::Fixed;
use ww_si::prefix::Milli;
use ww_si::units::Volt;

/// A voltage a board measures.
pub type Reading = Fixed<Volt, Milli, u16>;

/// Longest block in one request: more than a frame takes.
pub const BLOCK_LEN_MAX: usize = 100;

/// Which board answers.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct BoardId(pub u8);

#[ww_api_root]
#[effect(edit)]
trait Node {
    fn whoami() -> BoardId;
    /// A text made for the caller, with the board's number.
    fn greet(name: MaxLen<&'i str, 16>) -> MaxLen<&'i str, 32>;
    /// Gives `at` back; fails above 5 V, and is `Busy` at 0 V.
    fn measure(at: Reading) -> Result<Reading, MeasureError>;
    /// Gives the block back.
    fn echo(data: MaxLen<RefVec<'i, u8>, BLOCK_LEN_MAX>) -> MaxLen<RefVec<'i, u8>, BLOCK_LEN_MAX>;
    /// Answered when the test says so.
    fn later(at: Reading) -> Reading;
    /// Measures `at` on the board's own peer and gives that back.
    fn ask_other(at: Reading) -> Reading;

    property!(rw limit: Reading);

    /// The board's outputs, 0 and 1.
    ww_impl!(channel[]: Channel);

    /// Came with a later revision.
    #[since = "w1.1"]
    fn self_test() -> bool;
}

#[ww_trait]
#[effect(edit)]
trait Channel {
    /// The name printed next to the output.
    fn name() -> MaxLen<&'i str, 8>;
}

/// Why a measurement failed.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, PartialEq, Eq, Clone, Copy), ww_repr = u4)]
pub enum MeasureError {
    /// The board can't measure that much.
    TooHigh,
}

ww_api::api_error!(MeasureError);
