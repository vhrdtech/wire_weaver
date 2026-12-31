//! [DynQuantity] as plain numbers and text, for another copy of this crate in the same process: two Python extension
//! modules each link their own, and neither can read the other's Rust values (TOOL-48).

use crate::{DynPrefix, DynQuantity, DynUnit, float_number, whole_number};
use ww_numeric::NumericValue;
use ww_self::OriginDefOwned;
use ww_si::{Magnitude, Prefix};

/// A quantity by its number, scale, and the names of its unit and origin: [DynQuantity::to_plain].
#[derive(Clone, Debug, PartialEq)]
pub struct Plain {
    /// The number in units of the scale: an integer, or an `F64` with the decimal text the number is shown with.
    pub value: NumericValue,
    /// The scale as a fraction: `(1, 1000)` for milli.
    pub scale: (u128, u128),
    /// [DynUnit::name].
    pub unit: String,
    /// The name of a point's origin.
    pub origin: Option<String>,
    /// What 0 and 1 of the unit, from the origin, are in coherent SI; `None` where the unit has no scale to SI. Two
    /// units or origins with one name and another definition differ here.
    pub si: Option<(f64, f64)>,
}

impl DynQuantity {
    /// The quantity as plain data. An error for a scale that is no fraction (one with π), or one this version
    /// doesn't know.
    pub fn to_plain(&self) -> Result<Plain, String> {
        let scale = self.prefix.magnitude().and_then(|m| m.to_ratio());
        let scale = scale.ok_or_else(|| {
            format!(
                "{self}: its scale, {}, is no fraction and can't go to another module",
                self.prefix.name()
            )
        })?;
        let value = match self.value {
            // by its text: 3.3 stays 3.3
            NumericValue::F32(x) => NumericValue::F64(x.to_string().parse().unwrap_or(x.into())),
            n if n.is_float() => n,
            n => n
                .to_i128()
                .map_or(NumericValue::F64(n.to_f64()), whole_number),
        };
        Ok(Plain {
            value,
            scale,
            unit: self.unit.name(),
            origin: self.origin_name().map(Into::into),
            si: si_of(&self.unit, self.origin.as_ref()),
        })
    }

    /// The quantity `plain` describes. `unit` and `origin` are ones it may mean besides those of `ww_si`: the other
    /// operand's, or those of the type it is written into. An error for a unit or an origin known by neither, or one
    /// that is defined differently here.
    pub fn from_plain(
        plain: &Plain,
        unit: Option<&DynUnit>,
        origin: Option<&OriginDefOwned>,
    ) -> Result<DynQuantity, String> {
        let unit = match unit.filter(|unit| unit.name() == plain.unit) {
            Some(unit) => unit.clone(),
            None => DynUnit::from_name(&plain.unit)
                .map_err(|e| format!("a quantity of another module: {e}"))?,
        };
        let origin = match &plain.origin {
            None => None,
            Some(name) => Some(match origin.filter(|o| o.id.name == *name) {
                Some(origin) => origin.clone(),
                None => origin_named(name, &unit).ok_or_else(|| {
                    format!("a quantity of another module: the origin {name} isn't known here")
                })?,
            }),
        };
        if !same_si(si_of(&unit, origin.as_ref()), plain.si) {
            let name = plain.origin.as_ref().unwrap_or(&plain.unit);
            return Err(format!(
                "a quantity of another module: {name} is defined differently there"
            ));
        }
        let (num, den) = plain.scale;
        let magnitude = magnitude_of(num, den).ok_or_else(|| {
            format!("a quantity of another module: the scale {num}/{den} is out of range")
        })?;
        let prefix = match Prefix::from_magnitude(&magnitude) {
            Some(prefix) => DynPrefix::Si(prefix),
            None => DynPrefix::new("", magnitude),
        };
        Ok(DynQuantity {
            prefix,
            value: match plain.value {
                NumericValue::F64(x) => float_number(x),
                n => n,
            },
            unit,
            storage: None,
            origin,
        })
    }
}

/// 0 and 1 of `unit`, from `origin`, in coherent SI.
fn si_of(unit: &DynUnit, origin: Option<&OriginDefOwned>) -> Option<(f64, f64)> {
    let si = |n| {
        let q = DynQuantity {
            origin: origin.cloned(),
            ..DynQuantity::new(Prefix::Unit, whole_number(n), unit.clone())
        };
        q.to_si_f64()
    };
    si(0).zip(si(1))
}

