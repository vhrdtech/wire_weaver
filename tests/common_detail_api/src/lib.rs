//! A device's common-error detail type (API-80): `#[ww_api_root(detail = Holder)]`, and `Led`, a stand-in for a
//! standard library trait, mounted at `led`. The stand-in knows nothing of `Holder`; the device's handlers refuse
//! with `InUse { by: Detail::Typed(Holder::Leds) }`.

use ww_api::prelude::*;

// --8<-- [start:root]
#[ww_api_root(detail = Holder)]
trait Board {
    ww_impl!(led: Led);

    #[effect(actuate)]
    /// Takes the LEDs for a session; refused while another holds them.
    fn claim() -> Result<(), LedError>;
    #[effect(actuate)]
    /// Takes every LED; refused while another holds them.
    fn claim_all();
}
// --8<-- [end:root]

/// A stand-in for a standard library trait: an error type of its own, and a method without one.
#[ww_trait]
#[effect(actuate)]
trait Led {
    /// Turns the LED on or off; refused while the LEDs are held.
    fn set(on: bool) -> Result<(), LedError>;
    /// Toggles the LED; refused while the LEDs are held.
    fn toggle();
}

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    display,
    derive(Debug, PartialEq, Eq, Clone),
    ww_repr = unib32
)]
pub enum LedError {
    /// The LED is broken.
    Broken,
}

ww_api::api_error!(LedError);

// --8<-- [start:holder]
/// Who holds a resource of the board: the detail of its `InUse` and `Refused` common errors. Its owned form and
/// `Display` (the variant's doc line) are what a client decodes and prints.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    display,
    derive(Debug, PartialEq, Eq, Clone, Copy),
    ww_repr = unib32
)]
pub enum Holder {
    /// the LEDs
    Leds,
    /// the console
    Console,
}
// --8<-- [end:holder]
