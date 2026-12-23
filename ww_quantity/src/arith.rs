//! Arithmetic, order and equality of [DynQuantity], by the rules `exact_units` has for its typed values: two
//! quantities add and compare only within one kind ([same_quantity]), a product or a quotient gets the unit of
//! `exact_units`' product table (`V · A` is a watt), a point moves by a vector and two points differ by one.
//!
//! Numbers are worked out as exact fractions, a float by its shortest decimal text (as a write into a `Fixed` reads
//! it), and come out as an integer where one of the operands' scales or an SI prefix holds the result whole:
//! `1 V + 300 mV` is `1300 mV`. What no integer holds (`1 V / 3`), and what leaves the fractions' 128 bits, is the
//! nearest `f64`.

use crate::{
    DynPrefix, DynQuantity, DynUnit, decimal_of, float_number, same_quantity, whole_number,
};
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use ww_numeric::NumericValue;
use ww_self::OriginDefOwned;
use ww_si::exact_units::{Fraction, Rounding};
use ww_si::{Magnitude, Prefix};

/// The product table of `exact_units` (its `products.rs`), `a · b = c`: also read as `b · a = c`, `c / a = b` and
/// `c / b = a`. A product without a line here is a compound unit, `V·m`. A copy: exact_units 0.2 keeps its table
/// private; `product_table_is_the_one_of_exact_units` compares the two.
const PRODUCTS: &[[&str; 3]] = &[
    ["Volt", "Ampere", "Watt"],
    ["Ampere", "Ohm", "Volt"],
    ["Henry", "Ampere", "Weber"],
    ["Farad", "Volt", "Coulomb"],
    ["Ampere", "Second", "Coulomb"],
    ["Volt", "Second", "Weber"],
    ["Watt", "Second", "Joule"],
    ["Torque", "AngularVelocity", "Watt"],
    ["Torque", "Radian", "Joule"],
    ["MomentOfInertia", "AngularVelocity", "AngularMomentum"],
    ["MomentOfInertia", "AngularAcceleration", "Torque"],
    ["Torque", "Second", "AngularMomentum"],
    ["AngularVelocity", "Second", "Radian"],
    ["Hertz", "Radian", "AngularVelocity"],
    ["HertzPerSecond", "Radian", "AngularAcceleration"],
    ["Speed", "Second", "Meter"],
    ["Acceleration", "Second", "Speed"],
    ["Gram", "Acceleration", "Newton"],
    ["Newton", "Meter", "Joule"],
    ["Hertz", "Second", "Ratio"],
    ["HertzPerSecond", "Second", "Hertz"],
    ["Candela", "Steradian", "Lumen"],
    ["RadiantIntensity", "Steradian", "Watt"],
];

/// The powers of π a unit's scale is looked for: an angle's (`°` is π/180 rad), its inverse's and their squares'.
const PI_POWERS: [i8; 5] = [0, 1, -1, 2, -2];

/// Why two quantities have no sum, product or order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArithError {
    /// The units, or a point's origin, don't allow it: a sentence naming both sides.
    Units(String),
    /// The divisor is 0.
    DivisionByZero,
}

impl fmt::Display for ArithError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArithError::Units(why) => f.write_str(why),
            ArithError::DivisionByZero => f.write_str("division of a quantity by zero"),
        }
    }
}

impl std::error::Error for ArithError {}

/// A quantity's value for comparing: in coherent SI, or in its own unit where that has no exact factor to SI.
enum Comparable {
    /// `value · π^pi`.
    Exact {
        pi: i8,
        value: Fraction,
    },
    Approx(f64),
}

impl DynQuantity {
    /// `self + o`: the same kind of quantity, any scale and unit of it (`1 V + 300 mV` is `1300 mV`, `1 min + 30 s`
    /// is `1.5 min`), the result in `self`'s unit. A point plus a vector is a point; two points don't add.
    pub fn checked_add(&self, o: &DynQuantity) -> Result<DynQuantity, ArithError> {
        self.sum(o, false)
    }

    /// `self - o`, as [checked_add](Self::checked_add): a point minus a vector is a point, two points of one origin
    /// differ by a vector (`25 °C - 20 °C` is `5 K`), the short way round for one that wraps (a heading).
    pub fn checked_sub(&self, o: &DynQuantity) -> Result<DynQuantity, ArithError> {
        self.sum(o, true)
    }

