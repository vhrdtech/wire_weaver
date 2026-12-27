//! Test API whose answers never change (SRV-121): `tests/encoded` serves it with values and with bytes made at build
//! time.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::{Milli, One};
use ww_si::units::{Hertz, Sample, Volt};
use ww_si::{Fixed, IndexFrom1, Micros, Range};

#[ww_api_root]
#[effect(read)]
pub trait Converter {
    /// What the converter and its channels can do.
    fn capabilities() -> Capabilities<'i>;
    /// The same with an error type; `pick` 1 is `Err(NotFitted)`, 2 the common error `Busy`.
    #[errors(CommonError(Busy), NotFitted)]
    fn capabilities_of(pick: u8) -> Result<Capabilities<'i>, ConverterError>;
    /// A string, which has no length of its own.
    fn name() -> &'i str;

    property!(ro limits: Capabilities<'i>);
    property!(ro label: &'i str);

    const RATING: Rating;
    const MODEL: &'i str;

    ww_impl!(channel[]: Channel);
}

/// [Converter] with nothing but what the book shows (`docs/api/constants.md`).
#[ww_api_root]
#[effect(read)]
pub trait Board {
    // --8<-- [start:board]
    /// What the converter and its channels can do.
    fn capabilities() -> Capabilities<'i>;
    /// The highest values the inputs survive.
    const RATING: Rating;
    // --8<-- [end:board]
}

#[ww_trait]
#[effect(read)]
pub trait Channel {
    /// Differs per channel.
    fn capability() -> ChannelCapability<'i>;
}

/// An input of the converter, from 1.
pub type Input = IndexFrom1<Sample, u8, Range<1, 20>>;
/// The highest voltage a channel reads.
pub type FullScale = Fixed<Volt, Milli, u16, Range<0, 5000>>;

/// What a converter can do.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq))]
pub struct Capabilities<'i> {
    pub calibrated: bool,
    pub sample_rate_max: Fixed<Hertz, One, u32>,
    pub channels: RefVec<'i, ChannelCapability<'i>>,
}

/// What one channel can do.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq))]
pub struct ChannelCapability<'i> {
    pub input: Input,
    pub pin: &'i str,
    pub full_scale: FullScale,
    pub sampling_times: RefVec<'i, Micros<u16>>,
    pub differential_with: Option<Input>,
}

/// The highest values the inputs survive.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Debug, PartialEq),
    self_describing
)]
pub struct Rating {
    pub input_max: Fixed<Volt, Milli, u16>,
}

/// Why a converter can't say what it can do.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Clone, Copy, Debug, PartialEq), ww_repr = u4)]
pub enum ConverterError {
    NotFitted,
}
