//! The API `oven`, printed by `ww api trait` from the description a device gives of itself.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::origins::Celsius;
use ww_si::prefix::One;
use ww_si::units::{Kelvin, Ratio};
use ww_si::{Fixed, Point, RangeDec};

/// A test oven.
#[ww_api_root]
// The device doesn't say what each item changes: check the effect of every one.
#[effect(edit)]
pub trait Api {
    /// Target.
    property!(rw+observe setpoint: Point<Celsius, Fixed<Kelvin, One, f32, RangeDec<0, 100, 0>>>);
    property!(rw+observe led: bool);
    property!(rw+observe mode: Mode);
    property!(rw+observe gain: Fixed<Ratio, One, f32, RangeDec<50, 225, -2>>);
    property!(ro+observe steps: u16);
    fn reset();
}

#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, Clone, Copy, PartialEq, Eq), self_describing, ww_repr = unib32)]
pub enum Mode {
    Off,
    Heat,
    Hold,
}