    /// `self · n` for a plain number. A point has no multiple.
    pub fn checked_scale(&self, n: &NumericValue) -> Result<DynQuantity, ArithError> {
        self.no_point("multiplied")?;
        let exact = self.in_unit().zip(exact_number(n));
        Ok(self.rebuilt(Number {
            exact: exact.and_then(|(a, n)| a.checked_mul(n)),
            approx: self.approx() * n.to_f64(),
            float: self.value.is_float() || n.is_float(),
        }))
    }

    /// `self / n` for a plain number.
    pub fn checked_unscale(&self, n: &NumericValue) -> Result<DynQuantity, ArithError> {
        self.no_point("divided")?;
        if n.to_f64() == 0.0 {
            return Err(ArithError::DivisionByZero);
        }
        let exact = self.in_unit().zip(exact_number(n));
        Ok(self.rebuilt(Number {
            exact: exact.and_then(|(a, n)| a.checked_div(n)),
            approx: self.approx() / n.to_f64(),
            float: self.value.is_float() || n.is_float(),
        }))
    }

    /// `self · o`, in the unit of `exact_units`' product table (`V · A` is W) or a compound one (`V·m`).
    pub fn checked_mul(&self, o: &DynQuantity) -> Result<DynQuantity, ArithError> {
        self.no_point("multiplied")?;
        o.no_point("multiplied")?;
        let unit = product(&self.unit, &o.unit);
        let compound = DynUnit::Times(Box::new(self.unit.clone()), Box::new(o.unit.clone()));
        let factor = Factor::between(&compound, &unit);
        let exact = self.in_unit().zip(o.in_unit()).zip(factor.exact);
        let number = Number {
            exact: exact.and_then(|((a, b), f)| a.checked_mul(b)?.checked_mul(f)),
            approx: self.approx() * o.approx() * factor.approx,
            float: self.value.is_float() || o.value.is_float(),
        };
        let scale = self.prefix.magnitude().zip(o.prefix.magnitude());
        let scale = scale.and_then(|(a, b)| a.checked_mul(b).ok());
        Ok(number.at_scale(scale, unit))
    }

    /// `self / o`, as [checked_mul](Self::checked_mul): `V / A` is Ω, two quantities of one dimension a ratio.
    pub fn checked_div(&self, o: &DynQuantity) -> Result<DynQuantity, ArithError> {
        self.no_point("divided")?;
        o.no_point("divided by")?;
        if o.value.to_f64() == 0.0 {
            return Err(ArithError::DivisionByZero);
        }
        let unit = quotient(&self.unit, &o.unit);
        let compound = DynUnit::Per(Box::new(self.unit.clone()), Box::new(o.unit.clone()));
        let factor = Factor::between(&compound, &unit);
        let exact = self.in_unit().zip(o.in_unit()).zip(factor.exact);
        let number = Number {
            exact: exact.and_then(|((a, b), f)| a.checked_div(b)?.checked_mul(f)),
            approx: self.approx() / o.approx() * factor.approx,
            float: self.value.is_float() || o.value.is_float(),
        };
        let scale = self.prefix.magnitude().zip(o.prefix.magnitude());
        let scale = scale.and_then(|(a, b)| a.checked_div(b).ok());
        Ok(number.at_scale(scale, unit))
    }

    /// `-self`. A point has no negative.
    pub fn checked_neg(&self) -> Result<DynQuantity, ArithError> {
        self.no_point("negated")?;
        let value = match self.value {
            NumericValue::F32(x) => NumericValue::F32(-x),
            NumericValue::F64(x) => NumericValue::F64(-x),
            n => match n.to_i128().and_then(i128::checked_neg) {
                Some(i) => whole_number(i),
                None => NumericValue::F64(-n.to_f64()),
            },
        };
        Ok(DynQuantity {
            prefix: self.prefix.clone(),
            value,
            unit: self.unit.clone(),
            storage: None,
            origin: None,
        })
    }

    /// `|self|`. A point has none.
    pub fn checked_abs(&self) -> Result<DynQuantity, ArithError> {
        self.no_point("made absolute")?;
        match self.value.to_f64().is_sign_negative() {
            true => self.checked_neg(),
            false => Ok(DynQuantity {
                storage: None,
                ..self.clone()
            }),
        }
    }

