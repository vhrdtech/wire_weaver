//! The answer of `flash_budget_api::Capable` as a value (SRV-121): `qemu-flash-answer-value` has it in its image,
//! `build.rs` encodes it for `qemu-flash-answer-encoded`.

use flash_budget_api::{Capabilities, ChannelCapability, FullScale, Input};
use wire_weaver::prelude::*;
use ww_si::Fixed;

pub const CAPABILITIES: Capabilities<'static> = Capabilities {
    sample_rate_max: Fixed::new(2_500_000),
    sampling_times: RefVec::Slice {
        slice: &[
            Fixed::new(94),
            Fixed::new(219),
            Fixed::new(469),
            Fixed::new(1_094),
            Fixed::new(2_344),
            Fixed::new(4_969),
            Fixed::new(10_032),
        ],
    },
    channels: RefVec::Slice {
        slice: &[
            channel(1, "PA0", None),
            channel(2, "PA1", Some(Input::bounded(1))),
            channel(3, "PA2", None),
            channel(4, "PA3", Some(Input::bounded(3))),
            channel(5, "PA4", None),
            channel(6, "PA5", Some(Input::bounded(5))),
            channel(7, "PA6", None),
            channel(8, "PA7", Some(Input::bounded(7))),
            channel(9, "PB0", None),
            channel(10, "PB1", Some(Input::bounded(9))),
            channel(11, "PB2", None),
            channel(12, "PB10", Some(Input::bounded(11))),
            channel(13, "PB11", None),
            channel(14, "PB12", Some(Input::bounded(13))),
            channel(15, "PC4", None),
            channel(16, "PC5", Some(Input::bounded(15))),
        ],
    },
};

const fn channel(
    input: u8,
    pin: &'static str,
    differential_with: Option<Input>,
) -> ChannelCapability<'static> {
    ChannelCapability {
        input: Input::bounded(input),
        pin,
        full_scale: FullScale::bounded(3300),
        differential_with,
    }
}
