//! Test API root for `arming_pytest_device` (SRV-122): levels Python arms. The times are an hour: a test that wants to
//! lose a level asks for a short time.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;

/// A test bench.
#[ww_api_root]
pub trait Bench {
    ww_impl!(motor: Motor);
    ww_impl!(output: Output);
}

/// Moves by itself, so it needs a program.
#[ww_trait]
#[lifecycle(hold = required, time = "3600 s")]
#[effect(actuate)]
pub trait Motor {
    /// Who watches it.
    ww_impl!(arming: ww_arming::Arming);
    /// Bridge on
    #[safe(false)]
    property!(rw enabled: bool);
}

/// May stay on when nobody watches it.
#[ww_trait]
#[lifecycle(hold = optional, time = "3600 s", keep_going = allowed)]
#[effect(actuate)]
pub trait Output {
    /// Who watches it.
    ww_impl!(arming: ww_arming::Arming);
    /// Output on
    #[safe(false)]
    property!(rw on: bool);
}
