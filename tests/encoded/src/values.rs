//! What the converter can do, as ordinary Rust values: `build.rs` encodes them, and the servers that encode on every
//! request use them as they are.

use encoded_api::{Capabilities, ChannelCapability, FullScale, Input, Rating};
use wire_weaver::prelude::*;
use ww_si::{Fixed, Micros};

// --8<-- [start:values]
pub const CHANNELS: &[ChannelCapability<'static>] = &[
    channel(1, "PA0", None),
    channel(2, "PA1", Some(Input::bounded(1))),
    channel(3, "PA4", None),
];

const SAMPLING_TIMES: &[Micros<u16>] = &[Micros::new(2), Micros::new(10), Micros::new(160)];

const fn channel(
    input: u8,
    pin: &'static str,
    differential_with: Option<Input>,
) -> ChannelCapability<'static> {
    ChannelCapability {
        input: Input::bounded(input),
        pin,
        full_scale: FullScale::bounded(3300),
        sampling_times: RefVec::Slice {
            slice: SAMPLING_TIMES,
        },
        differential_with,
    }
}

pub const CAPABILITIES: Capabilities<'static> = Capabilities {
    calibrated: true,
    sample_rate_max: Fixed::new(2_500_000),
    channels: RefVec::Slice { slice: CHANNELS },
};
// --8<-- [end:values]

pub const RATING: Rating = Rating {
    input_max: Fixed::new(4000),
};

pub const NAME: &str = "converter";
