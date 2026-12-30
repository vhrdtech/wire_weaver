//! Test API of `tests/arming`: a machine whose levels are armed through the trait `Arming` (SRV-122).
#![cfg_attr(not(feature = "std"), no_std)]

use lifecycle_api::Percent;
use ww_api::prelude::*;

/// A machine: every way into a handler that a level without a program closes.
#[ww_api_root]
#[effect(actuate)]
trait Machine {
    #[claim]
    ww_impl!(motor: Motor);
    #[lifecycle(hold = required, time = "1 s")]
    ww_impl!(axis[]: Axis);
    ww_impl!(laser: Laser);
    /// Starts the firmware again.
    #[effect(reset)]
    fn restart();
    #[lifecycle(hold = optional, time = "2 s", keep_going = allowed)]
    ww_impl!(fan: Fan);
}

// --8<-- [start:motor]
/// Moves by itself, so it needs a program.
#[ww_trait]
#[lifecycle(hold = required, time = "500 ms", time_max = "1 s", steps = "ramps the speed down", limit = "800 ms")]
#[effect(actuate)]
trait Motor {
    /// Who watches it.
    ww_impl!(arming: ww_arming::Arming);
    /// Bridge on
    #[safe(false)]
    property!(rw enabled: bool);
}
// --8<-- [end:motor]

/// One axis.
#[ww_trait]
#[effect(actuate)]
trait Axis {
    /// Who watches it.
    ww_impl!(arming: ww_arming::Arming);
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
    /// Declares nothing itself: the axis' arming covers it.
    ww_impl!(brake: Brake);
    #[lifecycle(none = "indication only")]
    ww_impl!(lamp: Led);
    /// Sweeps over the whole way while it is open.
    #[effect(actuate)]
    stream!(sweep: u8);
}

/// A laser with a head that is an API of its own.
#[ww_trait]
#[lifecycle(hold = required, time = "1 s")]
#[effect(actuate)]
trait Laser {
    /// Power, dimmed to a pilot beam when a program is done
    #[safe(lost = Percent::bounded(0), closed = Percent::bounded(10))]
    property!(rw power: Percent);
    /// Who watches it: not the first item, unlike elsewhere.
    ww_impl!(arming: ww_arming::Arming);
    /// The head, when one is plugged in.
    mount!(head);
}

/// The brake of an axis.
#[ww_trait]
#[effect(actuate)]
trait Brake {
    /// Released
    property!(rw released: bool);
}

/// Runs without a program too, and goes on without one when a person says so.
#[ww_trait]
#[effect(actuate)]
trait Fan {
    /// Who watches it.
    ww_impl!(arming: ww_arming::Arming);
    /// On
    #[safe(false)]
    property!(rw on: bool);
}

/// Drives nothing.
#[ww_trait]
#[effect(actuate)]
trait Led {
    /// On
    property!(rw on: bool);
}
