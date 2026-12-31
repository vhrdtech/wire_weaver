//! Units by their symbol.

use exact_units::prefix::{
    Centi, Deci, Gibi, Giga, Hecto, Kibi, Kilo, Mebi, Mega, Micro, Milli, Nano, One, Pico, Tera,
};
use exact_units::units::{
    Acceleration, Ampere, AngularAcceleration, AngularVelocity, Area, Baud, Bit, Byte, Candela,
    Coulomb, Day, Decibel, Degree, Density, Farad, Gram, Henry, Hertz, Hour, Joule, Kelvin, Litre,
    Lumen, Lux, MassFlow, Meter, Minute, Mole, Newton, Ohm, Pascal, Radian, Ratio, Second, Siemens,
    Speed, Tesla, Torque, Turn, Var, Volt, VoltAmpere, Volume, VolumetricFlow, Watt, Weber,
};
use exact_units::{Fixed, FixedScale, PrefixPolicy, ScaleDef, Unit};
use ww_registry::{Celsius, NumberShape, NumberType, Quantity, Shape, Value};

use crate::raw::Plain;

exact_units::unit! {
    /// Revolutions per minute, rpm: `exact_units` has no marker of it.
    pub struct RevolutionPerMinute = "rpm" (long "revolution per minute" plural "revolutions per minute", prefixes only [Kilo]),
        [rad 1, s -1], Exact(1 / 30, pi 1);
}

/// What `T` measures, by the definitions of its Rust type.
const fn of<T: Value>() -> Quantity {
    match T::SHAPE {
        Shape::Number(NumberShape {
            quantity: Some(quantity),
            ..
        }) => quantity,
        // spirit-level: allow(C0005) evaluated when the crate is built
        _ => panic!("a number with a unit"),
    }
}

const fn unit<U: Unit>() -> Quantity {
    of::<Fixed<U, One, f32>>()
}

const fn scale<P: FixedScale>() -> &'static ScaleDef {
    of::<Fixed<Ratio, P, f32>>().scale
}

/// Symbols that aren't a unit with a prefix in front.
static WHOLE: &[(&str, Quantity)] = &[
    ("°C", of::<Celsius>()),
    ("degC", of::<Celsius>()),
    ("%", of::<Fixed<Ratio, Centi, f32>>()),
    ("ppm", of::<Fixed<Ratio, Micro, f32>>()),
    ("ppb", of::<Fixed<Ratio, Nano, f32>>()),
    ("mm/s", of::<Fixed<Speed, Milli, f32>>()),
    ("mm/s²", of::<Fixed<Acceleration, Milli, f32>>()),
    ("mm/s2", of::<Fixed<Acceleration, Milli, f32>>()),
    ("mN·m", of::<Fixed<Torque, Milli, f32>>()),
    ("mN.m", of::<Fixed<Torque, Milli, f32>>()),
];

/// The units with their symbols, in Unicode and in the ASCII of UCUM: `Ω` and `Ohm`, `m/s²` and `m/s2`.
static UNITS: &[Quantity] = &[
    unit::<Second>(),
    unit::<Minute>(),
    unit::<Hour>(),
    unit::<Day>(),
    unit::<Hertz>(),
    unit::<Baud>(),
    unit::<Ampere>(),
    unit::<Volt>(),
    unit::<Ohm>(),
    unit::<Farad>(),
    unit::<Siemens>(),
    unit::<Henry>(),
    unit::<Coulomb>(),
    unit::<Watt>(),
    unit::<VoltAmpere>(),
    unit::<Var>(),
    unit::<Weber>(),
    unit::<Tesla>(),
    unit::<Meter>(),
    unit::<Gram>(),
    unit::<Newton>(),
    unit::<Pascal>(),
    unit::<Joule>(),
    unit::<Torque>(),
    unit::<Litre>(),
    unit::<VolumetricFlow>(),
    unit::<MassFlow>(),
    unit::<Speed>(),
    unit::<Acceleration>(),
    unit::<Area>(),
    unit::<Volume>(),
    unit::<Density>(),
    unit::<Radian>(),
    unit::<Degree>(),
    unit::<Turn>(),
    unit::<AngularVelocity>(),
    unit::<AngularAcceleration>(),
    unit::<RevolutionPerMinute>(),
    unit::<Kelvin>(),
    unit::<Mole>(),
    unit::<Candela>(),
    unit::<Lumen>(),
    unit::<Lux>(),
    unit::<Decibel>(),
    unit::<Bit>(),
    unit::<Byte>(),
];

