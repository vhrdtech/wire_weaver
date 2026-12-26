//! Test API root for `hold_pytest_device` (SRV-118): levels Python takes holds on. The hold times are an hour: a test
//! that wants to lose one asks for a short time.

use ww_api::prelude::*;

/// A test bench.
#[ww_api_root]
pub trait Bench {
    ww_impl!(motor: Motor);
    ww_impl!(output: Output);
}

/// Moves by itself, so it needs a hold.
#[ww_trait]
#[lifecycle(hold = required, time = "3600 s")]
#[effect(actuate)]
pub trait Motor {
    /// Bridge on
    #[safe(false)]
    property!(rw enabled: bool);
}

/// May stay on when nobody watches it.
#[ww_trait]
#[lifecycle(hold = optional, time = "3600 s", keep_going = allowed)]
#[effect(actuate)]
pub trait Output {
    /// Output on
    #[safe(false)]
    property!(rw on: bool);
}
