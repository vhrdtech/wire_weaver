//! API of the media box example: a TV box with its own volume and inputs, and two kinds of mount slots. `hub` holds
//! the home hub's API, served by the hub's process; `apps` holds the API of any app that runs on the box, by name.
//! The box knows neither API when it is built: each comes with its backend at run time.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::Centi;
use ww_si::units::{Item, Ratio};
use ww_si::{Fixed, IndexFrom1, Range};

/// Sound volume: 0 % to 100 % in steps of 1 %.
pub type Volume = Fixed<Ratio, Centi, u8, Range<0, 100>>;

/// An HDMI input as printed on the box: 1 to 4.
pub type InputNumber = IndexFrom1<Item, u8, Range<1, 4>>;

// --8<-- [start:root]
/// The media box.
#[ww_api_root]
#[effect(edit)]
pub trait MediaBox {
    /// The home hub, while its process runs.
    mount!(hub: media_hub_api);
    /// Apps by name: any program on the box can serve one.
    mounts!(apps);
    /// Sound volume.
    property!(rw+observe volume: Fixed<Ratio, Centi, u8, Range<0, 100>>);
    /// The input on screen.
    property!(rw+observe input: IndexFrom1<Item, u8, Range<1, 4>>);
}
// --8<-- [end:root]
