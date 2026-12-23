//! API of a program that other programs reach on a local socket (CLT-57, TOOL-27): a small oscilloscope with
//! methods, properties, observing, every kind of stream and both kinds of sinks, and its local trait `Scope`.
use ww_api::prelude::*;
use ww_si::origins::Celsius;
use ww_si::prefix::{Micro, Milli, One};
use ww_si::units::{Item, Kelvin, Second, Volt};
use ww_si::{Fixed, Point, Range};

/// An oscilloscope for the tests.
#[ww_api_root]
#[effect(edit)]
pub trait ScopeApi {
    /// `input` times `gain`
    #[effect(read)]
    fn amplify(input: Fixed<Volt, Milli, i32>, #[default = 2] gain: i8) -> Fixed<Volt, Milli, i32>;
    /// Arms the trigger at `level`, `ScopeError::OverRange` above 5 V
    fn arm(level: Fixed<Volt, Milli, i32>) -> Result<Shot, ScopeError>;
    /// Never answers
    fn hang();
    /// How many calls of `hang` wait now
    property!(ro hanging: Fixed<Item, One, u32>);
    /// Time of one division
    property!(rw timebase: Fixed<Second, Micro, u32, Range<1, 1000000>>);
    /// Volts at the probe
    property!(rw+observe level: Fixed<Volt, Milli, i32>);
    /// Volts of each input
    property!(rw+observe input[]: Fixed<Volt, Milli, i32>);
    /// Shots 0, 1 and 2, then nothing more
    stream!(shots: Shot);
    /// `count` shots, then the end; `ScopeError::Nothing` for 0
    #[stream(Shot)]
    fn burst(count: Fixed<Item, One, u32>) -> Result<Shot, ScopeError>;
    /// Shots 0, 1 and 2 with their positions, then nothing more
    #[stream(Shot, counted)]
    fn history();
    /// `count` shots with their positions, resent until they arrive
    #[stream(Shot, reliable)]
    fn record(count: Fixed<Item, One, u32>) -> Result<(), ScopeError>;
    /// Samples 0, 1 and 2 in batches, then nothing more
    #[counted]
    #[batched]
    stream!(samples: Sample);
    /// Lines for the log, read back by `log`
    sink!(notes: Note<'i>);
    /// Bytes of a waveform under credit flow control
    #[credit]
    sink!(waveform: [u8]);
    /// What the sinks received, in order
    property!(ro log: RefVec<'i, Note<'i>>);
    /// The trigger
    ww_impl!(trigger: TriggerApi);
    /// The channels, 0 and 1
    ww_impl!(channel[]: ChannelApi);
    /// Temperature around the scope
    property!(rw ambient: Point<Celsius, Fixed<Kelvin, One, i16>>);
    /// `count` shots, then the end; the open answers the first one
    #[stream(Shot)]
    fn sweep(count: Fixed<Item, One, u32>) -> Shot;
    /// `count` shots with their positions, then the end; the open answers the first one
    #[stream(Shot, counted)]
    fn replay(count: Fixed<Item, One, u32>) -> Shot;
}

/// The trigger's settings.
#[ww_trait(local = "Trigger")]
#[effect(edit)]
pub trait TriggerApi {
    /// The edge it waits for
    property!(rw+observe edge: Edge);
}

/// One channel.
#[ww_trait(local = "Channel")]
#[effect(edit)]
pub trait ChannelApi {
    /// Volts per division
    property!(rw scale: Fixed<Volt, Milli, u16>, ScopeError);
    /// Its number, from 0
    #[effect(read)]
    fn number() -> Shot;
}

/// The number of a shot.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct Shot(pub u32);

/// One sample of a waveform.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    series,
    final_structure,
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct Sample {
    /// Volts at the input
    pub level: Fixed<Volt, Milli, i32>,
}

/// A line for the log.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, Clone, PartialEq, Eq))]
pub struct Note<'i> {
    /// What to write
    pub text: &'i str,
    /// The shot it is about
    pub shot: Option<Shot>,
}

/// An edge of a signal.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, Clone, Copy, PartialEq, Eq), ww_repr = u4)]
pub enum Edge {
    /// From low to high
    Rising,
    /// From high to low
    Falling,
}

/// Why the scope refused a call.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, PartialEq, Eq), ww_repr = u4)]
pub enum ScopeError {
    /// Zero shots
    Nothing,
    /// Above `max`, the most it measures
    OverRange { max: Fixed<Volt, Milli, i32> },
}

ww_api::api_error!(ScopeError);

impl core::fmt::Display for ScopeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ScopeError::Nothing => write!(f, "nothing to do"),
            ScopeError::OverRange { max } => write!(f, "above {max}"),
            ScopeError::Unknown(n) => write!(f, "unknown error {n}"),
        }
    }
}

impl core::error::Error for ScopeError {}

/// `Scope`, the API as an async trait, and the traits of its levels.
#[cfg(feature = "local")]
mod local {
    wire_weaver::ww_codegen!(crate::ScopeApi, local_trait = "Scope",);
}
#[cfg(feature = "local")]
pub use local::{Channel, ChannelDyn, Scope, ScopeDyn, Trigger, TriggerDyn};
