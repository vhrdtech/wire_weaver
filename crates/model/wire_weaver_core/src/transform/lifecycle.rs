//! `#[lifecycle(..)]` on a trait or a `ww_impl!` and `#[safe(..)]` on a property (API-85): what a level does when
//! nobody watches it any more. Read by [get_meta](super::meta::get_meta) into `Meta::lifecycle` and `Meta::safe`,
//! checked per trait by [check].

use anyhow::{Result, anyhow, bail};
use exact_units::Millis;
use proc_macro2::Ident;
use quote::ToTokens;
use shrink_wrap::UNib32;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Attribute, Expr, LitStr, Meta, Token};
use ww_self::{
    ApiItemKindOwned, ApiItemOwned, HoldDecl, LifecycleDeclOwned, MetaOwned, PropertyAccess,
    SafeDeclOwned, StepsDeclOwned,
};

/// The longest time a declaration may name, an hour: more is a typo.
const TIME_MAX: Millis<u32> = Millis::new(3_600_000);

/// One `key = value` of `#[lifecycle(..)]`.
struct Arg {
    key: Ident,
    value: Value,
}

enum Value {
    Text(LitStr),
    Word(Ident),
}

impl Parse for Arg {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let key = input.parse()?;
        let _: Token![=] = input.parse()?;
        let value = if input.peek(LitStr) {
            Value::Text(input.parse()?)
        } else {
            Value::Word(input.parse()?)
        };
        Ok(Arg { key, value })
    }
}

/// `#[lifecycle(hold = required, time = "500 ms", ..)]` or `#[lifecycle(none = "why")]`.
pub(crate) fn parse(attr: &Attribute) -> Result<LifecycleDeclOwned> {
    const EXPECTED: &str = "expected #[lifecycle(hold = required | optional, time = \"500 ms\", time_max = \"1 s\", \
        steps = \"what they do\", limit = \"800 ms\", keep_going = allowed)] or #[lifecycle(none = \"why\")]";
    let Meta::List(list) = &attr.meta else {
        bail!(EXPECTED);
    };
    let args = list
        .parse_args_with(Punctuated::<Arg, Token![,]>::parse_terminated)
        .map_err(|e| anyhow!("{EXPECTED}: {e}"))?;
    let mut required = None;
    let mut keep_going = None;
    let (mut time, mut time_max, mut limit) = (None, None, None);
    let (mut steps, mut none) = (None, None);
    for arg in &args {
        let key = arg.key.to_string();
        let repeated = match (key.as_str(), &arg.value) {
            ("hold", Value::Word(w)) if w == "required" => required.replace(true).is_some(),
            ("hold", Value::Word(w)) if w == "optional" => required.replace(false).is_some(),
            ("keep_going", Value::Word(w)) if w == "allowed" => keep_going.replace(()).is_some(),
            ("time", Value::Text(t)) => time.replace(duration(&key, t)?).is_some(),
            ("time_max", Value::Text(t)) => time_max.replace(duration(&key, t)?).is_some(),
            ("limit", Value::Text(t)) => limit.replace(duration(&key, t)?).is_some(),
            ("steps", Value::Text(t)) => steps.replace(text(&key, t)?).is_some(),
            ("none", Value::Text(t)) => none.replace(text(&key, t)?).is_some(),
            _ => bail!("unexpected `{key}` or its value, {EXPECTED}"),
        };
        if repeated {
            bail!("#[lifecycle]: `{key}` given twice");
        }
    }
    if args.is_empty() {
        bail!(EXPECTED);
    }
    if none.is_some() && args.len() > 1 {
        bail!(
            "#[lifecycle(none = ..)] says that the level needs no declaration: nothing else goes with it"
        );
    }
    let hold = match (required, time) {
        (Some(required), Some(time)) => Some(HoldDecl {
            required,
            keep_going: keep_going.is_some(),
            time,
            time_max,
        }),
        (Some(_), None) => bail!(
            "#[lifecycle(hold = ..)] needs `time = \"..\"`: how long the device waits for a sign of life. There is \
             no default, it depends on what the level drives"
        ),
        (None, None) if time_max.is_none() && keep_going.is_none() => None,
        (None, _) => bail!(
            "#[lifecycle]: `time`, `time_max` and `keep_going` are terms of a hold, add `hold = required` or \
             `hold = optional`"
        ),
    };
    if let Some(HoldDecl {
        time,
        time_max: Some(max),
        ..
    }) = &hold
        && max.get().0 < time.get().0
    {
        bail!("#[lifecycle]: `time_max` is shorter than `time`");
    }
    let steps = match (steps, limit) {
        (Some(what), Some(limit)) => Some(StepsDeclOwned { what, limit }),
        (Some(_), None) => bail!(
            "#[lifecycle(steps = ..)] needs `limit = \"..\"`: the safe values are written at the latest then"
        ),
        (None, Some(_)) => bail!("#[lifecycle]: `limit` is the time of `steps`, which is missing"),
        (None, None) => None,
    };
    Ok(LifecycleDeclOwned { hold, steps, none })
}

