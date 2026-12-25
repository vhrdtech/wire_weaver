//! Test API of `tests/lifecycle`: a level of each kind of `#[lifecycle]` (API-85).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::Milli;
use ww_si::units::Volt;
use ww_si::{Fixed, Range};

/// An output voltage the supply can set.
pub type Voltage = Fixed<Volt, Milli, u16, Range<0, 5000>>;

/// A test bench.
#[ww_api_root]
trait Bench {
    ww_impl!(motor: Motor);
    #[lifecycle(hold = optional, time = "2 s", keep_going = allowed)]
    ww_impl!(supply[]: Supply);
    #[lifecycle(none = "indication only")]
    ww_impl!(led: Led);
}

/// Moves by itself, so it needs a hold.
#[ww_trait]
#[lifecycle(hold = required, time = "500 ms", time_max = "1 s", steps = "ramps the speed down", limit = "800 ms")]
#[effect(actuate)]
trait Motor {
    /// Bridge on
    #[safe(false)]
    property!(rw enabled: bool);
}

/// One output of a supply.
#[ww_trait]
#[effect(actuate)]
trait Supply {
    /// Output voltage
    #[safe(lost = Voltage::new(0), start = Voltage::new(0))]
    property!(rw voltage: Voltage);
}

/// Drives nothing.
#[ww_trait]
#[effect(actuate)]
trait Led {
    /// On
    property!(rw on: bool);
}
