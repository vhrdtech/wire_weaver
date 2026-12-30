//! Units by their symbol.

use exact_units::Fixed;
use exact_units::prefix::{Centi, Milli, One};
use exact_units::units::{Ampere, Ratio, Volt, Watt};
use ww_registry::{Celsius, NumberShape, NumberType, Quantity, Shape, Value};

/// The units the C interface knows. Each has the definition of its Rust type, so clients can't tell the two apart.
const UNITS: &[(&str, Shape)] = &[
    ("°C", Celsius::SHAPE),
    ("%", <Fixed<Ratio, Centi, f32>>::SHAPE),
    ("V", <Fixed<Volt, One, f32>>::SHAPE),
    ("mV", <Fixed<Volt, Milli, f32>>::SHAPE),
    ("A", <Fixed<Ampere, One, f32>>::SHAPE),
    ("mA", <Fixed<Ampere, Milli, f32>>::SHAPE),
    ("W", <Fixed<Watt, One, f32>>::SHAPE),
];

/// A number stored as `base` in the unit `symbol`; a plain one for an empty symbol, `None` for an unknown one.
pub(crate) fn number(base: NumberType, symbol: &str) -> Option<Shape> {
    let quantity = if symbol.is_empty() {
        None
    } else {
        Some(quantity(symbol)?)
    };
    Some(Shape::Number(NumberShape { base, quantity }))
}

fn quantity(symbol: &str) -> Option<Quantity> {
    let (_, shape) = UNITS.iter().find(|(known, _)| *known == symbol)?;
    match shape {
        Shape::Number(NumberShape { quantity, .. }) => *quantity,
        _ => None,
    }
}
