//! `settings_evolution_api` with a new field on a retired slot.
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

// --8<-- [start:retired_reused]
/// What the panel keeps across a reboot. Slot 4 held a field removed before this release.
#[derive(ww_settings::Settings, Clone, Debug, PartialEq)]
pub struct PanelSettings {
    #[setting(slot = 0, default = DimAfter::bounded(10_000))]
    pub dim_after: DimAfter,
    #[setting(slot = 1, default = ArrayString::new())]
    pub name: ArrayString<16>,
    #[setting(slot = 2, default = true)]
    pub sound: bool,
    #[setting(slot = 3, default = false)]
    pub led_on_at_boot: bool,
    #[setting(slot = 4, default = false)]
    pub haptics: bool,
}
// --8<-- [end:retired_reused]
