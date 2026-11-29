//! API of the logic analyzer example: eight digital inputs that record a burst of samples, which must arrive
//! complete and in order.
//!
//! The recording is a reliable stream: the device keeps each block of samples until the host acknowledges it, so a
//! host that reads late or reconnects gets all of them. The edges of one input are a counted stream: the device
//! keeps nothing, and the host learns exactly how many it missed. The supply voltage of the target can be observed
//! sample by sample.
//!
//! The types are named after those of the standard library's `ww_logic_analyzer`, which the framework can't depend
//! on.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::{Milli, One};
use ww_si::units::{Channel, Hertz, Sample, Volt};
use ww_si::{Fixed, Index, Range};

/// The logic analyzer.
#[ww_api_root]
#[effect(edit)]
pub trait Capture {
    // --8<-- [start:streams]
    /// The edges of the trigger input in each recorded burst. The device keeps none of them: those it can't send
    /// are counted. Unit: edge.
    #[counted]
    stream!(edges: Edge);

    /// Opens the recording. A block holds one byte per sample, bit `n` being input `n`. The device keeps each
    /// block until the host acknowledges it. Unit: sample.
    #[stream(Vec<u8>, reliable)]
    fn samples(config: StreamConfig) -> Result<StreamActual, CaptureError>;

    /// Records a burst of `count` samples into the open recording. `WrongState` before `samples` was ever opened.
    fn record(count: Fixed<Sample, One, u16, Range<1, 4096>>);
    // --8<-- [end:streams]

    // --8<-- [start:observed]
    /// Voltage of the target's supply, measured once per recorded block. A host can observe every measurement.
    property!(ro+observe+batched vio: Fixed<Volt, Milli, u16>);

    /// An input above this voltage reads as high, so above `vio` every input reads low.
    property!(rw+observe threshold: Fixed<Volt, Milli, u16, Range<0, 5000>>);
    // --8<-- [end:observed]
}

// --8<-- [start:config]
/// How to record.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct StreamConfig {
    /// Samples per second asked for; the device takes the nearest rate below that it can.
    pub rate: Fixed<Hertz, One, u32, Range<1, 100_000_000>>,
    /// The input whose edges the `edges` stream reports.
    pub trigger: Index<Channel, u8, Range<0, 7>>,
}

/// What the device records at.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct StreamActual {
    /// Samples per second.
    pub rate: Fixed<Hertz, One, u32>,
}
// --8<-- [end:config]

// --8<-- [start:edge]
/// A change of the trigger input.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct Edge {
    /// The first sample after the change, counted from the start of the recording.
    pub at: Index<Sample, u32>,
    /// The input went from low to high.
    pub rising: bool,
}
// --8<-- [end:edge]

/// Why `samples` refused.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy),
    ww_repr = u4,
    display
)]
pub enum CaptureError {
    /// The analyzer samples at 24 MHz at most.
    RateTooHigh,
}

ww_api::api_error!(CaptureError);