    /// How `self` and `o` order, by value and not by how they are written (`1 V` is above `999 mV`); `None` where
    /// one is NaN. An error between two kinds of quantity, two origins, or a point and a vector.
    pub fn checked_cmp(&self, o: &DynQuantity) -> Result<Option<Ordering>, ArithError> {
        if self.origin != o.origin {
            return Err(ArithError::Units(format!(
                "{} and {} don't compare: {}",
                self,
                o,
                origins(self, o)
            )));
        }
        if !same_quantity(&self.unit, &o.unit) {
            return Err(self.mismatch(o, "don't compare"));
        }
        if self.unit != o.unit && (self.unit.magnitude().is_none() || o.unit.magnitude().is_none())
        {
            // no exact factor between them
            return Ok(self
                .to_si_f64()
                .zip(o.to_si_f64())
                .and_then(|(a, b)| a.partial_cmp(&b)));
        }
        Ok(match (self.comparable(), o.comparable()) {
            (Comparable::Exact { pi: p, value: a }, Comparable::Exact { pi: q, value: b })
                if p == q || a.is_zero() || b.is_zero() =>
            {
                Some(a.compare(b))
            }
            (a, b) => a.to_f64().partial_cmp(&b.to_f64()),
        })
    }

    /// Whether `self` and `o` are the same value of the same kind of quantity: `3300 mV` and `3.3 V`, `60 s` and
    /// `1 min`; two points only of one origin. NaN equals nothing. [hash_value](Self::hash_value) agrees with it.
    pub fn same_value(&self, o: &DynQuantity) -> bool {
        if self.origin != o.origin || !same_quantity(&self.unit, &o.unit) {
            return false;
        }
        if self.unit != o.unit && (self.unit.magnitude().is_none() || o.unit.magnitude().is_none())
        {
            return false;
        }
        match (self.comparable(), o.comparable()) {
            (Comparable::Exact { pi: p, value: a }, Comparable::Exact { pi: q, value: b }) => {
                p == q && a == b
            }
            (Comparable::Approx(a), Comparable::Approx(b)) => a == b,
            _ => false,
        }
    }

    /// Hashes the value as [same_value](Self::same_value) compares it: equal quantities hash the same, however they
    /// are written.
    pub fn hash_value<H: Hasher>(&self, state: &mut H) {
        self.origin_name().hash(state);
        match self.comparable() {
            Comparable::Exact { pi, value } => (pi, value).hash(state),
            // -0 equals 0
            Comparable::Approx(x) => (x + 0.0).to_bits().hash(state),
        }
    }

    /// The number of a quantity without a dimension (`50 %` is 0.5), `None` for any other: a radian and a count
    /// have one of their own.
    pub fn dimensionless(&self) -> Option<f64> {
        let dim = self.unit.dim()?;
        if self.origin.is_some() || !dim.as_dim().is_one() {
            return None;
        }
        self.to_si_f64()
    }

    fn sum(&self, o: &DynQuantity, subtract: bool) -> Result<DynQuantity, ArithError> {
        let op = if subtract { "-" } else { "+" };
        let origin = match (&self.origin, &o.origin) {
            (None, None) => None,
            (Some(origin), None) => Some(origin),
            (Some(a), Some(b)) if subtract && a == b => None,
            (Some(_), Some(_)) if !subtract => {
                return Err(ArithError::Units(format!(
                    "{self} + {o}: two points don't add, a point and a difference do"
                )));
            }
            _ => {
                return Err(ArithError::Units(format!(
                    "{self} {op} {o}: {}",
                    origins(self, o)
                )));
            }
        };
        if !same_quantity(&self.unit, &o.unit) {
            return Err(self.mismatch(
                o,
                &format!("have no {}", if subtract { "difference" } else { "sum" }),
            ));
        }
        let factor = Factor::between(&o.unit, &self.unit);
        let exact = self.in_unit().zip(o.in_unit()).zip(factor.exact);
        let exact = exact.and_then(|((a, b), f)| {
            let b = b.checked_mul(f)?;
            if subtract {
                a.checked_sub(b)
            } else {
                a.checked_add(b)
            }
        });
        let b = o.approx() * factor.approx;
        let number = Number {
            exact,
            approx: self.approx() + if subtract { -b } else { b },
            float: self.value.is_float() || o.value.is_float(),
        };
        let number = match self.origin.as_ref().and_then(|origin| origin.modulus) {
            Some(period) => number.wrapped(&period, origin.is_none()),
            None => number,
        };
        let scales = match self.unit == o.unit {
            true => vec![self.prefix.clone(), o.prefix.clone()],
            false => vec![self.prefix.clone()],
        };
        let (prefix, value) = number.stored(&scales, &[]);
        Ok(DynQuantity {
            prefix,
            value,
            unit: self.unit.clone(),
            storage: None,
            origin: origin.cloned(),
        })
    }

