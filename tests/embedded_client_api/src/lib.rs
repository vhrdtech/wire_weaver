//! Test API of `tests/embedded_client`: every kind of request a client of firmware sends (CLT-14).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::{Centi, Milli};
use ww_si::units::{Ratio, Volt};
use ww_si::{Bytes, Fixed, Millis, Range};

/// A voltage of the board.
pub type Voltage = Fixed<Volt, Milli, u16>;

/// How bright the display is.
pub type Brightness = Fixed<Ratio, Centi, u8, Range<0, 100>>;

/// Longest block of the board's memory in one request: more than a packet takes.
pub const BLOCK_LEN_MAX: usize = 200;

/// Which input is measured.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct InputId(pub u8);

/// A piece of the board's memory.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, PartialEq, Clone))]
pub struct Block<'i> {
    /// Where it starts.
    pub offset: Bytes<u32>,
    pub data: MaxLen<RefVec<'i, u8>, BLOCK_LEN_MAX>,
}

#[ww_api_root]
#[effect(edit)]
trait Board {
    fn ping();
    /// A text made for the caller.
    fn greet(name: MaxLen<&'i str, 16>) -> MaxLen<&'i str, 32>;
    /// Fails for inputs above 1.
    fn measure(input: InputId) -> Result<Voltage, MeasureError>;
    /// Always `Busy`.
    fn calibrate();
    /// Stores a block, returns its length.
    fn store(offset: Bytes<u32>, data: MaxLen<RefVec<'i, u8>, BLOCK_LEN_MAX>) -> Bytes<u32>;
    /// Gives back what was stored last.
    fn load() -> Block<'i>;

    property!(rw label: MaxLen<&'i str, 16>);
    /// Refused above 5 V.
    property!(rw limit: Voltage, LimitError);
    property!(ro uptime: Millis<u32>);
    property!(wo brightness: Brightness);
    /// Applied by the next commit.
    #[staged]
    property!(rw ramp: Millis<u16>);

    /// The board's outputs, 0 and 1.
    ww_impl!(channel[]: Channel);

    /// Came with a later revision.
    #[since = "w1.1"]
    fn self_test() -> bool;
}

#[ww_trait]
#[effect(edit)]
trait Channel {
    property!(rw output: Voltage);
    /// The name printed next to the output.
    fn name() -> MaxLen<&'i str, 8>;
    ww_impl!(alarm: Alarm);
}

#[ww_trait]
#[effect(edit)]
trait Alarm {
    /// Arms it at this voltage, returns the one before.
    fn arm(at: Voltage) -> Voltage;
}

/// Why a measurement failed.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, PartialEq, Eq, Clone, Copy), ww_repr = u4)]
pub enum MeasureError {
    /// The board has no such input.
    NoInput,
}

/// Why a limit was refused.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, PartialEq, Eq, Clone, Copy), ww_repr = u4)]
pub enum LimitError {
    /// Above what the board stands.
    TooHigh,
}

ww_api::api_error!(MeasureError);
ww_api::api_error!(LimitError);
