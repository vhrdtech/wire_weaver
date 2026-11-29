//! API of the media box example's home hub: a lamp the box reaches through its `hub` mount slot. The hub runs as a
//! process of its own; the box knows its API only once the hub is up.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::Centi;
use ww_si::units::Ratio;
use ww_si::{Fixed, Range};

/// Brightness of a light: 0 % to 100 % in steps of 1 %.
pub type Brightness = Fixed<Ratio, Centi, u8, Range<0, 100>>;

// --8<-- [start:root]
/// The home hub.
#[ww_api_root]
#[effect(edit)]
pub trait Hub {
    /// The living room lamp.
    ww_impl!(lamp: Lamp);
}

/// A dimmable lamp.
#[ww_trait]
#[effect(edit)]
pub trait Lamp {
    /// Switches the lamp and returns whether it is on now.
    fn toggle() -> bool;
    /// Whether the lamp is on.
    property!(ro+observe on: bool);
    /// How bright the lamp is while on.
    property!(rw brightness: Fixed<Ratio, Centi, u8, Range<0, 100>>);
}
// --8<-- [end:root]
