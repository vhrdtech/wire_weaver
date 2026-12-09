//! A `Fixed` written in the largest prefix of its unit that keeps it exact (INT-19): `12.345 s` for 12 345 000 000 ns.

use crate::{DynPrefix, DynQuantity, FixedType, Prefix, parse_quantity_in, prefix_unit};

/// The lowest SI prefix, quecto (10⁻³⁰): no prefix is tried below it.
const POW10_MIN: i8 = -30;

/// The most decimal places a scaled number is written with: what an `i128` mantissa holds.
const PLACES_MAX: u32 = 38;

impl FixedType {
    /// Whether [DynQuantity::scaled] may write a value of this type in another prefix: an integer storage at a power
    /// of ten of its unit (`ns`, `mV`, `Pow10<-4>`). A float, a binary prefix and a scale like `33/40960` stay in
    /// their own.
    pub fn scales(&self) -> bool {
        !self.storage.is_float() && self.prefix.magnitude().and_then(|m| m.as_pow10()).is_some()
    }

    /// A value of this type that [DynQuantity::scaled] writes in another prefix, as that text and as the stored one:
    /// `("1.5 s", "1500000000 ns")`, 1.5 of the largest prefix scaling reaches. `None` when no value of this type
    /// scales: a float, a prefix at or above the unit itself, a ratio whose prefixes all lack a symbol.
    pub fn scaled_example(&self) -> Option<(String, String)> {
        if !self.scales() {
            return None;
        }
        let own = self.prefix.magnitude()?.as_pow10()?;
        let example = |q: i8| -> Option<(String, String)> {
            let places = u32::try_from(q.checked_sub(own)?.checked_sub(1)?).ok()?;
            let x = 15i128.checked_mul(10i128.checked_pow(places)?)?;
            let value = DynQuantity {
                prefix: self.prefix.clone(),
                value: ww_self::expr::int_value(x, &self.storage.base).ok()?,
                unit: self.unit.clone(),
                storage: Some(self.storage.clone()),
                origin: None,
            };
            Some((value.scaled_text()?, value.to_string()))
        };
        let top = own.max(0);
        let top = top.checked_sub(top.rem_euclid(3))?;
        (POW10_MIN.max(own.saturating_add(1))..=top)
            .rev()
            .filter(|q| q.rem_euclid(3) == 0)
            .find_map(example)
    }
}

impl DynQuantity {
    /// This quantity as text in the largest prefix of its unit that keeps it exact and its number at least 1:
    /// `12.345 s` for 12 345 000 000 ns, `3.3 V` for 3300 mV, `50 ms` for 50 ms. The prefix is a multiple of three
    /// (milli, micro, ...) or the type's own, never above the unit itself or the type's own prefix, so a value in
    /// seconds is never written in kiloseconds nor bytes in kilobytes.
    ///
    /// Only a `Fixed` or `Coded` value of an integer storage at a power of ten ([FixedType::scales]) is scaled: its
    /// type fixes the scale, so the text reads back into the same stored number. A `Quantity<U>` or `AnyQuantity`
    /// carries its prefix as part of the value, and a `Point` is shown in its origin: those, and every value that
    /// doesn't scale, are written as [Display](std::fmt::Display) writes them. Every text this gives reads back into
    /// the same number through [parse_quantity_in] with the type's unit and scale, and carries a unit symbol (a ratio's
    /// `1.5` would read as a stored number), else a smaller prefix is taken.
    pub fn scaled(&self) -> String {
        self.scaled_text().unwrap_or_else(|| self.to_string())
    }

