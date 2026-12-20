//! Test API of `tests/staged`: `#[staged]` properties (API-66) of every shape a commit reaches. A power stage: what
//! its legs do changes at one moment, though the host writes it leg by leg.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::{Centi, Deci, Milli};
use ww_si::units::{Ratio, Second, Volt};
use ww_si::{Fixed, Range};

/// A leg's duty cycle.
pub type Duty = Fixed<Ratio, Centi, u8, Range<0, 100>>;

// --8<-- [start:api]
#[ww_api_root]
#[effect(edit)]
trait Staged {
    /// Output voltage, applied by the next commit
    #[staged]
    property!(rw voltage: Fixed<Volt, Milli, u16>);
    /// The limit the stage trips at; refused by the stage when below the voltage
    #[staged]
    property!(rw limit: Fixed<Volt, Milli, u16>, LimitError);
    /// Written at once, staged or not
    property!(rw ramp: Fixed<Second, Milli, u16>);
    /// Gate delay of each leg
    #[staged]
    property!(wo delay[]: Fixed<Second, Deci, u8>);
    ww_impl!(leg[]: Leg);
    /// Shown on the stage's display
    #[optional]
    #[staged]
    property!(rw label: &'i str);
    /// Nothing in it waits for a commit
    ww_impl!(fan: Fan);
}

#[ww_trait]
#[effect(edit)]
trait Leg {
    #[staged]
    property!(rw duty: Duty);
    #[staged]
    property!(rw enabled: bool);
}

#[ww_trait]
#[effect(edit)]
trait Fan {
    property!(rw duty: Duty);
}
// --8<-- [end:api]

/// Why a limit was refused at the commit.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, PartialEq, Eq, Clone, Copy), ww_repr = u4)]
pub enum LimitError {
    /// Below the voltage applied before it.
    BelowVoltage,
}

ww_api::api_error!(LimitError);
