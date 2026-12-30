//! Own markers as the macros that declare them: `unit!`, `scale!`, `origin!`, `quantity!` and a `Reference`.

use std::fmt::Write as _;

use anyhow::{Context, Result, bail};
use wire_weaver_client::ww_self::{
    MarkerDefOwned, OriginDefOwned, ReferenceDefOwned, ReferenceHow, ScaleDefOwned, TimeCounting,
    TimeZero,
};
use ww_si::exact_units::{
    self, Character, DimOwned, Exp, Magnitude, MarkerId, MarkerIdOwned, Offset, PrefixPolicy,
    ProvenanceOwned, QuantityDefOwned, UnitDefOwned, UnitExpr, UnitNames,
};

use super::{
    names,
    types::{Def, Printer, own_name},
};

/// The true bases of SI in the order of a dimension's exponents, as `unit!` spells them.
const SI_BASES: [&str; 7] = ["s", "m", "kg", "a", "k", "mol", "cd"];

/// Prefixes by their bit in a `PrefixSet`.
const PREFIXES: [&str; 28] = [
    "Quecto", "Ronto", "Yocto", "Zepto", "Atto", "Femto", "Pico", "Nano", "Micro", "Milli",
    "Centi", "Deci", "Deca", "Hecto", "Kilo", "Mega", "Giga", "Tera", "Peta", "Exa", "Zetta",
    "Yotta", "Ronna", "Quetta", "Kibi", "Mebi", "Gibi", "Tebi",
];

/// An origin that another one can be `above` of, as far as the macro passes it on.
struct Parent {
    id: MarkerIdOwned,
    unit: MarkerIdOwned,
    symbol: String,
    reference: MarkerIdOwned,
    offset: Offset,
    shown: Offset,
    modulus: Option<Magnitude>,
    step: Magnitude,
}

impl<'b> Printer<'b> {
    /// The declaration of the own marker `ident`, `docs` its doc comments and attributes.
    pub fn marker(&mut self, ident: &str, docs: &str, marker: &MarkerDefOwned) -> Result<String> {
        self.needs.ww_si = true;
        let name = own_name(ident)?;
        let at = || format!("the marker {ident}");
        match marker {
            MarkerDefOwned::Unit(def) => {
                let line = self.unit(ident, def, false).with_context(at)?;
                Ok(format!(
                    "ww_si::unit! {{\n{docs}pub struct {name} = {line};\n}}\n"
                ))
            }
            MarkerDefOwned::Base(def) => {
                let line = self.unit(ident, def, true).with_context(at)?;
                Ok(format!(
                    "ww_si::unit! {{\n{docs}pub struct {name} = {line};\n}}\n"
                ))
            }
            MarkerDefOwned::Scale(def) => {
                let line = scale(def).with_context(at)?;
                Ok(format!(
                    "ww_si::scale! {{\n{docs}pub struct {name} = {line};\n}}\n"
                ))
            }
            MarkerDefOwned::Origin(def) => {
                let body = self.origin(def).with_context(at)?;
                Ok(format!(
                    "ww_si::origin! {{\n{docs}pub struct {name} {{ {body} }}\n}}\n"
                ))
            }
            MarkerDefOwned::Quantity(def) => {
                let line = self.quantity(def).with_context(at)?;
                Ok(format!(
                    "ww_si::quantity! {{\n{docs}pub struct {name}{line};\n}}\n"
                ))
            }
            MarkerDefOwned::Reference(def) => reference(&name, docs, def).with_context(at),
            MarkerDefOwned::System(_) => {
                bail!("a system of units ({ident}) has no declaration that `ww api` reads")
            }
            MarkerDefOwned::Codec(_) | MarkerDefOwned::Curve(_) => {
                bail!(
                    "the codec {ident} is Rust code of its crate, which a device doesn't describe"
                )
            }
            other => {
                bail!("{ident} is a marker of exact_units itself ({other:?}), not one of the API")
            }
        }
    }