/// `"500 ms"` or `"2 s"`.
fn duration(key: &str, value: &LitStr) -> Result<Millis<UNib32>> {
    let value = value.value();
    let expected = || {
        anyhow!("#[lifecycle({key} = {value:?})]: expected a time such as \"500 ms\" or \"2 s\"")
    };
    let at = value
        .find(|c: char| !c.is_ascii_digit())
        .ok_or_else(expected)?;
    let (number, unit) = value.split_at(at);
    let number: u32 = number.parse().map_err(|_| expected())?;
    let ms = match unit.trim() {
        "ms" => Some(number),
        "s" => number.checked_mul(1000),
        _ => return Err(expected()),
    };
    match ms {
        Some(ms) if (1..=TIME_MAX.get()).contains(&ms) => Ok(Millis::new(UNib32(ms))),
        _ => bail!("#[lifecycle({key} = {value:?})]: from 1 ms to an hour"),
    }
}

fn text(key: &str, value: &LitStr) -> Result<String> {
    let value = value.value();
    if value.trim().is_empty() {
        bail!("#[lifecycle({key} = \"\")]: say it in a few words");
    }
    Ok(value)
}

/// `#[safe(value)]` or `#[safe(lost = value, closed = value, going_down = value, start = value)]`.
pub(crate) fn parse_safe(attr: &Attribute) -> Result<SafeDeclOwned> {
    const EXPECTED: &str = "expected #[safe(value)] or #[safe(lost = value, closed = value, going_down = value, start = value)]";
    let Meta::List(list) = &attr.meta else {
        bail!(EXPECTED);
    };
    let args = list
        .parse_args_with(Punctuated::<Expr, Token![,]>::parse_terminated)
        .map_err(|e| anyhow!("{EXPECTED}: {e}"))?;
    let written = |e: &Expr| e.to_token_stream().to_string();
    let mut safe = SafeDeclOwned::default();
    if let [value] = args.iter().collect::<Vec<_>>()[..]
        && !matches!(value, Expr::Assign(_))
    {
        safe.lost = Some(written(value));
        safe.start = safe.lost.clone();
        return Ok(safe);
    }
    for arg in &args {
        let Expr::Assign(assign) = arg else {
            bail!(EXPECTED);
        };
        let event = written(&assign.left);
        let slot = match event.as_str() {
            "lost" => &mut safe.lost,
            "closed" => &mut safe.closed,
            "going_down" => &mut safe.going_down,
            "start" => &mut safe.start,
            _ => bail!("#[safe]: unknown event `{event}`, {EXPECTED}"),
        };
        if slot.replace(written(&assign.right)).is_some() {
            bail!("#[safe]: `{event}` given twice");
        }
    }
    if safe == SafeDeclOwned::default() {
        bail!(EXPECTED);
    }
    Ok(safe)
}

