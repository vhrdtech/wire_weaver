//! Revision w1.1: every property gained `+observe`, nothing moved.
use ww_api::prelude::*;
use ww_si::Fixed;
use ww_si::prefix::One;
use ww_si::units::Item;

#[ww_api_root(wire = "w1.1")]
#[effect(edit)]
pub trait Bench {
    /// Counts up on the device every millisecond
    property!(ro+observe ticks: Fixed<Item, One, u32>);
    /// Written by hosts
    property!(rw+observe status: u8);
    property!(ro+observe load: Fixed<Item, One, u16>);
    ww_impl!(bus: Bus);
}

/// A level of its own, observable only at w1.1
#[ww_trait]
#[effect(edit)]
pub trait Bus {
    property!(ro+observe state: u8);
    property!(ro+observe+batched errors: Fixed<Item, One, u32>);
}