    /// `"sym" (names), [dimension] quantity Q, scale, conventional(..)`
    fn unit(&mut self, ident: &str, def: &UnitDefOwned, is_base: bool) -> Result<String> {
        let is_one = def.scale == Magnitude::ONE;
        let is_defined = matches!(def.provenance, ProvenanceOwned::Defined);
        let dim = if is_base {
            "base".to_owned()
        } else {
            self.unit_dim(ident, &def.dim)?
        };
        let has_scale = !is_one || !is_defined;
        let default_prefixes = if dim.starts_with("base") || has_scale {
            PrefixPolicy::None
        } else {
            PrefixPolicy::Decimal
        };
        let mut out = format!("{:?}", def.names.symbol);
        let names = unit_names(def, default_prefixes)?;
        if !names.is_empty() {
            write!(out, " ({})", names.join(", "))?;
        }
        write!(out, ", {dim}")?;
        if let Some(quantity) = &def.quantity {
            write!(
                out,
                " quantity {}",
                self.marker_path(quantity, &["quantities"])?
            )?;
        }
        if has_scale {
            write!(out, ", {}", magnitude(&def.scale)?)?;
        }
        match &def.provenance {
            ProvenanceOwned::Defined => {}
            ProvenanceOwned::Conventional { source, year } => {
                write!(out, ", conventional({source:?}, {year})")?
            }
            other => bail!("where its scale comes from ({other:?}) has no spelling in `unit!`"),
        }
        Ok(out)
    }

    /// `[s 1, m -2]`, or `base(Neper)` for a scaled unit of another marker's base.
    fn unit_dim(&mut self, ident: &str, dim: &DimOwned) -> Result<String> {
        let is_distinguished = |base: &MarkerIdOwned| {
            base.crate_name == "exact_units" && matches!(base.name.as_str(), "Radian" | "Bit")
        };
        if let [base] = dim.bases()
            && !is_distinguished(&base.base)
            && base.exp == Exp::ONE
            && dim.exps().iter().all(|e| e.is_zero())
        {
            let own = names::crate_ident(self.bundle.crate_name(self.root)?)?;
            if self.crate_of(&base.base)? != own {
                bail!(
                    "its base {}::{} is another crate's, or not in the model",
                    base.base.crate_name,
                    base.base.name
                );
            }
            return Ok(if base.base.name == ident {
                "base".to_owned()
            } else {
                format!("base({})", names::ident(&base.base.name)?)
            });
        }
        self.dim(dim)
    }

    fn dim(&mut self, dim: &DimOwned) -> Result<String> {
        let system = dim.system();
        let (prefix, bases): (_, Vec<&str>) = if system.crate_name == "exact_units"
            && system.name == "Si"
        {
            (String::new(), SI_BASES.to_vec())
        } else {
            let id = MarkerId {
                crate_name: &system.crate_name,
                name: &system.name,
            };
            let Some(def) = exact_units::systems::builtin(id) else {
                bail!(
                    "its system {}::{} is not one that `unit!` names",
                    system.crate_name,
                    system.name
                );
            };
            self.needs.ww_si_features.insert("systems");
            let name = names::segment(&format!("ww_si::systems::{}", names::ident(&system.name)?));
            (
                format!("{name}: "),
                def.bases.iter().filter_map(Result::ok).collect(),
            )
        };
        let mut exps = vec![];
        let true_exps = dim.exps();
        for (i, exp) in true_exps.iter().enumerate().filter(|(_, e)| !e.is_zero()) {
            let Some(base) = bases.get(i) else {
                bail!("its dimension has a base past those of its system");
            };
            exps.push(format!("{base} {}", exponent(*exp)));
        }
        for base in dim.bases() {
            let word = match (base.base.crate_name.as_str(), base.base.name.as_str()) {
                ("exact_units", "Radian") => "rad",
                ("exact_units", "Bit") => "bit",
                (krate, name) => bail!(
                    "its dimension has the base {krate}::{name}, which `unit!` can't name in a product"
                ),
            };
            exps.push(format!("{word} {}", exponent(base.exp)));
        }
        Ok(format!("[{prefix}{}]", exps.join(", ")))
    }

    /// `= [exps]` of a root quantity, `: Parent` of any other.
    fn quantity(&mut self, def: &QuantityDefOwned) -> Result<String> {
        let kind = if def.is_kind { "kind " } else { "" };
        let mut out = match &def.parent {
            Some(parent) => format!(": {kind}{}", self.marker_path(parent, &["quantities"])?),
            None => format!(" = {kind}{}", self.dim(&def.dim)?),
        };
        match def.character {
            Character::Scalar => {}
            Character::Complex => out.push_str(", complex"),
            Character::Vector => out.push_str(", vector"),
        }
        Ok(out)
    }

