//! Clock text for a quantity of time (INT-25): `3:31:15`, `3:31:15.250` and `31:15` instead of seconds.
//!
//! Input is turned into the decimal seconds the quantity codec already reads exactly (`12675.250 s`), so a scale that
//! cannot hold the fraction refuses it the same way `0.0005 s` is refused. Output is exact too: a value that is not a
//! whole number of nanoseconds, or not a number of seconds at all, has no clock text.

use ww_quantity::DynQuantity;
use ww_self::{ApiBundleOwned, TypeOwned, ValueOwned};

/// The forms input accepts, for the schema's description.
pub(crate) const FORMS: &str = "`H:MM:SS`, `H:MM:SS.fff` (any number of decimals) or `MM:SS`, such as `3:31:15` or `3:31:15.250`";

/// `text` as decimal seconds with their symbol (`12675.250 s`) when it is clock text. `None` when it is not (it has
/// no `:`), an error when it is but a field is out of range: minutes and seconds are 00 to 59.
pub(crate) fn to_seconds(text: &str) -> Option<Result<String, String>> {
    let text = text.trim();
    if !text.contains(':') {
        return None;
    }
    let (sign, unsigned) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    Some(
        parse(unsigned)
            .map(|seconds| format!("{sign}{seconds}"))
            .map_err(|why| format!("`{text}`: {why}; clock text is {FORMS}")),
    )
}

fn parse(text: &str) -> Result<String, String> {
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if fraction.is_some_and(|f| !digits(f)) {
        return Err("the fraction is digits".into());
    }
    let fields: Vec<&str> = whole.split(':').collect();
    if !fields.iter().all(|f| digits(f)) {
        return Err("fields are digits".into());
    }
    let (hours, minutes, seconds) = match fields.as_slice() {
        [h, m, s] => (*h, *m, *s),
        [m, s] => ("0", *m, *s),
        _ => return Err("expected two or three fields".into()),
    };
    if fields.len() == 3 && (minutes.len() != 2 || seconds.len() != 2) {
        return Err("minutes and seconds have two digits".into());
    }
    if fields.len() == 2 && (minutes.len() > 2 || seconds.len() != 2) {
        return Err("`MM:SS` has two digits each".into());
    }
    let field = |s: &str, max: u64, what: &str| match s.parse::<u64>() {
        Ok(n) if n <= max => Ok(n),
        _ => Err(format!("{what} out of range")),
    };
    let hours = field(hours, u64::from(u32::MAX), "hours")?;
    let minutes = field(minutes, 59, "minutes")?;
    let seconds = field(seconds, 59, "seconds")?;
    let total = hours * 3600 + minutes * 60 + seconds;
    Ok(match fraction {
        Some(fraction) => format!("{total}.{fraction} s"),
        None => format!("{total} s"),
    })
}

/// A quantity of seconds as clock text, `None` when it is not a number of seconds, is a float or point, or is not a
/// whole number of nanoseconds. A negative one has a leading `-`. Hours are not limited to 24, whole seconds have no
/// fraction.
pub fn clock_text_of(q: &DynQuantity) -> Option<String> {
    if q.origin.is_some() || q.unit.symbol() != "s" || q.value.is_float() {
        return None;
    }
    let (num, den) = q.prefix.magnitude()?.to_ratio()?;
    let ns = q
        .value
        .to_i128()?
        .checked_mul(i128::try_from(num).ok()?)?
        .checked_mul(1_000_000_000)?;
    let den = i128::try_from(den).ok()?;
    if ns % den != 0 {
        return None;
    }
    let ns = ns / den;
    let (sign, ns) = (if ns < 0 { "-" } else { "" }, ns.unsigned_abs());
    let (secs, frac) = (ns / 1_000_000_000, ns % 1_000_000_000);
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    let mut out = format!("{sign}{h}:{m:02}:{s:02}");
    if frac != 0 {
        let frac = format!("{frac:09}");
        out.push('.');
        out.push_str(frac.trim_end_matches('0'));
    }
    Some(out)
}

/// `value` of type `ty` as clock text, for a quantity of time ([clock_text_of]); `None` for any other value.
pub fn clock_text(value: &ValueOwned, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<String> {
    clock_text_of(&DynQuantity::from_value(value, ty, bundle)?)
}
