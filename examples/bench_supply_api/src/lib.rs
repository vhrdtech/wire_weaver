//! API of the bench supply example device: a lab instrument with independent output channels, each with a
//! voltage and current limit, and an output switch that refuses instead of overloading the load (EX-19).
//!
//! Every number carries its unit, step and bounds in its type: a limit is `Fixed<Volt, Milli, u16, Range<0,
//! 30_000>>` or `Fixed<Ampere, Milli, u16, Range<0, 5_000>>`. On the wire each is exactly its integer.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::Milli;
use ww_si::units::{Ampere, Volt};
use ww_si::{Fixed, Range};

/// 0 to 30.000 V in steps of 1 mV.
pub type Voltage = Fixed<Volt, Milli, u16, Range<0, 30_000>>;
/// 0 to 5.000 A in steps of 1 mA.
pub type Current = Fixed<Ampere, Milli, u16, Range<0, 5_000>>;

// --8<-- [start:root]
/// The bench supply.
#[ww_api_root]
#[effect(edit)]
pub trait BenchSupply {
    /// The output channels, 0-based on the wire. A script claims one to drive it alone, and arms one so that its
    /// output goes off when the script is gone.
    // --8<-- [start:hold]
    #[lifecycle(hold = optional, time = "2 s", time_max = "10 s", keep_going = allowed)]
    // --8<-- [start:claim]
    #[claim(exclusive)]
    // --8<-- [start:label]
    #[label("CH1, left terminals", "CH2, right terminals")]
    ww_impl!(channel[]: Channel);
    // --8<-- [end:label]
    // --8<-- [end:claim]
    // --8<-- [end:hold]
    // --8<-- [end:root]
    // --8<-- [start:serial]
    /// Serial number, read from the instrument at boot.
    const SERIAL: &'i str;
    // --8<-- [end:serial]
    // --8<-- [start:root_end]
}
// --8<-- [end:root_end]

// --8<-- [start:channel]
/// One output channel.
#[ww_trait]
#[effect(edit)]
pub trait Channel {
    /// Highest voltage the output may be set to.
    property!(rw voltage_limit: Voltage);
    /// Highest current the output may draw; [set_output](Channel::set_output) refuses to turn the output on
    /// above it.
    property!(rw current_limit: Current);
    /// What the channel measures at its output terminals; zero while the output is off.
    property!(ro+observe measured: Measurement);
    /// Turns the output on or off; refuses to turn it on, see [OutputError].
    #[effect(actuate)]
    fn set_output(on: bool) -> Result<(), OutputError>;
    // --8<-- [start:safe]
    /// Whether the output is on. Writing it switches the output as [set_output](Channel::set_output) does.
    #[effect(actuate)]
    #[safe(false)]
    property!(rw+observe output_on: bool);
    // --8<-- [end:safe]
    // --8<-- [end:channel]
    // --8<-- [start:set_limits]
    /// Sets both limits in one call; refused with `WrongState` while the output is on.
    #[effect(edit)]
    fn set_limits(#[flatten] limits: Limits);
    // --8<-- [end:set_limits]
    // --8<-- [start:reset]
    /// Turns the output off. `clear_limits` also sets both limits back to 0.
    #[effect(actuate)]
    fn reset(#[default = false] clear_limits: bool);
    // --8<-- [end:reset]
    // --8<-- [start:rating]
    /// The highest limits the channel's hardware takes.
    const RATING: Limits;
    // --8<-- [end:rating]
    // --8<-- [start:arming]
    /// Lets a program take the channel, so that the output goes off when the program is gone.
    ww_impl!(arming: ww_arming::Arming);
    // --8<-- [end:arming]
    // --8<-- [start:channel_end]
}
// --8<-- [end:channel_end]

// --8<-- [start:limits]
/// Both limits of a channel: the arguments of [Channel::set_limits].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Clone, Copy)
)]
pub struct Limits {
    pub voltage: Voltage,
    pub current: Current,
}
// --8<-- [end:limits]

/// One measurement at a channel's output terminals.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Clone, Copy)
)]
pub struct Measurement {
    pub voltage: Voltage,
    pub current: Current,
}

// --8<-- [start:error]
/// Why [Channel::set_output] refused to turn the output on.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Clone, Copy),
    ww_repr = u4,
    display
)]
pub enum OutputError {
    /// `voltage_limit` is still 0 V: nothing to turn on.
    NoVoltageSet,
    /// At `voltage_limit` the load would draw {would_draw}, above `current_limit`.
    OverCurrent { would_draw: Current },
}
// --8<-- [end:error]

ww_api::api_error!(OutputError);