    fn origin(&mut self, def: &OriginDefOwned) -> Result<String> {
        if def.shown != def.offset {
            return self.origin_above(def);
        }
        let mut out = format!(
            "unit: {}, symbol: {:?}, offset: {}",
            self.marker_path(&def.unit.id, &["units"])?,
            def.symbol,
            offset(&def.offset)?,
        );
        if def.step != Magnitude::ONE {
            let step = match (def.step.as_pow10(), def.step.to_ratio()) {
                (Some(e), _) => format!("pow10({e})"),
                (None, Some((num, den))) => format!("ratio({num}, {den})"),
                (None, None) => bail!("its step {:?} is not a ratio", def.step),
            };
            write!(out, ", step: ww_si::Magnitude::{step}")?;
        }
        if (
            def.reference.id.crate_name.as_str(),
            def.reference.id.name.as_str(),
        ) != ("exact_units", "UnitZero")
        {
            write!(
                out,
                ", reference: {}",
                self.marker_path(&def.reference.id, &["origins"])?
            )?;
        }
        if let Some(modulus) = &def.modulus {
            write!(
                out,
                ", modulus: {}<{}>",
                names::path("ww_si::exact_units::Modulo"),
                modulus_scale(modulus)?
            )?;
        }
        Ok(out)
    }

    /// `above: Celsius, offset: ..` for an origin whose readings are shown from its parent: what it adds to the parent.
    fn origin_above(&mut self, def: &OriginDefOwned) -> Result<String> {
        let mut parents = self.origins();
        parents.retain(|parent| {
            parent.id != def.id
                && parent.shown == def.shown
                && parent.unit == def.unit.id
                && parent.symbol == def.symbol
                && parent.reference == def.reference.id
                && parent.modulus == def.modulus
                && parent.step == def.step
        });
        // the closest is the one whose own zero is where its readings start
        let parent = parents
            .iter()
            .find(|p| p.shown == p.offset)
            .or(parents.first());
        let Some(parent) = parent else {
            bail!("it is above an origin that the model doesn't list");
        };
        let Some(added) = def.offset.checked_add(parent.offset.neg()) else {
            bail!("its offset from {} is out of range", parent.id.name);
        };
        Ok(format!(
            "above: {}, offset: {}",
            self.marker_path(&parent.id, &["origins"])?,
            offset(&added)?
        ))
    }

    /// Every origin a parent can be: those in the model, and exact_units'.
    fn origins(&self) -> Vec<Parent> {
        let bundle = self.bundle;
        let in_model = (0u32..).zip(&bundle.types).filter_map(|(idx, _)| {
            let Ok(Def::Struct(item)) = self.definition(idx) else {
                return None;
            };
            let Some(MarkerDefOwned::Origin(def)) = item.marker() else {
                return None;
            };
            Some(Parent {
                id: def.id.clone(),
                unit: def.unit.id.clone(),
                symbol: def.symbol.clone(),
                reference: def.reference.id.clone(),
                offset: def.offset,
                shown: def.shown,
                modulus: def.modulus,
                step: def.step,
            })
        });
        let built_in = exact_units::origins::ALL.iter().filter_map(|def| {
            let UnitExpr::Named(unit) = def.unit else {
                return None;
            };
            Some(Parent {
                id: MarkerIdOwned::from(def.id),
                unit: MarkerIdOwned::from(unit.id),
                symbol: def.symbol.to_owned(),
                reference: MarkerIdOwned::from(def.reference.id),
                offset: def.offset,
                shown: def.shown,
                modulus: def.modulus,
                step: def.step,
            })
        });
        in_model.chain(built_in).collect()
    }

    /// The crate of the marker `id`, as the model names it. An API built at start has the name its registry was given,
    /// while the ids of its own markers name the firmware's crate, which the model doesn't list.
    fn crate_of(&self, id: &MarkerIdOwned) -> Result<String> {
        let krate = names::crate_ident(&id.crate_name)?;
        let own = names::crate_ident(self.bundle.crate_name(self.root)?)?;
        let is_listed = krate == own
            || krate == "exact_units"
            || self
                .bundle
                .ext_crates
                .iter()
                .any(|listed| listed.crate_id.replace('-', "_") == krate);
        if is_listed {
            return Ok(krate);
        }
        let is_defined = self.own_definitions().iter().any(|(_, def)| {
            let Def::Struct(item) = def else {
                return false;
            };
            item.marker().and_then(marker_id) == Some(id)
        });
        Ok(if is_defined { own } else { krate })
    }