/// Refuses `#[safe]` on an item of trait `trait_name` that isn't a writable property, and any under a trait whose
/// `#[lifecycle(none = ..)]` says that it needs none.
pub(crate) fn check(
    trait_name: &str,
    level: Option<&MetaOwned>,
    items: &[ApiItemOwned],
) -> Result<()> {
    let none = level
        .and_then(|m| m.lifecycle.as_ref())
        .is_some_and(|l| l.none.is_some());
    for item in items.iter().filter(|i| i.safe().is_some()) {
        let name = &item.ident;
        if !matches!(
            item.kind,
            ApiItemKindOwned::Property {
                access: PropertyAccess::ReadWrite { .. } | PropertyAccess::WriteOnly,
                ..
            }
        ) {
            bail!("#[safe] on `{trait_name}::{name}`: only an rw or wo property! has a safe value");
        }
        if none {
            bail!(
                "#[safe] on `{trait_name}::{name}`, while #[lifecycle(none = ..)] on `{trait_name}` says that it \
                 needs no declaration"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::transform::api::tests::load_src;
    use ww_self::SafeEvent;

    fn api(on_trait: &str, on_impl: &str, items: &str) -> String {
        format!(
            "#[ww_api_root] #[effect(edit)] pub trait Api {{ {on_impl} ww_impl!(m: Motor); ww_impl!(n: Motor); }}\n\
             #[ww_trait] {on_trait} #[effect(edit)] pub trait Motor {{ {items} }}"
        )
    }

    const RW: &str = "property!(rw enabled: bool);";

    #[test]
    fn a_place_wins_over_its_trait() {
        let src = api(
            "#[lifecycle(hold = required, time = \"500 ms\", time_max = \"1 s\", steps = \"ramps\", limit = \"800 ms\")]",
            "#[lifecycle(hold = optional, time = \"2 s\", keep_going = allowed)]",
            "#[safe(false)] property!(rw enabled: bool); #[safe(lost = 0, going_down = 1 + 1)] property!(rw t: u8);",
        );
        let bundle = load_src("lifecycle", &src).unwrap();
        let [m, n] = &bundle.root.items[..] else {
            panic!("two items");
        };
        let of = |item: &ww_self::ApiItemOwned| item.lifecycle(&bundle).unwrap().to_string();
        assert_eq!(
            of(m),
            "hold = optional, time = \"2000 ms\", keep_going = allowed"
        );
        assert_eq!(
            of(n),
            "hold = required, time = \"500 ms\", time_max = \"1000 ms\", steps = \"ramps\", limit = \"800 ms\""
        );
        let motor = n.get_as_level(&bundle).unwrap();
        let safe: Vec<_> = motor
            .items
            .iter()
            .map(|i| SafeEvent::NAMED.map(|(event, _)| i.safe().unwrap().at(event)))
            .collect();
        assert_eq!(safe[0], [Some("false"); 4]);
        assert_eq!(safe[1], [Some("0"), Some("0"), Some("1 + 1"), None]);
    }

    #[test]
    fn a_hold_without_time_is_refused() {
        for hold in ["required", "optional"] {
            let src = api(&format!("#[lifecycle(hold = {hold})]"), "", RW);
            let e = format!("{:?}", load_src("lifecycle_no_time", &src).unwrap_err());
            assert!(e.contains("needs `time = \"..\"`"), "{e}");
        }
    }

    #[test]
    fn a_wrong_lifecycle_is_refused() {
        for (args, expected) in [
            ("", "expected #[lifecycle("),
            ("time = \"1 s\"", "terms of a hold"),
            ("keep_going = allowed", "terms of a hold"),
            ("hold = maybe, time = \"1 s\"", "unexpected `hold`"),
            ("hold = optional, time = \"1\"", "expected a time"),
            ("hold = optional, time = \"1 h\"", "expected a time"),
            ("hold = optional, time = \"0 ms\"", "from 1 ms"),
            (
                "hold = optional, time = \"1 s\", time_max = \"1 ms\"",
                "shorter than `time`",
            ),
            (
                "hold = optional, time = \"1 s\", time = \"2 s\"",
                "given twice",
            ),
            ("steps = \"ramps\"", "needs `limit"),
            ("limit = \"1 s\"", "`limit` is the time of `steps`"),
            ("none = \"\"", "in a few words"),
            (
                "none = \"LEDs\", steps = \"x\", limit = \"1 s\"",
                "nothing else goes with it",
            ),
        ] {
            let src = api(&format!("#[lifecycle({args})]"), "", RW);
            let e = format!("{:?}", load_src("lifecycle_bad", &src).unwrap_err());
            assert!(e.contains(expected), "{args}: {e}");
        }
    }

    #[test]
    fn a_wrong_safe_is_refused() {
        for (on_trait, items, expected) in [
            (
                "",
                "#[safe(0)] property!(ro t: u8);",
                "`Motor::t`: only an rw or wo",
            ),
            ("", "#[safe(0)] fn f();", "only an rw or wo"),
            ("", "#[safe] property!(rw t: u8);", "expected #[safe("),
            (
                "",
                "#[safe(lost = 0, lost = 1)] property!(rw t: u8);",
                "given twice",
            ),
            (
                "",
                "#[safe(stop = 0)] property!(rw t: u8);",
                "unknown event `stop`",
            ),
            ("", "#[safe(0, 1)] property!(rw t: u8);", "expected #[safe("),
            ("#[safe(0)]", RW, "not on a trait or a ww_impl!"),
            (
                "#[lifecycle(none = \"LEDs\")]",
                "#[safe(0)] property!(rw t: u8);",
                "needs no declaration",
            ),
            (
                "",
                "#[lifecycle(none = \"x\")] property!(rw t: u8);",
                "on a trait or a ww_impl!",
            ),
        ] {
            let src = api(on_trait, "", items);
            let e = format!("{:?}", load_src("safe_bad", &src).unwrap_err());
            assert!(e.contains(expected), "{items}: {e}");
        }
    }
}
