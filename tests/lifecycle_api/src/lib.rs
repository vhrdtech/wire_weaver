//! Test API of `tests/lifecycle`: a level of each kind of `#[lifecycle]` (API-85).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::{Centi, Milli};
use ww_si::units::{Ratio, Volt};
use ww_si::{Fixed, Range};

/// An output voltage the supply can set.
pub type Voltage = Fixed<Volt, Milli, u16, Range<0, 5000>>;

/// Speed of an axis, power of a laser.
pub type Percent = Fixed<Ratio, Centi, u8, Range<0, 100>>;

/// A test bench.
#[ww_api_root]
trait Bench {
    ww_impl!(motor: Motor);
    #[lifecycle(hold = optional, time = "2 s", keep_going = allowed)]
    #[claim]
    ww_impl!(supply[]: Supply);
    #[lifecycle(none = "indication only")]
    ww_impl!(led: Led);
}

// --8<-- [start:motor]
/// Moves by itself, so a program must arm it.
#[ww_trait]
#[lifecycle(hold = required, time = "500 ms", time_max = "1 s", steps = "ramps the speed down", limit = "800 ms")]
#[effect(actuate)]
trait Motor {
    /// Bridge on
    #[safe(false)]
    property!(rw enabled: bool);
}
// --8<-- [end:motor]

/// One output of a supply.
#[ww_trait]
#[effect(actuate)]
trait Supply {
    /// Output voltage
    #[safe(lost = Voltage::bounded(0), start = Voltage::bounded(0))]
    property!(rw voltage: Voltage);
}

/// Drives nothing.
#[ww_trait]
#[effect(actuate)]
trait Led {
    /// On
    property!(rw on: bool);
}

/// A machine: every way into a handler that a hold can close.
#[ww_api_root]
#[effect(actuate)]
trait Machine {
    ww_impl!(motor: Motor);
    #[lifecycle(hold = required, time = "1 s")]
    ww_impl!(axis[]: Axis);
    ww_impl!(laser: Laser);
    /// Starts the firmware again.
    #[effect(reset)]
    fn restart();
}

/// One axis.
#[ww_trait]
#[effect(actuate)]
trait Axis {
    /// Speed, applied by a commit
    #[safe(Percent::bounded(0))]
    #[staged]
    property!(rw speed: Percent);
    /// Turns the scale round, moves nothing
    #[effect(edit)]
    property!(rw inverted: bool);
    /// One step.
    fn jog();
    /// The way home.
    fn home();
    /// Points to go through
    #[credit]
    sink!(plan: [u8]);
    /// Declares nothing itself: the axis' hold covers it.
    ww_impl!(brake: Brake);
    #[lifecycle(none = "indication only")]
    ww_impl!(lamp: Led);
    /// Sweeps over the whole way while it is open.
    #[effect(actuate)]
    stream!(sweep: u8);
}

/// The brake of an axis.
#[ww_trait]
#[effect(actuate)]
trait Brake {
    /// Released
    property!(rw released: bool);
}

/// A laser with a head that is an API of its own.
#[ww_trait]
#[lifecycle(hold = required, time = "1 s")]
#[effect(actuate)]
trait Laser {
    /// Power, dimmed to a pilot beam when a program is done
    #[safe(lost = Percent::bounded(0), closed = Percent::bounded(10))]
    property!(rw power: Percent);
    /// The head, when one is plugged in.
    mount!(head);
}

/// A rack: a hold over an array with more elements than places.
#[ww_api_root]
trait Rack {
    #[lifecycle(hold = required, time = "1 s")]
    ww_impl!(bay: Bay);
}

/// A shutter: a hold on a level without a property, so nothing of it can have a safe value.
#[ww_api_root]
trait Shutter {
    #[lifecycle(hold = required, time = "1 s", steps = "closes the shutter", limit = "100 ms")]
    ww_impl!(blade: Blade);
}

/// The blade of a shutter.
#[ww_trait]
trait Blade {
    /// Opens it.
    #[effect(actuate)]
    fn open();
}

/// The slots of a rack.
#[ww_trait]
trait Bay {
    ww_impl!(slot[]: Slot);
    /// Names no hold of its own: the one the bay requires goes on.
    #[lifecycle(steps = "lets the door swing shut", limit = "100 ms")]
    ww_impl!(door: Door);
}

/// The door of a bay.
#[ww_trait]
trait Door {
    /// Open
    #[safe(false)]
    #[effect(actuate)]
    property!(rw open: bool);
    /// Lets the heaters run with the door open
    #[effect(unprotect)]
    property!(rw bypass: bool);
    /// Blows the fuse that locks the door for good
    #[effect(permanent)]
    property!(rw sealed: bool);
}

/// One slot. It declares no hold: the bay's covers it.
#[ww_trait]
#[effect(actuate)]
trait Slot {
    /// Heater power
    #[safe(Percent::bounded(0))]
    property!(rw power: Percent);
}