    /// This quantity's unit with another number, in its own prefix where that holds it.
    fn rebuilt(&self, number: Number) -> DynQuantity {
        let (prefix, value) = number.stored(std::slice::from_ref(&self.prefix), &[]);
        DynQuantity {
            prefix,
            value,
            unit: self.unit.clone(),
            storage: None,
            origin: None,
        }
    }

    /// The value in the unit itself, exactly: a point's from its origin.
    fn in_unit(&self) -> Option<Fraction> {
        exact_number(&self.value)?.checked_mul(Fraction::from_magnitude(&self.prefix.magnitude()?)?)
    }

    fn approx(&self) -> f64 {
        self.prefix.scale_f64(self.value.to_f64())
    }

    fn comparable(&self) -> Comparable {
        let modulus = self.origin.as_ref().and_then(|origin| origin.modulus);
        let in_unit = match (self.in_unit(), &modulus) {
            (Some(x), Some(period)) => Fraction::from_magnitude(period).and_then(|m| rem(x, m)),
            (x, _) => x,
        };
        let unit = self.unit.magnitude().unwrap_or(Magnitude::ONE);
        let exact = in_unit.and_then(|x| {
            PI_POWERS.into_iter().find_map(|pi| {
                let rest = unit.checked_div(Magnitude::new(1, 1, 0, 0, pi)).ok()?;
                let value = x.checked_mul(Fraction::from_magnitude(&rest)?)?;
                let pi = if value.is_zero() { 0 } else { pi };
                Some(Comparable::Exact { pi, value })
            })
        });
        exact.unwrap_or_else(|| {
            let factor = unit.checked_to_f64().unwrap_or(f64::NAN);
            Comparable::Approx(self.approx() * factor)
        })
    }

    fn no_point(&self, what: &str) -> Result<(), ArithError> {
        match &self.origin {
            None => Ok(()),
            Some(origin) => Err(ArithError::Units(format!(
                "{self} is a point ({}) and can't be {what}: subtract another point of it first",
                origin.id.name
            ))),
        }
    }

    fn mismatch(&self, o: &DynQuantity, what: &str) -> ArithError {
        let convertible = matches!((self.unit.dim(), o.unit.dim()), (Some(a), Some(b)) if a == b);
        let hint = match convertible {
            true => ", convert() one of them first",
            false => "",
        };
        ArithError::Units(format!(
            "{self} ({}) and {o} ({}) {what}: two different quantities{hint}",
            self.unit.name(),
            o.unit.name()
        ))
    }
}

impl Comparable {
    fn to_f64(&self) -> f64 {
        match self {
            Comparable::Exact { pi, value } => {
                value.to_f64() * std::f64::consts::PI.powi((*pi).into())
            }
            Comparable::Approx(x) => *x,
        }
    }
}

/// A result in the unit itself, before a scale is chosen for it.
struct Number {
    /// `None` where it isn't a fraction of 128 bits: a NaN, π in the factor, too many digits.
    exact: Option<Fraction>,
    approx: f64,
    /// One of the operands is a float: so is the result.
    float: bool,
}

