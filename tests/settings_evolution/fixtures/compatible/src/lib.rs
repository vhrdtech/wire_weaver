//! `settings_evolution_api` after compatible changes: a field renamed, a default changed, a max length raised, a
//! field removed with its slot retired and one added on a new slot.
#![no_std]

use ww_api::prelude::*;
use ww_api::shrink_wrap::ArrayString;
use ww_si::prefix::Milli;
use ww_si::units::Second;
use ww_si::{Fixed, Range};

/// How long the display stays lit after the last touch: 1 s to 60 s in steps of 1 ms.
pub type DimAfter = Fixed<Second, Milli, u16, Range<1_000, 60_000>>;

/// The panel's user interface.
#[ww_api_root]
pub trait Panel {
    /// How long the display stays lit after the last touch.
    #[effect(edit, persist)]
    property!(rw dim_after: DimAfter);
}

// --8<-- [start:compatible]
/// What the panel keeps across a reboot. Slots 3 and 4 held fields removed since.
#[derive(ww_settings::Settings, Clone, Debug, PartialEq)]
#[settings(retired(3, 4))]
pub struct PanelSettings {
    #[setting(slot = 0, default = DimAfter::bounded(20_000))]
    pub dim_delay: DimAfter,
    #[setting(slot = 1, default = ArrayString::new())]
    pub name: ArrayString<32>,
    #[setting(slot = 2, default = true)]
    pub sound: bool,
    #[setting(slot = 5, default = false)]
    pub haptics: bool,
}
// --8<-- [end:compatible]