/// The prefixes, each with its symbols.
static PREFIXES: &[(&str, &ScaleDef)] = &[
    ("p", scale::<Pico>()),
    ("n", scale::<Nano>()),
    // the micro sign, the Greek letter keyboards give, and ASCII
    ("\u{b5}", scale::<Micro>()),
    ("\u{3bc}", scale::<Micro>()),
    ("u", scale::<Micro>()),
    ("m", scale::<Milli>()),
    ("c", scale::<Centi>()),
    ("d", scale::<Deci>()),
    ("h", scale::<Hecto>()),
    ("k", scale::<Kilo>()),
    ("M", scale::<Mega>()),
    ("G", scale::<Giga>()),
    ("T", scale::<Tera>()),
    ("Ki", scale::<Kibi>()),
    ("Mi", scale::<Mebi>()),
    ("Gi", scale::<Gibi>()),
];

/// The shape of a C variable of the type `plain` in the unit `symbol`; `None` for an unknown unit, and for a `bool`
/// with any.
pub(crate) fn shape(plain: Plain, symbol: &str) -> Option<Shape> {
    match plain {
        Plain::Bool => symbol.is_empty().then_some(Shape::Bool),
        Plain::Number(base) => number(base, symbol),
    }
}

/// A number stored as `base` in the unit `symbol`; a plain one for an empty symbol, `None` for an unknown one.
fn number(base: NumberType, symbol: &str) -> Option<Shape> {
    let quantity = if symbol.is_empty() {
        None
    } else {
        Some(quantity(symbol)?)
    };
    Some(Shape::Number(NumberShape { base, quantity }))
}

fn quantity(symbol: &str) -> Option<Quantity> {
    // a unit before a prefix: `min` is a minute, `Pa` a pascal
    if let Some((_, quantity)) = WHOLE.iter().find(|(known, _)| *known == symbol) {
        return Some(*quantity);
    }
    if let Some(quantity) = plain(symbol) {
        return Some(*quantity);
    }
    PREFIXES.iter().find_map(|&(prefix, scale)| {
        let quantity = plain(symbol.strip_prefix(prefix)?)?;
        takes(quantity, scale).then_some(Quantity { scale, ..*quantity })
    })
}

/// The unit written `symbol`, without a prefix.
fn plain(symbol: &str) -> Option<&'static Quantity> {
    UNITS.iter().find(|quantity| {
        let names = &quantity.unit.names;
        names.symbol == symbol || names.ucum == Some(symbol)
    })
}

/// Whether the unit is written with this prefix.
fn takes(quantity: &Quantity, scale: &ScaleDef) -> bool {
    let prefixes = &quantity.unit.names.prefixes;
    match scale.runtime {
        Some(prefix) => prefixes.allows(prefix),
        None => matches!(prefixes, PrefixPolicy::DecimalAndBinary),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of the unit and of its step, and whether it counts from a zero of its own.
    fn found(symbol: &str) -> Option<(&'static str, &'static str, bool)> {
        let quantity = quantity(symbol)?;
        let has_origin = quantity.origin.is_some();
        Some((quantity.unit.id.name, quantity.scale.name, has_origin))
    }

    /// A symbol gives the unit and the step of the Rust type, in Unicode and in ASCII.
    #[test]
    fn a_symbol_names_the_unit_of_a_rust_type() {
        let cases = [
            ("V", "Volt", "One"),
            ("mV", "Volt", "Milli"),
            ("%", "Ratio", "Centi"),
            ("ppm", "Ratio", "Micro"),
            ("kOhm", "Ohm", "Kilo"),
            ("k\u{3a9}", "Ohm", "Kilo"),
            ("\u{b5}s", "Second", "Micro"),
            ("us", "Second", "Micro"),
            ("min", "Minute", "One"),
            ("Pa", "Pascal", "One"),
            ("hPa", "Pascal", "Hecto"),
            ("kg", "Gram", "Kilo"),
            ("cd", "Candela", "One"),
            ("m", "Meter", "One"),
            ("mm/s", "Speed", "Milli"),
            ("m/s²", "Acceleration", "One"),
            ("m/s2", "Acceleration", "One"),
            ("rpm", "RevolutionPerMinute", "One"),
            ("KiB", "Byte", "Kibi"),
            ("°", "Degree", "One"),
        ];
        for (symbol, unit, step) in cases {
            assert_eq!(found(symbol), Some((unit, step, false)), "{symbol}");
        }
        assert_eq!(found("°C"), Some(("Kelvin", "One", true)));
        assert_eq!(found("degC"), found("°C"));
    }

    /// What is no known unit, or no prefix a unit takes, is unknown and not a guess.
    #[test]
    fn an_unknown_symbol_is_refused() {
        for symbol in ["furlong", "k", "mm²", "mmin", "KiV", "v", " V", "mrpm"] {
            assert_eq!(found(symbol), None, "{symbol}");
        }
    }

    /// Two units of one symbol would hide the second.
    #[test]
    fn every_symbol_is_its_own_unit() {
        for quantity in UNITS {
            let names = quantity.unit.names;
            for symbol in [Some(names.symbol), names.ucum].into_iter().flatten() {
                let found = found(symbol).map(|(name, step, _)| (name, step));
                assert_eq!(found, Some((quantity.unit.id.name, "One")), "{symbol}");
            }
        }
    }
}