impl Number {
    /// The prefix and number this is stored as: the first of `scales` that holds it whole, then the largest SI
    /// prefix, then one of `finer`; else a float in the first of `scales`.
    fn stored(&self, scales: &[DynPrefix], finer: &[DynPrefix]) -> (DynPrefix, NumericValue) {
        let whole = |p: &DynPrefix| -> Option<(DynPrefix, NumericValue)> {
            let x = self
                .exact?
                .checked_div(Fraction::from_magnitude(&p.magnitude()?)?)?;
            // a cast by the numerator alone: `is_integer` says the denominator is 1
            let n = i128::try_from(x.is_integer().then(|| x.numer())??).ok()?;
            Some((
                p.clone(),
                whole_number(if x.is_negative() { -n } else { n }),
            ))
        };
        if !self.float {
            let mut si: Vec<Prefix> = Prefix::ALL
                .into_iter()
                .filter(|p| p.si_pow10().is_some_and(|e| e <= 0 && e % 3 == 0))
                .collect();
            si.sort_by_key(|p| std::cmp::Reverse(p.si_pow10()));
            let si = si.into_iter().map(DynPrefix::Si);
            if let Some(stored) = scales
                .iter()
                .cloned()
                .chain(si)
                .chain(finer.iter().cloned())
                .find_map(|p| whole(&p))
            {
                return stored;
            }
        }
        let prefix = scales.first().cloned().unwrap_or(DynPrefix::UNIT);
        let exact = self
            .exact
            .zip(prefix.magnitude())
            .and_then(|(x, m)| Some(x.checked_div(Fraction::from_magnitude(&m)?)?.to_f64()));
        let x = exact.unwrap_or_else(|| self.approx / prefix.scale_f64(1.0));
        (prefix, float_number(x))
    }

    /// This number of `unit`, at `scale` where that is a named prefix; an integer that no prefix holds whole keeps
    /// the scale as it is (a `Q15` duty of a voltage).
    fn at_scale(&self, scale: Option<Magnitude>, unit: DynUnit) -> DynQuantity {
        let named = scale.as_ref().and_then(Prefix::named_of).map(DynPrefix::Si);
        let finer: Vec<DynPrefix> = scale.map(|m| DynPrefix::new("", m)).into_iter().collect();
        let (prefix, value) = self.stored(&[named.unwrap_or(DynPrefix::UNIT)], &finer);
        DynQuantity {
            prefix,
            value,
            unit,
            storage: None,
            origin: None,
        }
    }

    /// This number within one `period`: from 0 for a point, from minus a half for a `difference` of two.
    fn wrapped(self, period: &Magnitude, difference: bool) -> Number {
        let m = period.checked_to_f64().unwrap_or(f64::NAN);
        let short = |x: f64| if difference && x >= m / 2.0 { x - m } else { x };
        let exact = self
            .exact
            .zip(Fraction::from_magnitude(period))
            .and_then(|(x, m)| {
                let x = rem(x, m)?;
                match difference && x.compare(m.checked_div_int(2)?) != Ordering::Less {
                    true => x.checked_sub(m),
                    false => Some(x),
                }
            });
        Number {
            exact,
            approx: short(self.approx.rem_euclid(m)),
            float: self.float,
        }
    }
}

/// The factor from one unit into another of its dimension, 1 between equal ones.
struct Factor {
    exact: Option<Fraction>,
    approx: f64,
}

impl Factor {
    fn between(from: &DynUnit, to: &DynUnit) -> Factor {
        if from == to {
            return Factor {
                exact: Some(Fraction::ONE),
                approx: 1.0,
            };
        }
        if let (Some(a), Some(b)) = (from.magnitude(), to.magnitude())
            && let Ok(m) = a.checked_div(b)
        {
            return Factor {
                exact: Fraction::from_magnitude(&m),
                approx: m.checked_to_f64().unwrap_or(f64::NAN),
            };
        }
        match from.factor().zip(to.factor()) {
            Some((a, b)) => Factor {
                exact: None,
                approx: a / b,
            },
            // a unit known by its name only cancelled against itself, `(rpm·s) / s`: nothing to convert
            None => Factor {
                exact: Some(Fraction::ONE),
                approx: 1.0,
            },
        }
    }
}

/// `x` modulo `m`, from 0.
fn rem(x: Fraction, m: Fraction) -> Option<Fraction> {
    let turns = x.checked_div(m)?.round(Rounding::Floor)?;
    x.checked_sub(m.checked_mul_int(turns)?)
}

