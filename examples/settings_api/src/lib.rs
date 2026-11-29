//! API of the settings example: two properties kept across a reboot by `ww_settings`, see `examples/settings`, and
//! the groups of settings the device keeps: [UserSettings] behind the properties, [FactorySettings] from production.
#![no_std]

use ww_api::prelude::*;
use ww_api::shrink_wrap::ArrayString;
use ww_si::prefix::{Micro, Milli};
use ww_si::units::{Second, Volt};
use ww_si::{Fixed, Range};

/// Averaging window of a sensor reading: 10 ms to 10 s in steps of 1 ms.
pub type MeterWindow = Fixed<Second, Milli, u16, Range<10, 10_000>>;

// --8<-- [start:api]
/// Two user settings kept across a reboot by `ww_settings` (see `examples/settings` and the book's chapter
/// "Settings that survive a reboot"): written once changed and left alone for a debounce window, not on every write.
#[ww_api_root]
pub trait SettingsDemo {
    /// Averaging window of a sensor reading.
    #[effect(edit, persist)]
    property!(rw meter_window: MeterWindow);
    /// Whether the user LED lights up at boot.
    #[effect(edit, persist)]
    property!(rw led_on_at_boot: bool);
}
// --8<-- [end:api]

// --8<-- [start:settings]
/// The group kept in `ww_settings`'s [Store](ww_settings::Store), one field per property above, at the same
/// slot across every implementation (`examples/settings`, `examples_mcu/nucleo_g0b1re`,
/// `examples_mcu/nucleo_h743zi2`) so they all read and write the same record shape.
#[derive(ww_settings::Settings, Clone, Debug, PartialEq)]
pub struct UserSettings {
    #[setting(slot = 0, default = MeterWindow::bounded(100))]
    pub meter_window: MeterWindow,
    #[setting(slot = 1, default = false)]
    pub led_on_at_boot: bool,
}
// --8<-- [end:settings]

// --8<-- [start:factory]
/// Offset added to every reading of the sensor, measured at calibration, in steps of 1 µV.
pub type MeterOffset = Fixed<Volt, Micro, i32>;

/// Which sensor a board carries.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, PartialEq, Eq, Clone, Copy), ww_repr = u4)]
pub enum Sensor {
    /// The sensor on the board itself.
    OnBoard,
    /// A probe on the board's connector.
    Probe,
}

/// Production data, written once at the factory and kept by a factory reset: the group of `Key::FACTORY`.
#[derive(ww_settings::Settings, Clone, Debug, PartialEq)]
pub struct FactorySettings {
    #[setting(slot = 0, default = ArrayString::new())]
    pub serial: ArrayString<16>,
    #[setting(slot = 1, default = Sensor::OnBoard)]
    pub sensor: Sensor,
    #[setting(slot = 2, default = MeterOffset::new(0))]
    pub offset: MeterOffset,
}
// --8<-- [end:factory]