/// Equal but for the last digits, which two builds may round differently.
fn same_si(a: Option<(f64, f64)>, b: Option<(f64, f64)>) -> bool {
    let near = |a: f64, b: f64| {
        a == b || (a.is_nan() && b.is_nan()) || (a - b).abs() <= 1e-12 * a.abs().max(b.abs())
    };
    match (a, b) {
        (Some(a), Some(b)) => near(a.0, b.0) && near(a.1, b.1),
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// The origin of `ww_si` with this name; an `Angle` is there once per unit.
fn origin_named(name: &str, unit: &DynUnit) -> Option<OriginDefOwned> {
    let mut named = ww_si::origins::ALL.iter().filter(|o| o.name == name);
    let def = named.find(|o| o.unit.def().is_some_and(|u| u.id.name == unit.name()))?;
    Some(OriginDefOwned {
        id: def.id.into(),
        unit: (*def.unit.def()?).into(),
        symbol: def.symbol.into(),
        reference: (&def.reference).into(),
        offset: def.offset,
        modulus: def.modulus,
        step: def.step,
        shown: def.shown,
    })
}

/// `num / den`, `None` where it is no magnitude. Tens and twos go first: the rest of a prefix's scale fits 64 bits.
fn magnitude_of(mut num: u128, mut den: u128) -> Option<Magnitude> {
    let mut whole = Magnitude::ONE;
    if num == 0 || den == 0 {
        return None;
    }
    for (base, power) in [
        (10, Magnitude::checked_pow10 as fn(i8) -> Option<Magnitude>),
        (2, |e| Magnitude::checked_pow2(e).ok()),
    ] {
        let mut exponent: i8 = 0;
        while num.is_multiple_of(base) {
            num /= base;
            exponent = exponent.checked_add(1)?;
        }
        while den.is_multiple_of(base) {
            den /= base;
            exponent = exponent.checked_sub(1)?;
        }
        whole = whole.checked_mul(power(exponent)?).ok()?;
    }
    let rest = Magnitude::checked_ratio(num.try_into().ok()?, den.try_into().ok()?).ok()?;
    whole.checked_mul(rest).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_quantity;

    fn q(text: &str) -> DynQuantity {
        parse_quantity(text, None).expect("a quantity")
    }

    fn there_and_back(q: &DynQuantity) -> DynQuantity {
        DynQuantity::from_plain(&q.to_plain().expect("plain"), None, None).expect("known here")
    }

    fn celsius(n: i128) -> DynQuantity {
        let kelvin = DynUnit::from_name("Kelvin").expect("a unit");
        DynQuantity {
            origin: origin_named("Celsius", &kelvin),
            ..DynQuantity::new(Prefix::Deci, whole_number(n), kelvin)
        }
    }

    #[test]
    fn quantities_come_back_equal() {
        for text in ["3300 mV", "3.3 V", "4 KiB", "-7 µs", "90 °", "50 %", "0 A"] {
            let q = q(text);
            assert_eq!(there_and_back(&q), q, "{text}");
        }
        let float = DynQuantity::new(
            Prefix::Milli,
            NumericValue::F32(0.1),
            DynUnit::from_name("Per<Volt, Sqrt<Hertz>>").expect("a unit"),
        );
        assert!(there_and_back(&float).same_value(&float));
        let volts = DynQuantity::new(Prefix::Unit, float_number(0.1), q("1 V").unit);
        let scales = [(1, 65535), (1, 1 << 15), (33, 40960), (1, 10_u128.pow(24))];
        for (num, den) in scales {
            let scaled = DynQuantity {
                prefix: DynPrefix::new("", magnitude_of(num, den).expect("a scale")),
                ..volts.clone()
            };
            assert!(there_and_back(&scaled).same_value(&scaled), "{num}/{den}");
        }
    }

    #[test]
    fn points_keep_their_origin() {
        let t = celsius(255);
        let back = there_and_back(&t);
        assert_eq!(back, t);
        assert_eq!(back.to_string(), "25.5 °C");
    }

    /// The other module's unit is found by name in `ww_si`, or is the one at hand; never one that only shares a name.
    #[test]
    fn units_are_checked() {
        let mut plain = q("2 V").to_plain().expect("plain");
        plain.unit = "Blip".into();
        let e = DynQuantity::from_plain(&plain, None, None).unwrap_err();
        assert!(e.contains("Blip"), "{e}");
        let blip = DynUnit::Unknown {
            name: "Blip".into(),
            docs: vec![],
        };
        let e = DynQuantity::from_plain(&plain, Some(&blip), None).unwrap_err();
        assert!(e.contains("defined differently"), "{e}");
        plain.si = None;
        let own = DynQuantity::from_plain(&plain, Some(&blip), None).expect("the unit at hand");
        assert_eq!(own.unit, blip);

        let mut plain = celsius(0).to_plain().expect("plain");
        plain.origin = Some("Fahrenheit".into());
        assert!(DynQuantity::from_plain(&plain, None, None).is_err());
    }

    #[test]
    fn scales_out_of_range() {
        assert!(magnitude_of(0, 1).is_none());
        assert!(magnitude_of(u128::MAX, 1).is_none());
        let pi = DynQuantity {
            prefix: DynPrefix::new("", Magnitude::PI),
            ..q("1 V")
        };
        assert!(pi.to_plain().is_err());
    }
}