    /// The path of the marker `id`: a definition of the model, else one of exact_units in `modules`.
    fn marker_path(&mut self, id: &MarkerIdOwned, modules: &[&str]) -> Result<String> {
        let krate = self.crate_of(id)?;
        let bundle = self.bundle;
        for (idx, _) in (0u32..).zip(&bundle.types) {
            let Ok(Def::Struct(def)) = self.definition(idx) else {
                continue;
            };
            let is_same_crate = bundle
                .crate_name(def.crate_idx.0)
                .is_ok_and(|name| name.replace('-', "_") == krate);
            if is_same_crate && def.ident == id.name && def.marker().is_some() {
                let modules = def.path.as_deref().unwrap_or_default();
                return Ok(names::path(&self.path_of(
                    def.crate_idx.0,
                    modules,
                    &def.ident,
                )?));
            }
        }
        if krate != "exact_units" {
            bail!(
                "the model has no definition of its {}::{}",
                id.crate_name,
                id.name
            );
        }
        let name = names::ident(&id.name)?;
        let modules = if name == "AmbientPressure" {
            "exact_units".to_owned()
        } else {
            modules.join("::")
        };
        Ok(names::path(&format!("ww_si::{modules}::{name}")))
    }
}

/// Who the marker is, for one that a `unit!`, `quantity!`, `origin!` or a `Reference` declares.
fn marker_id(marker: &MarkerDefOwned) -> Option<&MarkerIdOwned> {
    match marker {
        MarkerDefOwned::Unit(def) | MarkerDefOwned::Base(def) => Some(&def.id),
        MarkerDefOwned::Quantity(def) => Some(&def.id),
        MarkerDefOwned::Origin(def) => Some(&def.id),
        MarkerDefOwned::Reference(def) => Some(&def.id),
        _ => None,
    }
}

/// The names in parentheses after a unit's symbol: only those that differ from what the symbol gives by itself.
fn unit_names(def: &UnitDefOwned, default_prefixes: PrefixPolicy) -> Result<Vec<String>> {
    let names = &def.names;
    let default = UnitNames::new(&names.symbol, default_prefixes);
    let mut out = vec![];
    if names.ascii.as_deref() != default.ascii {
        let Some(ascii) = &names.ascii else {
            bail!("a symbol without its ASCII form has no spelling in `unit!`");
        };
        out.push(format!("ascii {ascii:?}"));
    }
    if names.long != default.long || names.plural != default.plural {
        let plural = if names.plural == format!("{}s", names.long) {
            String::new()
        } else {
            format!(" plural {:?}", names.plural)
        };
        out.push(format!("long {:?}{plural}", names.long));
    }
    if !names.aliases.is_empty() {
        let aliases: Vec<_> = names
            .aliases
            .split('|')
            .map(|alias| format!("{alias:?}"))
            .collect();
        out.push(format!("aliases [{}]", aliases.join(", ")));
    }
    if names.ucum.as_deref() != default.ucum {
        let Some(ucum) = &names.ucum else {
            bail!("a symbol without its UCUM code has no spelling in `unit!`");
        };
        out.push(format!("ucum {ucum:?}"));
    }
    if names.prefixes != default.prefixes {
        out.push(match names.prefixes {
            PrefixPolicy::None => "prefixes none".to_owned(),
            PrefixPolicy::Decimal => "prefixes decimal".to_owned(),
            PrefixPolicy::DecimalAndBinary => "prefixes decimal_and_binary".to_owned(),
            PrefixPolicy::Only(set) => {
                let only: Vec<_> = (0u32..)
                    .zip(PREFIXES)
                    .filter(|(bit, _)| set.bits & (1 << bit) != 0)
                    .map(|(_, name)| name)
                    .collect();
                format!("prefixes only [{}]", only.join(", "))
            }
        });
    }
    Ok(out)
}

/// `1`, `-2`, `1/2`
fn exponent(exp: Exp) -> String {
    match exp.whole() {
        Some(whole) => whole.to_string(),
        None => format!("{}/2", exp.halves()),
    }
}

/// `"sym", Pow10(-2)` of a `scale!`.
fn scale(def: &ScaleDefOwned) -> Result<String> {
    Ok(format!("{:?}, {}", def.symbol, magnitude(&def.magnitude)?))
}