    /// [scaled](Self::scaled)'s text in another prefix than the stored one, `None` where the stored one is written.
    fn scaled_text(&self) -> Option<String> {
        let storage = self.storage.as_ref()?;
        let fixed = FixedType {
            unit: self.unit.clone(),
            prefix: self.prefix.clone(),
            storage: storage.clone(),
        };
        if self.origin.is_some() || !fixed.scales() {
            return None;
        }
        let own = self.prefix.magnitude()?.as_pow10()?;
        let x = self.value.to_i128()?;
        if x == 0 {
            return None;
        }
        let digits = i8::try_from(x.unsigned_abs().ilog10()).ok()?;
        // at 10^q the number is x·10^(own − q), at least 1 while q ≤ own + digits
        let top = own.max(0).min(own.checked_add(digits)?);
        let mut q = top.checked_sub(top.rem_euclid(3))?;
        while q > own && q >= POW10_MIN {
            if let Some(text) = self.text_at(x, own, q, &fixed) {
                return Some(text);
            }
            q = q.checked_sub(3)?;
        }
        None
    }

    /// `x` at 10^`own` written at the prefix 10^`q` (`q` > `own`), `None` when that text doesn't read back into `x`
    /// or has no unit symbol.
    fn text_at(&self, x: i128, own: i8, q: i8, fixed: &FixedType) -> Option<String> {
        let prefix = DynPrefix::Si(Prefix::si_from_pow10(q)?);
        let places = u32::try_from(q.checked_sub(own)?).ok()?;
        if places > PLACES_MAX {
            return None;
        }
        let p = 10u128.checked_pow(places)?;
        let (int, frac) = (x.unsigned_abs() / p, x.unsigned_abs() % p);
        let sign = if x < 0 { "-" } else { "" };
        let number = match frac {
            0 => format!("{sign}{int}"),
            _ => {
                let width = places as usize;
                let digits = format!("{frac:0width$}");
                format!("{sign}{int}.{}", digits.trim_end_matches('0'))
            }
        };
        let unit = prefix_unit(&prefix, &self.unit);
        if unit.is_empty() {
            return None;
        }
        let text = format!("{number} {unit}");
        let back = parse_quantity_in(&text, Some(&self.unit), Some(&self.prefix)).ok()?;
        let stored = back.fixed_number(fixed, "").ok()?;
        (stored.to_i128() == Some(x)).then_some(text)
    }
}

#[cfg(test)]
mod tests {
    use crate::{DynPrefix, DynQuantity, DynUnit, FixedType, NumBounds, Prefix, Storage};
    use ww_numeric::{NumericBaseType, NumericValue};
    use ww_si::Unit;
    use ww_si::units::{Byte, Hertz, Ratio, Second};

    fn fixed<U: Unit>(prefix: impl Into<DynPrefix>, base: NumericBaseType) -> FixedType {
        FixedType {
            unit: DynUnit::from_expr(U::EXPR),
            prefix: prefix.into(),
            storage: Storage {
                base,
                bounds: NumBounds::default(),
            },
        }
    }

    fn value(ty: &FixedType, value: NumericValue) -> DynQuantity {
        DynQuantity {
            prefix: ty.prefix.clone(),
            value,
            unit: ty.unit.clone(),
            storage: Some(ty.storage.clone()),
            origin: None,
        }
    }

    /// The stored number `text` reads back into, through the type's unit and scale.
    fn back(ty: &FixedType, text: &str) -> Option<i128> {
        let q = crate::parse_quantity_in(text, Some(&ty.unit), Some(&ty.prefix)).ok()?;
        q.fixed_number(ty, "").ok()?.to_i128()
    }

    #[test]
    fn largest_prefix_that_keeps_it_exact() {
        let ns = fixed::<Second>(Prefix::Nano, NumericBaseType::I64);
        let text = |x: i64| value(&ns, NumericValue::I64(x)).scaled();
        assert_eq!(text(12_345_000_000), "12.345 s");
        assert_eq!(text(-12_345_000_000), "-12.345 s");
        assert_eq!(text(12_000_000_000), "12 s");
        assert_eq!(text(1_500_000), "1.5 ms");
        assert_eq!(text(999), "999 ns");
        assert_eq!(text(1_000), "1 µs");
        assert_eq!(text(3_725_123_456_789), "3725.123456789 s");
        // never above the unit itself: no kiloseconds
        assert_eq!(text(86_400_000_000_000), "86400 s");
        assert_eq!(text(0), "0 ns");
        // 19 digits don't survive the reading through an f64, so a smaller prefix is taken, down to the stored one
        assert_eq!(text(i64::MAX), "9223372036854775807 ns");
        // a prefix that is no multiple of three is tried as the type's own only
        let cm = fixed::<ww_si::units::Meter>(Prefix::Centi, NumericBaseType::U16);
        assert_eq!(value(&cm, NumericValue::U16(150)).scaled(), "1.5 m");
        assert_eq!(value(&cm, NumericValue::U16(5)).scaled(), "5 cm");
    }