/// A number exactly, a float by its shortest decimal text; `None` for a NaN, an infinity and more digits than fit.
fn exact_number(n: &NumericValue) -> Option<Fraction> {
    let (mantissa, exp) = decimal_of(n)?;
    Fraction::int(mantissa).checked_mul(Fraction::pow10(exp.into()))
}

fn origins(a: &DynQuantity, b: &DynQuantity) -> String {
    let side = |q: &DynQuantity| match &q.origin {
        Some(OriginDefOwned { id, .. }) => format!("a point ({})", id.name),
        None => format!("a difference ({})", q.unit.name()),
    };
    format!("{} and {}", side(a), side(b))
}

fn named(name: &str) -> Option<DynUnit> {
    ww_si::units::by_name(name).map(DynUnit::Known)
}

fn ratio() -> DynUnit {
    named("Ratio").expect("ww_si lists Ratio")
}

/// The unit of `a · b`.
fn product(a: &DynUnit, b: &DynUnit) -> DynUnit {
    if *b == ratio() {
        return a.clone();
    }
    if *a == ratio() {
        return b.clone();
    }
    let of_table = PRODUCTS.iter().find_map(|[x, y, z]| {
        let (x, y) = (named(x)?, named(y)?);
        ((*a == x && *b == y) || (*a == y && *b == x)).then(|| named(z))?
    });
    if let Some(unit) = of_table {
        return unit;
    }
    match (a, b) {
        // what cancels: (V/s) · s is V
        (DynUnit::Per(x, y), b) if **y == *b => (**x).clone(),
        (a, DynUnit::Per(x, y)) if **y == *a => (**x).clone(),
        _ => DynUnit::Times(Box::new(a.clone()), Box::new(b.clone())),
    }
}