/// `Pow10(3)` or `Exact(5 / 9, pow10 -2, pi 1)`.
fn magnitude(m: &Magnitude) -> Result<String> {
    if let Some(e) = m.as_pow10().filter(|e| *e != 0) {
        return Ok(format!("Pow10({e})"));
    }
    let (mut num, mut den) = (1u64, 1u64);
    for power in m.primes() {
        let (prime, exp_x2) = (power.prime, power.exp);
        if exp_x2 % 2 != 0 {
            bail!("its scale has a square root of {prime}, which has no spelling in `Exact(..)`");
        }
        let side = if exp_x2 > 0 { &mut num } else { &mut den };
        let factor = prime.checked_pow(u32::from(exp_x2.unsigned_abs() / 2));
        *side = factor
            .and_then(|f| side.checked_mul(f))
            .context("its scale is past 64 bits")?;
    }
    let (pow10, pow2) = m.pow10_pow2_x2();
    let symbols = m.symbols_x2();
    let mut out = format!("Exact({num} / {den}");
    for (name, exp_x2) in [
        ("pow10", pow10),
        ("pow2", pow2),
        ("pi", symbols.pi),
        ("ln2", symbols.ln2),
        ("ln10", symbols.ln10),
    ] {
        if exp_x2 % 2 != 0 {
            bail!("its scale has a square root of {name}, which has no spelling in `Exact(..)`");
        }
        if exp_x2 != 0 {
            write!(out, ", {name} {}", exp_x2 / 2)?;
        }
    }
    for (name, exp_x2) in [("mu0", symbols.mu0), ("g", symbols.g), ("m_u", symbols.m_u)] {
        if exp_x2 % 2 != 0 {
            write!(out, ", {name} {exp_x2} / 2")?;
        } else if exp_x2 != 0 {
            write!(out, ", {name} {}", exp_x2 / 2)?;
        }
    }
    out.push(')');
    Ok(out)
}

/// The scale of `Modulo<S>` as a type.
fn modulus_scale(m: &Magnitude) -> Result<String> {
    Ok(match (m.as_pow10(), m.to_ratio()) {
        (Some(0), _) => names::path("ww_si::prefix::One"),
        (Some(e), _) => format!("{}<{e}>", names::path("ww_si::prefix::Pow10")),
        (None, Some((num, den))) => {
            format!("{}<{num}, {den}>", names::path("ww_si::prefix::Rational"))
        }
        (None, None) => bail!("its modulus {m:?} is not a ratio"),
    })
}

/// An expression for `offset`.
fn offset(offset: &Offset) -> Result<String> {
    if offset.is_zero() {
        return Ok("ww_si::Offset::ZERO".to_owned());
    }
    match offset.to_ratio() {
        Some((num, 1)) => Ok(format!("ww_si::Offset::int({num})")),
        Some((num, den)) => Ok(format!("ww_si::Offset::ratio({num}, {den})")),
        None => bail!("its offset {offset:?} is not a ratio"),
    }
}

/// A `Reference` has no macro: the struct and its `impl`.
fn reference(name: &str, docs: &str, def: &ReferenceDefOwned) -> Result<String> {
    let how = match def.how {
        ReferenceHow::Exact => "Exact".to_owned(),
        ReferenceHow::RunTime => "RunTime".to_owned(),
        ReferenceHow::TimeScale(scale) => {
            let counting = match scale.counting {
                TimeCounting::EverySecond => "EverySecond",
                TimeCounting::PosixDays => "PosixDays",
                other => bail!("the way it counts seconds ({other:?}) is unknown here"),
            };
            let zero = match scale.zero {
                TimeZero::Agreed => "Agreed",
                TimeZero::RunTime => "RunTime",
                other => bail!("its zero ({other:?}) is unknown here"),
            };
            format!(
                "TimeScale(ww_si::TimeScaleDef {{ counting: ww_si::TimeCounting::{counting}, \
                 zero: ww_si::TimeZero::{zero} }})"
            )
        }
        other => bail!("how it is known ({other:?}) is unknown here"),
    };
    Ok(format!(
        "{docs}#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]\npub struct {name};\n\n\
         impl ww_si::Reference for {name} {{\n\
         const ID: ww_si::MarkerId<'static> = ww_si::MarkerId {{ crate_name: {:?}, name: {:?} }};\n\
         const NAME: &'static str = {:?};\n\
         const HOW: ww_si::ReferenceHow = ww_si::ReferenceHow::{how};\n}}\n",
        def.id.crate_name, def.id.name, def.name,
    ))
}
