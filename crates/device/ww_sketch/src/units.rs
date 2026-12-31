//! Short names for quantities of a sketch: an `f32` in a unit.
//!
//! `static SUPPLY: Cell<Volts> = Cell::new(0.0);`. Any other unit, step or storage is a `Fixed` of `exact_units`.

use exact_units::Fixed;
use exact_units::prefix::{Centi, One};
use exact_units::units::{
    Ampere, Gram, Hertz, Meter, Newton, Ohm, Pascal, Ratio, Second, Volt, Watt,
};

pub use ww_registry::Celsius;

/// An electric current in A.
pub type Amps = Fixed<Ampere, One, f32>;
/// A mass in g.
pub type Grams = Fixed<Gram, One, f32>;
/// A frequency in Hz.
pub type Frequency = Fixed<Hertz, One, f32>;
/// A length in m.
pub type Meters = Fixed<Meter, One, f32>;
/// A force in N.
pub type Newtons = Fixed<Newton, One, f32>;
/// A resistance in Ω.
pub type Ohms = Fixed<Ohm, One, f32>;
/// A pressure in Pa.
pub type Pascals = Fixed<Pascal, One, f32>;
/// A part of a whole in %.
pub type Percent = Fixed<Ratio, Centi, f32>;
/// A time in s.
pub type Seconds = Fixed<Second, One, f32>;
/// A voltage in V.
pub type Volts = Fixed<Volt, One, f32>;
/// A power in W.
pub type Watts = Fixed<Watt, One, f32>;