    #[test]
    fn every_scaled_text_reads_back() {
        let ms = fixed::<Second>(Prefix::Milli, NumericBaseType::I16);
        for x in i16::MIN..=i16::MAX {
            let text = value(&ms, NumericValue::I16(x)).scaled();
            assert_eq!(back(&ms, &text), Some(i128::from(x)), "{x}: {text}");
        }
        let ns = fixed::<Second>(Prefix::Nano, NumericBaseType::I64);
        let mut x = 1i64;
        while let Some(next) = x.checked_mul(7) {
            for v in [x, -x, x + 1, x - 1] {
                let text = value(&ns, NumericValue::I64(v)).scaled();
                assert_eq!(back(&ns, &text), Some(i128::from(v)), "{v}: {text}");
            }
            x = next;
        }
    }

    #[test]
    fn values_that_do_not_scale() {
        // a float has no exact decimal step
        let mv = fixed::<ww_si::units::Volt>(Prefix::Milli, NumericBaseType::F32);
        assert!(!mv.scales());
        assert_eq!(value(&mv, NumericValue::F32(3300.0)).scaled(), "3300 mV");
        // a binary prefix
        let kib = fixed::<Byte>(Prefix::Kibi, NumericBaseType::U16);
        assert!(!kib.scales());
        assert_eq!(value(&kib, NumericValue::U16(4096)).scaled(), "4096 KiB");
        // at or above the unit itself
        let s = fixed::<Second>(Prefix::Unit, NumericBaseType::U32);
        assert_eq!(value(&s, NumericValue::U32(5000)).scaled(), "5000 s");
        assert_eq!(s.scaled_example(), None);
        let khz = fixed::<Hertz>(Prefix::Kilo, NumericBaseType::U32);
        assert_eq!(
            value(&khz, NumericValue::U32(1_500_000)).scaled(),
            "1500000 kHz"
        );
        // a ratio in the unit itself has no symbol: `1.5` would read as a stored number
        let percent = fixed::<Ratio>(Prefix::Centi, NumericBaseType::U8);
        assert_eq!(value(&percent, NumericValue::U8(150)).scaled(), "150 %");
        assert_eq!(percent.scaled_example(), None);
        // a `Quantity<U>` carries its prefix as part of the value
        let q = DynQuantity::new(
            Prefix::Milli,
            NumericValue::I32(3300),
            DynUnit::from_expr(<ww_si::units::Volt as Unit>::EXPR),
        );
        assert_eq!(q.scaled(), "3300 mV");
    }

    #[test]
    fn examples_are_what_scaling_writes() {
        let ns = fixed::<Second>(Prefix::Nano, NumericBaseType::I64);
        assert_eq!(
            ns.scaled_example(),
            Some(("1.5 s".into(), "1500000000 ns".into()))
        );
        // neither 1.5 s nor 1.5 ms fits a u8 of µs; 1.5 ms fits a u16
        let us = fixed::<Second>(Prefix::Micro, NumericBaseType::U8);
        assert_eq!(us.scaled_example(), None);
        let us = fixed::<Second>(Prefix::Micro, NumericBaseType::U16);
        assert_eq!(
            us.scaled_example(),
            Some(("1.5 ms".into(), "1500 µs".into()))
        );
    }
}
