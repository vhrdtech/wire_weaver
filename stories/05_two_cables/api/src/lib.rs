//! API of story 05: the burn wires of the rover's avionics.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::Fixed;
use ww_si::prefix::One;
use ww_si::units::Item;

// --8<-- [start:api]
/// The rover's avionics: its burn wires.
#[ww_api_root]
pub trait Avionics {
    /// Fires a burn wire, and returns whether it fired now. A wire fires once.
    #[effect(actuate)]
    fn burn(wire: BurnWire) -> bool;
    /// How many wires have fired.
    #[effect(read)]
    fn burnt() -> Fixed<Item, One, u8>;
}

/// The wires.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, Clone, Copy, PartialEq, Eq), ww_repr = u4)]
pub enum BurnWire {
    /// Holds the mast down.
    Mast,
    /// Holds the hopper's cradle.
    Cradle,
}
// --8<-- [end:api]