/// The unit of `a / b`.
fn quotient(a: &DynUnit, b: &DynUnit) -> DynUnit {
    if *b == ratio() {
        return a.clone();
    }
    // one dimension, any two units of it: the factor between them goes into the number
    if a == b
        || (a.dim().is_some() && a.dim() == b.dim() && a.factor().is_some() && b.factor().is_some())
    {
        return ratio();
    }
    let of_table = PRODUCTS.iter().find_map(|[x, y, z]| {
        if *a != named(z)? {
            return None;
        }
        let (x, y) = (named(x)?, named(y)?);
        if *b == x {
            Some(y)
        } else if *b == y {
            Some(x)
        } else {
            None
        }
    });
    if let Some(unit) = of_table {
        return unit;
    }
    match (a, b) {
        (DynUnit::Times(x, y), b) if **y == *b => (**x).clone(),
        (DynUnit::Times(x, y), b) if **x == *b => (**y).clone(),
        (a, DynUnit::Per(x, y)) if **x == *a => (**y).clone(),
        _ => DynUnit::Per(Box::new(a.clone()), Box::new(b.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_quantity;
    use crate::tests::{celsius_origin, fahrenheit_origin};
    use std::collections::BTreeSet;
    use std::hash::DefaultHasher;

    fn q(text: &str) -> DynQuantity {
        parse_quantity(text, None).expect(text)
    }

    fn unit(text: &str, unit: &str) -> DynQuantity {
        parse_quantity(text, Some(&DynUnit::from_name(unit).expect(unit))).expect(text)
    }

    fn hash(q: &DynQuantity) -> u64 {
        let mut h = DefaultHasher::new();
        q.hash_value(&mut h);
        h.finish()
    }

    /// A direction in degrees: a turn is 360 of them.
    fn heading_origin() -> OriginDefOwned {
        let degree = DynUnit::from_name("Degree").expect("ww_si lists Degree");
        let Some(ww_si::SIExprOwned::Def(unit)) = degree.to_si_expr() else {
            panic!("a named unit");
        };
        OriginDefOwned {
            unit,
            symbol: "°".into(),
            offset: ww_si::Offset::ZERO,
            shown: ww_si::Offset::ZERO,
            modulus: Some(Magnitude::ratio(360, 1)),
            ..celsius_origin()
        }
    }

    fn point(raw: i128, prefix: Prefix, name: &str) -> DynQuantity {
        let origin = match name {
            "Celsius" => celsius_origin(),
            "Fahrenheit" => fahrenheit_origin(),
            _ => heading_origin(),
        };
        let unit = crate::dyn_unit_of(&origin.unit);
        DynQuantity {
            origin: Some(origin),
            ..DynQuantity::new(prefix, whole_number(raw), unit)
        }
    }

    #[test]
    fn sums_across_scales_stay_exact() {
        let sum = |a: &str, b: &str| q(a).checked_add(&q(b)).unwrap().to_string();
        assert_eq!(sum("1 V", "300 mV"), "1300 mV");
        assert_eq!(sum("3300 mV", "1 V"), "4300 mV");
        assert_eq!(sum("0.1 V", "0.2 V"), "0.3 V");
        assert_eq!(sum("3.3 V", "100 mV"), "3.4 V");
        assert_eq!(sum("4 KiB", "1 B"), "4097 B");
        assert_eq!(sum("1 min", "30 s"), "1.5 min");
        // past an f64's 53 bits
        assert_eq!(sum("9007199254740993 ns", "2 ns"), "9007199254740995 ns");
        assert_eq!(
            q("1 V").checked_sub(&q("1500 mV")).unwrap().to_string(),
            "-500 mV"
        );
    }

    #[test]
    fn products_take_the_unit_of_the_table() {
        let mul = |a: &str, b: &str| q(a).checked_mul(&q(b)).unwrap();
        let div = |a: &str, b: &str| q(a).checked_div(&q(b)).unwrap();
        assert_eq!(mul("3300 mV", "250 mA").to_string(), "825000 µW");
        assert_eq!(mul("2 A", "5 V").unit.name(), "Watt");
        assert_eq!(div("3300 mV", "2 A").to_string(), "1650 mΩ");
        assert_eq!(div("10 W", "5 V").to_string(), "2 A");
        assert_eq!(div("1 V", "4 mV").to_string(), "250");
        assert_eq!(div("1", "10 ms").to_string(), "100 Hz");
        // no line in the table: a compound unit, which cancels again
        let slope = div("6 V", "2 ms");
        assert_eq!(slope.unit.name(), "Per<Volt, Second>");
        assert_eq!(slope.checked_mul(&q("4 ms")).unwrap().to_string(), "12 V");
        let force = unit("2 kg", "Gram").checked_mul(&unit("3", "Acceleration"));
        assert_eq!(force.unwrap().to_string(), "6 N");
    }

    #[test]
    fn plain_numbers_scale() {
        let n = |x: f64| NumericValue::F64(x);
        assert_eq!(
            q("3300 mV")
                .checked_scale(&whole_number(2))
                .unwrap()
                .to_string(),
            "6600 mV"
        );
        assert_eq!(
            q("1 V")
                .checked_unscale(&whole_number(8))
                .unwrap()
                .to_string(),
            "125 mV"
        );
        assert_eq!(
            q("0.1 V").checked_scale(&n(3.0)).unwrap().to_string(),
            "0.3 V"
        );
        let third = q("1 V").checked_unscale(&whole_number(3)).unwrap();
        assert_eq!(third.value, NumericValue::F64(1.0 / 3.0));
        assert_eq!(
            q("1 V").checked_unscale(&n(0.0)),
            Err(ArithError::DivisionByZero)
        );
        assert_eq!(q("200 mV").checked_neg().unwrap().to_string(), "-200 mV");
        assert_eq!(q("-200 mV").checked_abs().unwrap().to_string(), "200 mV");
    }

    #[test]
    fn other_quantities_are_refused_by_name() {
        let text = q("1 V").checked_add(&q("1 A")).unwrap_err().to_string();
        assert!(text.contains("Volt") && text.contains("Ampere"), "{text}");
        assert!(q("1 V").checked_cmp(&q("1 A")).is_err());
        // one dimension, two kinds
        assert!(q("1 Hz").checked_add(&q("1 Bq")).is_err());
        assert!(!q("1 Hz").same_value(&q("1 Bq")));
        assert!(q("1 rad").checked_add(&q("1")).is_err());
    }

    #[test]
    fn equal_values_hash_the_same() {
        for (a, b) in [
            ("3300 mV", "3.3 V"),
            ("60 s", "1 min"),
            ("0 V", "0 mV"),
            ("4 KiB", "4096 B"),
            ("180 °", "0.5 rev"),
            ("50 %", "0.5"),
        ] {
            assert!(q(a).same_value(&q(b)), "{a} is {b}");
            assert_eq!(hash(&q(a)), hash(&q(b)), "{a} and {b}");
            assert_eq!(q(a).checked_cmp(&q(b)), Ok(Some(Ordering::Equal)));
        }
        assert_eq!(
            q("1 V").checked_cmp(&q("999 mV")),
            Ok(Some(Ordering::Greater))
        );
        assert_eq!(
            q("3 rad").checked_cmp(&q("180 °")),
            Ok(Some(Ordering::Less))
        );
        let nan = DynQuantity {
            value: NumericValue::F64(f64::NAN),
            ..q("1 V")
        };
        assert!(!nan.same_value(&nan));
        assert_eq!(nan.checked_cmp(&q("1 V")), Ok(None));
    }

    #[test]
    fn points_move_by_vectors() {
        let warm = point(2550, Prefix::Centi, "Celsius");
        let cold = point(20, Prefix::Unit, "Celsius");
        assert_eq!(warm.checked_sub(&cold).unwrap().to_string(), "550 cK");
        assert_eq!(warm.checked_add(&q("500 mK")).unwrap().to_string(), "26 °C");
        assert!(warm.checked_cmp(&cold).unwrap() == Some(Ordering::Greater));
        assert!(warm.checked_add(&cold).is_err());
        assert!(q("1 K").checked_add(&warm).is_err());
        assert!(warm.checked_scale(&whole_number(2)).is_err());
        assert!(warm.checked_neg().is_err());
        assert!(warm.checked_cmp(&q("1 K")).is_err());
        assert!(
            warm.checked_sub(&point(1, Prefix::Unit, "Fahrenheit"))
                .is_err()
        );
        assert_eq!(hash(&cold), hash(&point(2000, Prefix::Centi, "Celsius")));
    }

    #[test]
    fn headings_wrap() {
        let (a, b) = (
            point(350, Prefix::Unit, "Angle"),
            point(10, Prefix::Unit, "Angle"),
        );
        assert_eq!(b.checked_sub(&a).unwrap().to_string(), "20 °");
        assert_eq!(a.checked_sub(&b).unwrap().to_string(), "-20 °");
        let turned = a.checked_add(&q("20 °")).unwrap();
        assert!(turned.same_value(&b), "{turned}");
    }

    #[test]
    fn only_a_ratio_is_a_number() {
        assert_eq!(q("50 %").dimensionless(), Some(0.5));
        assert_eq!(q("1 V").dimensionless(), None);
        assert_eq!(q("1 rad").dimensionless(), None);
    }

    /// [PRODUCTS] has every line of the table in the `exact_units` that `Cargo.lock` pins, and no other.
    #[test]
    fn product_table_is_the_one_of_exact_units() {
        let metadata = cargo_metadata::MetadataCommand::new()
            .manifest_path(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
            .exec()
            .expect("cargo metadata");
        let exact_units = metadata.packages.iter().find(|p| p.name == "exact_units");
        let manifest = &exact_units.expect("a dependency of ww_si").manifest_path;
        let source = std::fs::read_to_string(manifest.with_file_name("src").join("products.rs"))
            .expect("exact_units has src/products.rs");
        let (_, table) = source.split_once("\nproducts! {").expect("the table");
        let (table, _) = table.split_once("\n}").expect("the table's end");
        let theirs: BTreeSet<[&str; 3]> = table
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#') && !line.starts_with("//"))
            .filter_map(|line| {
                let (product, c) = line.strip_suffix(';')?.split_once(" = ")?;
                let (a, b) = product.split_once(" * ")?;
                Some([a, b, c])
            })
            .collect();
        let ours: BTreeSet<[&str; 3]> = PRODUCTS.iter().copied().collect();
        assert_eq!(ours, theirs);
    }

    /// Every line names units of `ww_si` whose dimensions multiply.
    #[test]
    fn product_table_is_consistent() {
        for [a, b, c] in PRODUCTS {
            let [x, y, z] = [a, b, c].map(|n| named(n).expect(n));
            let xy = DynUnit::Times(Box::new(x), Box::new(y));
            let (left, right) = (xy.dim().unwrap(), z.dim().unwrap());
            assert_eq!(left.as_dim(), right.as_dim(), "{a} * {b} = {c}");
        }
    }
}
