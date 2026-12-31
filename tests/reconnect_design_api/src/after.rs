//! The design the device comes back with.
use ww_api::prelude::*;
use ww_si::Fixed;
use ww_si::prefix::Centi;
use ww_si::units::Ratio;

#[ww_api_root]
#[effect(edit)]
trait Design {
    /// The same in both designs
    fn ping();
    /// Its id is that of [open](super::before) in the other design
    fn close();
    /// Its id is that of [close](super::before) in the other design
    fn open(by: Fixed<Ratio, Centi, u8>);
}
