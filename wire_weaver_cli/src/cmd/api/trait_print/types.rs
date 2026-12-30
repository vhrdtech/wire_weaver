//! Types as source: their uses, and the definitions of the API crate.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use anyhow::{Context, Result, anyhow, bail};
use shrink_wrap::ElementSize;
use wire_weaver_client::ww_self::{
    ApiBundleOwned, FieldOwned, FieldsOwned, FutureVersionOwned, GenericArgOwned,
    GenericParamKindOwned, GenericParamOwned, ItemEnumOwned, ItemStructOwned, Length,
    NumericBaseType, Repr, TypeLocationOwned, TypeOwned, ValueOwned, VariantOwned, enum_set,
};
use ww_numeric::NumericAnyTypeOwned;
use ww_si::exact_units::UnitExpr;

use super::names;

/// Modules of exact_units that `ww_si` has under the same name.
const WW_SI_MODULES: &[&str] = &[
    "base",
    "codec",
    "origins",
    "prefix",
    "quantities",
    "quantity",
    "scale",
    "systems",
    "unit",
    "units",
];

/// Types at the root of exact_units that `ww_si` has at its own.
const WW_SI_ROOT: &[&str] = &[
    "Dim",
    "Exp",
    "Finite",
    "Fixed",
    "Index",
    "IndexFrom1",
    "Linear",
    "Magnitude",
    "MarkerId",
    "MaybeNan",
    "Offset",
    "Point",
    "Prefix",
    "PrefixPolicy",
    "Provenance",
    "QuantityDef",
    "Range",
    "RangeDec",
    "RangeU64",
    "ReferenceDef",
    "ReferenceHow",
    "Rounding",
    "RunScale",
    "SIExpr",
    "Scaled",
    "Seq",
    "SystemDef",
    "TimeCounting",
    "TimeScaleDef",
    "TimeZero",
    "Unbounded",
    "UnitDef",
    "UnitNames",
    "UnitZero",
];

/// Aliases of `Fixed` by the unit and the scale they stand for. `true`: the alias takes bounds too.
const FIXED_ALIASES: &[(&str, &str, &str, bool)] = &[
    ("units::Second", "prefix::Micro", "Micros", false),
    ("units::Second", "prefix::Milli", "Millis", false),
    ("units::Second", "prefix::Nano", "Nanos", false),
    ("units::Second", "prefix::One", "Secs", false),
    ("units::Hertz", "prefix::One", "Hz", false),
    ("units::Ratio", "prefix::Centi", "Percent", false),
    ("units::Ratio", "prefix::Milli", "Permille", false),
    ("units::Ratio", "prefix::Micro", "Ppm", false),
    ("units::Ratio", "prefix::Nano", "Ppb", false),
    ("units::Byte", "prefix::One", "Bytes", true),
    ("units::Byte", "prefix::Kibi", "Kibibytes", true),
    ("units::Byte", "prefix::Mebi", "Mebibytes", true),
    ("units::Byte", "prefix::Gibi", "Gibibytes", true),
];

/// What the printed crate needs beyond `ww_api`.
#[derive(Default)]
pub(super) struct Needs {
    /// Crates of the bundle whose types or traits the source names, by index.
    pub crates: BTreeSet<u32>,
    pub ww_si: bool,
    /// Extra features of `ww_si`: `systems`, `customary`, `nuclear`.
    pub ww_si_features: BTreeSet<&'static str>,
    pub enumset: bool,
    pub ww_keyed: bool,
}

pub(super) struct Printer<'b> {
    pub bundle: &'b ApiBundleOwned,
    /// The crate that is printed, by index.
    pub root: u32,
    pub needs: Needs,
    /// What a person has to look at, in the order found.
    pub notes: Vec<String>,
    /// Aliases the source of a `#[safe(..)]` or a `#[default]` names, with the type they stand for.
    pub aliases: BTreeMap<String, String>,
    /// Own types that are the error of an item, by index.
    pub errors: BTreeSet<u32>,
    set_only: HashSet<u32>,
}

/// A definition a type refers to.
pub(super) enum Def<'b> {
    Struct(&'b ItemStructOwned),
    Enum(&'b ItemEnumOwned),
}

impl<'b> Def<'b> {
    fn of(ty: &'b TypeOwned) -> Option<Self> {
        match ty {
            TypeOwned::Struct(def) => Some(Def::Struct(def)),
            TypeOwned::Enum(def) => Some(Def::Enum(def)),
            _ => None,
        }
    }

    pub fn ident(&self) -> &'b str {
        match self {
            Def::Struct(def) => &def.ident,
            Def::Enum(def) => &def.ident,
        }
    }

    pub fn modules(&self) -> &'b [String] {
        match self {
            Def::Struct(def) => def.path.as_deref(),
            Def::Enum(def) => def.path.as_deref(),
        }
        .unwrap_or_default()
    }

    fn crate_idx(&self) -> u32 {
        match self {
            Def::Struct(def) => def.crate_idx.0,
            Def::Enum(def) => def.crate_idx.0,
        }
    }

    pub fn is_lifetime(&self, bundle: &ApiBundleOwned) -> Result<bool> {
        match self {
            Def::Struct(def) => def.is_lifetime(bundle),
            Def::Enum(def) => def.is_lifetime(bundle),
        }
    }

    /// `units::Volt`
    pub fn qualified(&self) -> String {
        match self {
            Def::Struct(def) => def.qualified_name(),
            Def::Enum(def) => def.qualified_name(),
        }
    }
}

impl<'b> Printer<'b> {
    pub fn new(bundle: &'b ApiBundleOwned) -> Self {
        Self {
            bundle,
            root: bundle.root.crate_idx.0,
            needs: Needs::default(),
            notes: vec![],
            aliases: BTreeMap::new(),
            errors: BTreeSet::new(),
            set_only: enum_set::set_only_types(bundle),
        }
    }

    pub fn note(&mut self, note: String) {
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    /// The definitions of the printed crate, by index into the bundle's types.
    pub fn own_definitions(&self) -> Vec<(u32, Def<'b>)> {
        let bundle = self.bundle;
        (0u32..)
            .zip(&bundle.types)
            .filter_map(|(idx, location)| match location {
                TypeLocationOwned::InLine { ty, .. } => Some((idx, Def::of(ty)?)),
                TypeLocationOwned::SkippedFullVersion { .. } => None,
            })
            .filter(|(_, def)| def.crate_idx() == self.root)
            .collect()
    }

    pub fn definition(&self, type_idx: u32) -> Result<Def<'b>> {
        let bundle = self.bundle;
        match bundle.types.get(type_idx as usize) {
            Some(TypeLocationOwned::InLine { ty, .. }) => Def::of(ty)
                .ok_or_else(|| anyhow!("type {type_idx} of the model is not a definition")),
            Some(TypeLocationOwned::SkippedFullVersion {
                crate_idx,
                type_name,
                ..
            }) => Err(self.skipped("type", type_name, crate_idx.0)),
            None => bail!("the model has no type {type_idx}"),
        }
    }

    /// The error for a definition that the device left out and no snapshot has.
    pub fn skipped(&self, what: &str, name: &str, crate_idx: u32) -> anyhow::Error {
        match self.bundle.crate_version(crate_idx) {
            Ok(krate) => {
                let version = version(krate);
                let krate = &krate.crate_id;
                anyhow!(
                    "the device left out the definition of the {what} {krate}::{name} ({version}) and no snapshot \
                     here has it: `ww api fetch {krate} {version}` gets it"
                )
            }
            Err(e) => e.context(format!("the {what} {name} has no definition")),
        }
    }

    /// The path of `modules::ident` of crate `crate_idx`, as a mark for [names::finish].
    pub fn path_of(&mut self, crate_idx: u32, modules: &[String], ident: &str) -> Result<String> {
        let mut segments = vec![];
        if crate_idx == self.root {
            segments.push("crate".to_owned());
        } else {
            let bundle = self.bundle;
            let krate = names::crate_ident(bundle.crate_name(crate_idx)?)?;
            match krate.as_str() {
                "exact_units" => {
                    self.needs.ww_si = true;
                    segments.push("ww_si".to_owned());
                    let is_in_ww_si = match modules.first() {
                        Some(module) => WW_SI_MODULES.contains(&module.as_str()),
                        None => WW_SI_ROOT.contains(&ident),
                    };
                    if !is_in_ww_si {
                        segments.push("exact_units".to_owned());
                    }
                }
                "ww_numeric" => {
                    self.needs.ww_si = true;
                    segments.extend(["ww_si".to_owned(), krate]);
                }
                "ww_error" | "ww_version" | "shrink_wrap" => {
                    segments.extend(["ww_api".to_owned(), krate])
                }
                "ww_api" => segments.push(krate),
                _ => {
                    self.needs.ww_si |= krate == "ww_si";
                    self.needs.crates.insert(crate_idx);
                    segments.push(krate);
                }
            }
        }
        for module in modules {
            segments.push(names::ident(module)?);
        }
        segments.push(names::ident(ident)?);
        Ok(segments.join("::"))
    }

    fn def_path(&mut self, def: &Def<'b>) -> Result<String> {
        if matches!(def, Def::Enum(def) if def.ident == "Infallible" && def.variants.is_empty()) {
            return Ok("core::convert::Infallible".to_owned());
        }
        self.path_of(def.crate_idx(), def.modules(), def.ident())
    }

    /// A use of `ty`, inside a definition with the parameters `scope`.
    pub fn ty(&mut self, ty: &'b TypeOwned, scope: &'b [GenericParamOwned]) -> Result<String> {
        Ok(match ty {
            TypeOwned::Bool => "bool".to_owned(),
            TypeOwned::Char => "char".to_owned(),
            TypeOwned::NumericAny(NumericAnyTypeOwned::Base(base)) => numeric(base)?,
            TypeOwned::NumericAny(other) => {
                bail!("the number type {other:?} has no spelling in a trait")
            }
            TypeOwned::Flag => bail!("a presence flag outside of a struct"),
            TypeOwned::String => "&'i str".to_owned(),
            TypeOwned::RawUnsized => "RawUnsized<'i>".to_owned(),
            TypeOwned::Vec(item) => format!("RefVec<'i, {}>", self.ty(item, scope)?),
            TypeOwned::Series(item) => format!("Series<'i, {}>", self.ty(item, scope)?),
            TypeOwned::Box(item) => format!("RefBox<'i, {}>", self.ty(item, scope)?),
            TypeOwned::Option { some_ty } => format!("Option<{}>", self.ty(some_ty, scope)?),
            TypeOwned::Result { ok_ty, err_ty } => {
                format!(
                    "Result<{}, {}>",
                    self.ty(ok_ty, scope)?,
                    self.ty(err_ty, scope)?
                )
            }
            TypeOwned::Array { len, ty } => {
                format!("[{}; {}]", self.ty(ty, scope)?, length(len, scope)?)
            }
            TypeOwned::MaxLen { max_len, ty } => {
                format!(
                    "MaxLen<{}, {}>",
                    self.ty(ty, scope)?,
                    length(max_len, scope)?
                )
            }
            TypeOwned::Tuple(types) => {
                let types = types
                    .iter()
                    .map(|ty| self.ty(ty, scope))
                    .collect::<Result<Vec<_>>>()?;
                match types.as_slice() {
                    [one] => format!("({one},)"),
                    types => format!("({})", types.join(", ")),
                }
            }
            TypeOwned::Range(base) => {
                format!("{}<{}>", names::path("core::ops::Range"), numeric(base)?)
            }
            TypeOwned::RangeInclusive(base) => {
                format!(
                    "{}<{}>",
                    names::path("core::ops::RangeInclusive"),
                    numeric(base)?
                )
            }
            TypeOwned::EnumSet(item) => {
                self.needs.enumset = true;
                let set = names::path("ww_api::shrink_wrap::enum_set::EnumSet");
                format!("{set}<{}>", self.ty(item, scope)?)
            }
            TypeOwned::Param(idx) => param(scope, idx.0)?,
            TypeOwned::OutOfLine { type_idx } => {
                let def = self.definition(type_idx.0)?;
                self.named(&def, &[], scope)?
            }
            TypeOwned::Instance { type_idx, args } => {
                let def = self.definition(type_idx.0)?;
                self.named(&def, args, scope)?
            }
            TypeOwned::Struct(_) | TypeOwned::Enum(_) => {
                let def = Def::of(ty).context("a struct or an enum")?;
                if def.crate_idx() == self.root && def.ident() != "Infallible" {
                    bail!(
                        "the definition of {} is not in the model's list of types",
                        def.ident()
                    );
                }
                self.named(&def, &[], scope)?
            }
        })
    }

    fn named(
        &mut self,
        def: &Def<'b>,
        args: &'b [GenericArgOwned],
        scope: &'b [GenericParamOwned],
    ) -> Result<String> {
        let path = self.def_path(def)?;
        self.unit_features(def);
        let mut rendered = vec![];
        for arg in args {
            rendered.push(match arg {
                GenericArgOwned::Type(ty) => self.ty(ty, scope)?,
                GenericArgOwned::Const(value) => const_arg(value)?,
                GenericArgOwned::ConstParam(idx) => param(scope, idx.0)?,
            });
        }
        if let Some(alias) = self.fixed_alias(&path, args) {
            rendered.drain(..2);
            leave_out_default(&mut rendered, &names::path("ww_si::Unbounded"));
            return Ok(format!(
                "{}<{}>",
                names::path(&format!("ww_si::{alias}")),
                rendered.join(", ")
            ));
        }
        match path.as_str() {
            "ww_si::Fixed" | "ww_si::Index" | "ww_si::IndexFrom1" | "ww_si::Quantity" => {
                leave_out_default(&mut rendered, &names::path("ww_si::Unbounded"));
            }
            "ww_si::Timed" => leave_out_default(&mut rendered, &device_time()),
            "ww_api::ww_error::CommonError" => {
                leave_out_default(&mut rendered, &names::path("core::convert::Infallible"));
            }
            _ => {}
        }
        if def.is_lifetime(self.bundle)? {
            rendered.insert(0, "'i".to_owned());
        }
        let path = names::path(&path);
        Ok(if rendered.is_empty() {
            path
        } else {
            format!("{path}<{}>", rendered.join(", "))
        })
    }

    /// `Millis` for a `Fixed<Second, Milli, ..>` whose bounds the alias can take.
    fn fixed_alias(&self, path: &str, args: &'b [GenericArgOwned]) -> Option<&'static str> {
        let [unit, scale, _, bounds] = args else {
            return None;
        };
        if path != "ww_si::Fixed" {
            return None;
        }
        let (unit, scale) = (self.exact_name(unit)?, self.exact_name(scale)?);
        let is_unbounded = self.exact_name(bounds).as_deref() == Some("Unbounded");
        FIXED_ALIASES
            .iter()
            .find(|(u, p, _, bounded)| *u == unit && *p == scale && (*bounded || is_unbounded))
            .map(|(_, _, alias, _)| *alias)
    }

    /// `units::Second` for an argument that is this type of exact_units, without arguments of its own.
    fn exact_name(&self, arg: &GenericArgOwned) -> Option<String> {
        let GenericArgOwned::Type(TypeOwned::OutOfLine { type_idx }) = arg else {
            return None;
        };
        let def = self.definition(type_idx.0).ok()?;
        let krate = self.bundle.crate_name(def.crate_idx()).ok()?;
        (krate == "exact_units").then(|| def.qualified())
    }

    /// The type of an array's index, as the one segment that brackets take.
    pub fn index_ty(&mut self, type_idx: u32) -> Result<String> {
        let bundle = self.bundle;
        let ty = match bundle.types.get(type_idx as usize) {
            Some(TypeLocationOwned::InLine {
                ty: TypeOwned::Struct(_) | TypeOwned::Enum(_),
                ..
            })
            | Some(TypeLocationOwned::SkippedFullVersion { .. }) => {
                let def = self.definition(type_idx)?;
                self.named(&def, &[], &[])?
            }
            Some(TypeLocationOwned::InLine { ty, .. }) => self.ty(ty, &[])?,
            None => bail!("the model has no type {type_idx}"),
        };
        // the first mark is the type itself, its arguments are ordinary paths
        let end = ty.find('\u{2}').map(|end| ty.split_at(end + 1));
        Ok(match end {
            Some((first, rest)) => {
                let path = first.trim_start_matches('\u{1}').trim_end_matches('\u{2}');
                format!("{}{rest}", names::segment(path))
            }
            None => ty,
        })
    }

    /// The definition of an own struct without a marker.
    pub fn item_struct(&mut self, def: &'b ItemStructOwned) -> Result<String> {
        let name = own_name(&def.ident)?;
        let is_lifetime = def.is_lifetime(self.bundle)?;
        let mut directives = derive_args(is_lifetime, matches!(def.fields, FieldsOwned::Unit));
        if def.is_transparent() {
            directives.push("transparent".to_owned());
        } else {
            directives.extend(size_directive(def.size).map(str::to_owned));
            if def.sparse {
                directives.push("sparse".to_owned());
            }
        }
        let phantoms: Vec<&str> = unused_params(&def.generics, [&def.fields]).collect();
        let generics = self.generics(&def.generics, is_lifetime, &def.ident)?;
        let body = match &def.fields {
            FieldsOwned::Named(fields) => {
                let mut body = self.fields(fields, &def.generics, "pub ", &def.ident)?;
                for param in phantoms {
                    body.push_str(&format!(
                        "_{}: core::marker::PhantomData<{param}>,\n",
                        param.to_lowercase()
                    ));
                }
                format!(" {{\n{body}}}")
            }
            FieldsOwned::Unnamed(fields) => {
                let mut body = self.fields(fields, &def.generics, "pub ", &def.ident)?;
                for param in phantoms {
                    body.push_str(&format!("core::marker::PhantomData<{param}>,\n"));
                }
                format!("(\n{body});")
            }
            FieldsOwned::Unit if phantoms.is_empty() => ";".to_owned(),
            FieldsOwned::Unit => bail!("the struct {name} has parameters and no fields"),
        };
        Ok(format!(
            "{}#[derive_shrink_wrap({})]\npub struct {name}{generics}{body}\n",
            names::docs(&def.docs),
            directives.join(", "),
        ))
    }

    /// The definition of an own enum.
    pub fn item_enum(&mut self, type_idx: u32, def: &'b ItemEnumOwned) -> Result<String> {
        let name = own_name(&def.ident)?;
        if self.set_only.contains(&type_idx) {
            return self.set_enum(&name, def);
        }
        let is_lifetime = def.is_lifetime(self.bundle)?;
        let is_plain = def
            .variants
            .iter()
            .all(|v| matches!(v.fields, FieldsOwned::Unit));
        let mut directives = derive_args(is_lifetime, is_plain);
        directives.extend(size_directive(def.size).map(str::to_owned));
        directives.push(format!("ww_repr = {}", repr(&def.repr)));
        let default_ident = has_future_version(def).then_some("Unknown");
        let mut last = String::new();
        match (&def.future_version, default_ident) {
            (Some(FutureVersionOwned::Off), Some(_)) => {
                directives.push("no_future_version".to_owned())
            }
            (Some(FutureVersionOwned::Variant { ident, bits: None }), Some(default)) => {
                if ident != default {
                    directives.push(format!("future_version = {}", names::ident(ident)?));
                }
            }
            (Some(FutureVersionOwned::Variant { ident, bits }), _) => {
                last = format!(
                    "#[future_version]\n{}(u{}),\n",
                    names::ident(ident)?,
                    bits.unwrap_or(32)
                );
            }
            (Some(FutureVersionOwned::Off), None) | (None, _) => {}
        }
        if unused_params(&def.generics, def.variants.iter().map(|v| &v.fields))
            .next()
            .is_some()
        {
            bail!("the enum {name} has a parameter that no variant uses");
        }
        let generics = self.generics(&def.generics, is_lifetime, &def.ident)?;
        let mut body = String::new();
        let mut next = Some(0);
        for variant in &def.variants {
            body.push_str(&self.variant(variant, &def.generics, next, &def.ident)?);
            next = variant.discriminant.0.checked_add(1);
        }
        Ok(format!(
            "{}#[derive_shrink_wrap({})]\npub enum {name}{generics} {{\n{body}{last}}}\n",
            names::docs(&def.docs),
            directives.join(", "),
        ))
    }

    /// An enum whose values are only bits of an `EnumSet`: `enumset` derives it, and its wire hash is written out.
    fn set_enum(&mut self, name: &str, def: &'b ItemEnumOwned) -> Result<String> {
        self.needs.enumset = true;
        let mut body = String::new();
        let mut hash = vec![];
        let mut next = Some(0);
        for variant in &def.variants {
            if !matches!(variant.fields, FieldsOwned::Unit) {
                bail!("the variant {name}::{} of a set has fields", variant.ident);
            }
            body.push_str(&self.variant(variant, &[], next, &def.ident)?);
            hash.push(format!("{}={}", variant.ident, variant.discriminant.0));
            next = variant.discriminant.0.checked_add(1);
        }
        Ok(format!(
            "{}#[derive(enumset::EnumSetType, Debug)]\npub enum {name} {{\n{body}}}\n\n\
             impl<L> wire_hash::WireHash<L> for {name} {{\n\
             const WIRE_HASH: Option<u64> = wire_hash::named({:?});\n}}\n",
            names::docs(&def.docs),
            hash.join(" "),
        ))
    }

    fn variant(
        &mut self,
        variant: &'b VariantOwned,
        scope: &'b [GenericParamOwned],
        next: Option<u32>,
        owner: &str,
    ) -> Result<String> {
        let mut out = names::docs(&variant.docs);
        if let Some(since) = variant.since {
            out.push_str(&format!("#[since = \"{since}\"]\n"));
        }
        out.push_str(&names::ident(&variant.ident)?);
        let owner = format!("{owner}::{}", variant.ident);
        match &variant.fields {
            FieldsOwned::Unit => {}
            FieldsOwned::Named(fields) => out.push_str(&format!(
                " {{\n{}}}",
                self.fields(fields, scope, "", &owner)?
            )),
            FieldsOwned::Unnamed(fields) => {
                out.push_str(&format!("(\n{})", self.fields(fields, scope, "", &owner)?))
            }
        }
        if next != Some(variant.discriminant.0) {
            out.push_str(&format!(" = {}", variant.discriminant.0));
        }
        out.push_str(",\n");
        Ok(out)
    }

    fn fields(
        &mut self,
        fields: &'b [FieldOwned],
        scope: &'b [GenericParamOwned],
        vis: &str,
        owner: &str,
    ) -> Result<String> {
        let mut out = String::new();
        for (i, field) in fields.iter().enumerate() {
            let name = field.ident.clone().unwrap_or_else(|| i.to_string());
            let at = || format!("the field {owner}.{name}");
            out.push_str(&names::docs(&field.docs));
            if let Some(since) = field.since {
                out.push_str(&format!("#[since = \"{since}\"]\n"));
            }
            if let Some(slot) = field.slot {
                out.push_str(&format!("#[slot = {}]\n", slot.0));
            }
            if field.series_opaque {
                out.push_str("#[series(opaque)]\n");
            }
            if field.default.is_some() {
                let zero = self.zero(&field.ty, 0).with_context(at)?;
                out.push_str(&format!("#[default = {zero}]\n"));
                self.note(format!(
                    "{owner}.{name} has a default, but the device doesn't say which: the source has {}",
                    zero.replace(['\u{1}', '\u{2}'], "")
                ));
            }
            let ident = field.ident.as_deref().map(names::ident).transpose()?;
            let ident = ident.map(|ident| format!("{ident}: ")).unwrap_or_default();
            if field.is_flag() {
                out.push_str(&format!("#[flag]\n{ident}bool,\n"));
            } else {
                out.push_str(&format!(
                    "{vis}{ident}{},\n",
                    self.ty(&field.ty, scope).with_context(at)?
                ));
            }
        }
        Ok(out)
    }

    /// An expression of type `ty` that stands for a default the model doesn't tell.
    fn zero(&mut self, ty: &'b TypeOwned, depth: usize) -> Result<String> {
        /// Structs in structs: a definition that contains itself has no literal.
        const DEPTH_MAX: usize = 8;
        let fallback = || "Default::default()".to_owned();
        Ok(match ty {
            TypeOwned::Bool | TypeOwned::Flag => "false".to_owned(),
            TypeOwned::Option { .. } => "None".to_owned(),
            TypeOwned::String => "\"\"".to_owned(),
            TypeOwned::NumericAny(NumericAnyTypeOwned::Base(base)) => match base {
                NumericBaseType::F32 | NumericBaseType::F64 => "0.0".to_owned(),
                NumericBaseType::U8
                | NumericBaseType::U16
                | NumericBaseType::U32
                | NumericBaseType::U64
                | NumericBaseType::U128
                | NumericBaseType::I8
                | NumericBaseType::I16
                | NumericBaseType::I32
                | NumericBaseType::I64
                | NumericBaseType::I128 => "0".to_owned(),
                NumericBaseType::UNib32 => "UNib32(0)".to_owned(),
                _ => fallback(),
            },
            TypeOwned::Tuple(types) if depth < DEPTH_MAX => {
                let zeros = types
                    .iter()
                    .map(|ty| self.zero(ty, depth + 1))
                    .collect::<Result<Vec<_>>>()?;
                format!("({},)", zeros.join(", "))
            }
            TypeOwned::OutOfLine { type_idx } if depth < DEPTH_MAX => {
                let def = self.definition(type_idx.0)?;
                if def.crate_idx() != self.root {
                    return Ok(fallback());
                }
                let path = names::path(&self.def_path(&def)?);
                match def {
                    Def::Enum(def) => {
                        let first = def
                            .variants
                            .iter()
                            .find(|v| matches!(v.fields, FieldsOwned::Unit));
                        match first {
                            Some(variant) => format!("{path}::{}", names::ident(&variant.ident)?),
                            None => fallback(),
                        }
                    }
                    Def::Struct(def) => match &def.fields {
                        FieldsOwned::Unit => path,
                        FieldsOwned::Named(fields) => {
                            let mut zeros = vec![];
                            for field in fields.iter().filter(|f| !f.is_flag()) {
                                let ident =
                                    names::ident(field.ident.as_deref().unwrap_or_default())?;
                                zeros
                                    .push(format!("{ident}: {}", self.zero(&field.ty, depth + 1)?));
                            }
                            format!("{path} {{ {} }}", zeros.join(", "))
                        }
                        FieldsOwned::Unnamed(fields) => {
                            let zeros = fields
                                .iter()
                                .map(|f| self.zero(&f.ty, depth + 1))
                                .collect::<Result<Vec<_>>>()?;
                            format!("{path}({})", zeros.join(", "))
                        }
                    },
                }
            }
            TypeOwned::Instance { type_idx, args } => self
                .quantity_zero(ty, type_idx.0, args)?
                .unwrap_or_else(fallback),
            _ => fallback(),
        })
    }

    /// `<Fixed<..>>::bounded(5)`: the value nearest to zero of a type of exact_units that has no `Default`, because its
    /// bounds may leave out zero. `None` for a type that has one. The type is written whole: `bounded` is a function
    /// of each number type, so `Fixed::bounded` alone names none of them.
    fn quantity_zero(
        &mut self,
        ty: &'b TypeOwned,
        type_idx: u32,
        args: &'b [GenericArgOwned],
    ) -> Result<Option<String>> {
        let def = self.definition(type_idx)?;
        if self.bundle.crate_name(def.crate_idx())? != "exact_units" {
            return Ok(None);
        }
        let zero = match (def.ident(), args) {
            ("Fixed", [_, _, GenericArgOwned::Type(number), bounds]) => {
                let Some(value) = self.nearest(number, bounds, 0)? else {
                    return Ok(None);
                };
                format!("<{}>::bounded({value})", self.ty(ty, &[])?)
            }
            ("IndexFrom1", [_, GenericArgOwned::Type(number), bounds]) => {
                let value = match self.nearest(number, bounds, 1)? {
                    Some(value) => value,
                    None => number_literal(number, 1)?,
                };
                format!("<{}>::bounded({value})", self.ty(ty, &[])?)
            }
            ("Index", [_, GenericArgOwned::Type(number), bounds]) => {
                let Some(value) = self.nearest(number, bounds, 0)? else {
                    return Ok(None);
                };
                let GenericArgOwned::Type(bounds) = bounds else {
                    bail!("the bounds of an index are not a type");
                };
                let fixed = names::path("ww_si::Fixed");
                let (number, bounds) = (self.ty(number, &[])?, self.ty(bounds, &[])?);
                format!(
                    "<{}>::at({fixed}::<_, _, {number}, {bounds}>::bounded({value}))",
                    self.ty(ty, &[])?
                )
            }
            ("Point", [_, GenericArgOwned::Type(coord)]) => {
                let TypeOwned::Instance { type_idx, args } = coord else {
                    return Ok(None);
                };
                let Some(value) = self.quantity_zero(coord, type_idx.0, args)? else {
                    return Ok(None);
                };
                format!("<{}>::new({value})", self.ty(ty, &[])?)
            }
            _ => return Ok(None),
        };
        Ok(Some(zero))
    }

    /// The value of type `number` within `bounds` that is nearest to `wanted`, `None` for bounds without limits.
    fn nearest(
        &mut self,
        number: &TypeOwned,
        bounds: &'b GenericArgOwned,
        wanted: i128,
    ) -> Result<Option<String>> {
        let (type_idx, args) = match bounds {
            GenericArgOwned::Type(TypeOwned::OutOfLine { type_idx }) => (type_idx.0, &[][..]),
            GenericArgOwned::Type(TypeOwned::Instance { type_idx, args }) => {
                (type_idx.0, args.as_slice())
            }
            _ => bail!("its default is unknown, and so is a value within its bounds"),
        };
        let def = self.definition(type_idx)?;
        let is_exact = self.bundle.crate_name(def.crate_idx())? == "exact_units";
        let limits: Vec<_> = args.iter().map(limit).collect();
        match (def.ident(), limits.as_slice()) {
            ("Unbounded" | "Wrapping" | "Saturating" | "MaybeNan", []) if is_exact => Ok(None),
            ("Finite", []) if is_exact => Ok(Some("0.0".to_owned())),
            ("Range" | "RangeU64", [Some(min), Some(max)]) if is_exact && min <= max => {
                let value = wanted.clamp(*min, *max);
                if value == 0 && wanted != 0 {
                    bail!("its default is unknown, and its bounds leave only 0, which it can't be");
                }
                number_literal(number, value).map(Some)
            }
            ("RangeDec", [Some(min), Some(max), Some(exp)]) if is_exact && min <= max => {
                float_within(number, [*min, *max, *exp]).map(Some)
            }
            _ => bail!(
                "its default is unknown, and its bounds {} name no value to stand for it",
                def.qualified()
            ),
        }
    }

    fn generics(
        &mut self,
        params: &'b [GenericParamOwned],
        is_lifetime: bool,
        owner: &str,
    ) -> Result<String> {
        let mut out = vec![];
        if is_lifetime {
            out.push("'i".to_owned());
        }
        for param in params {
            let ident = names::ident(&param.ident)?;
            out.push(match &param.kind {
                GenericParamKindOwned::Type => ident,
                // the model has a `usize` as a `u64`; only a `usize` can be the length of an array
                GenericParamKindOwned::Const {
                    ty: TypeOwned::NumericAny(NumericAnyTypeOwned::Base(NumericBaseType::U64)),
                } => format!("const {ident}: usize"),
                GenericParamKindOwned::Const { ty } => {
                    format!(
                        "const {ident}: {}",
                        self.ty(ty, &[])
                            .with_context(|| format!("a parameter of {owner}"))?
                    )
                }
            });
        }
        Ok(if out.is_empty() {
            String::new()
        } else {
            format!("<{}>", out.join(", "))
        })
    }

    /// The features of `ww_si` that a unit of exact_units is behind.
    fn unit_features(&mut self, def: &Def<'b>) {
        let Def::Struct(item) = def else {
            return;
        };
        let modules = def.modules();
        if modules.first().is_some_and(|m| m == "systems") {
            self.needs.ww_si_features.insert("systems");
        }
        let is_exact = self
            .bundle
            .crate_name(item.crate_idx.0)
            .is_ok_and(|name| name == "exact_units");
        let Some(unit) = item
            .marker()
            .and_then(|marker| marker.unit_def())
            .filter(|_| is_exact)
        else {
            return;
        };
        let units = ww_si::exact_units::units::ALL;
        let is_common = units
            .iter()
            .any(|expr| matches!(expr, UnitExpr::Named(named) if named.id.name == unit.id.name));
        if !is_common && modules.first().is_some_and(|m| m == "units") {
            // which of the two has it isn't in the model: both only add names
            self.needs.ww_si_features.extend(["customary", "nuclear"]);
        }
    }
}

/// `1.2.3` of a crate, with its pre-release name.
pub(super) fn version(krate: &wire_weaver_client::ww_version::FullVersionOwned) -> String {
    let v = &krate.version;
    let pre = v
        .pre
        .as_deref()
        .map(|pre| format!("-{pre}"))
        .unwrap_or_default();
    format!("{}.{}.{}{pre}", v.major.0, v.minor.0, v.patch.0)
}

/// `Point<DeviceBoot, Micros<u32>>`, the time a `Timed` has when none is written.
pub(super) fn device_time() -> String {
    format!(
        "{}<{}, {}<u32>>",
        names::path("ww_si::Point"),
        names::path("ww_si::origins::DeviceBoot"),
        names::path("ww_si::Micros"),
    )
}

fn leave_out_default(args: &mut Vec<String>, default: &str) {
    if args.last().is_some_and(|last| last == default) {
        args.pop();
    }
}

/// The name of an own definition, refused when the source can't tell it from a type of the wire format.
pub(super) fn own_name(ident: &str) -> Result<String> {
    if names::is_wire_name(ident) {
        bail!("the API has a type named `{ident}`, which a trait takes for the wire format's own");
    }
    names::ident(ident)
}

/// Whether the type at `path` is an alias of `Fixed` that [Printer::ty] writes.
pub(super) fn is_fixed_alias(path: &str) -> bool {
    path.strip_prefix("ww_si::")
        .is_some_and(|name| FIXED_ALIASES.iter().any(|(_, _, alias, _)| *alias == name))
}

/// The number of a const argument.
fn limit(arg: &GenericArgOwned) -> Option<i128> {
    match arg {
        GenericArgOwned::Const(ValueOwned::Numeric(value)) => value.to_i128(),
        _ => None,
    }
}

/// `value` as an expression of the integer type `ty`.
fn number_literal(ty: &TypeOwned, value: i128) -> Result<String> {
    use NumericBaseType::{
        I8, I16, I32, I64, Nibble, U8, U16, U32, U64, UB, UNib32, UVlq32, UVlq64,
    };
    let TypeOwned::NumericAny(NumericAnyTypeOwned::Base(base)) = ty else {
        bail!("its default is unknown, and its number has no type of its own");
    };
    Ok(match base {
        U8 | U16 | U32 | U64 | I8 | I16 | I32 | I64 => value.to_string(),
        UNib32 | UVlq32 | UVlq64 => format!("{}({value})", numeric(base)?),
        Nibble | UB(_) => format!("{}::new({value}).unwrap()", numeric(base)?),
        _ => bail!(
            "its default is unknown, and {} has no value to stand for it",
            numeric(base)?
        ),
    })
}

/// A float within `min · 10^exp ..= max · 10^exp`: zero, else the middle. An end is no choice, as the float nearest to
/// it can be just outside.
fn float_within(ty: &TypeOwned, [min, max, exp]: [i128; 3]) -> Result<String> {
    if min <= 0 && 0 <= max {
        return Ok("0.0".to_owned());
    }
    // the ends are `i64`s, whose sums and shifts below stay within an `i128`
    let is_i64 = |end: i128| i64::try_from(end).is_ok();
    let TypeOwned::NumericAny(NumericAnyTypeOwned::Base(base)) = ty else {
        bail!("its default is unknown, and its number has no type of its own");
    };
    let fraction_bits = match base {
        NumericBaseType::F32 => f32::MANTISSA_DIGITS - 1,
        NumericBaseType::F64 => f64::MANTISSA_DIGITS - 1,
        _ => bail!("its default is unknown, and its decimal bounds are not of a float"),
    };
    // half the range is then more than the distance from the middle to the nearest float
    let is_wide = [min, max, exp].into_iter().all(is_i64)
        && ((max - min) << (fraction_bits - 1)) >= min.abs().max(max.abs());
    if is_wide {
        // in tenths of a step the middle is a whole number
        let middle = format!("{}e{}", (min + max) * 5, exp - 1);
        let text = match base {
            NumericBaseType::F32 => Some(middle.parse::<f32>()?)
                .filter(|middle| middle.is_normal())
                .map(|middle| format!("{middle:?}")),
            _ => Some(middle.parse::<f64>()?)
                .filter(|middle| middle.is_normal())
                .map(|middle| format!("{middle:?}")),
        };
        if let Some(text) = text {
            return Ok(text);
        }
    }
    bail!(
        "its default is unknown, and its bounds {min}e{exp}..={max}e{exp} are too narrow to name a float in them"
    )
}

fn numeric(base: &NumericBaseType) -> Result<String> {
    Ok(match base {
        NumericBaseType::Nibble => "Nibble",
        NumericBaseType::U8 => "u8",
        NumericBaseType::U16 => "u16",
        NumericBaseType::U32 => "u32",
        NumericBaseType::U64 => "u64",
        NumericBaseType::U128 => "u128",
        NumericBaseType::I8 => "i8",
        NumericBaseType::I16 => "i16",
        NumericBaseType::I32 => "i32",
        NumericBaseType::I64 => "i64",
        NumericBaseType::I128 => "i128",
        NumericBaseType::F32 => "f32",
        NumericBaseType::F64 => "f64",
        NumericBaseType::UNib32 => "UNib32",
        NumericBaseType::INib32 => "INib32",
        NumericBaseType::UVlq32 => "UVlq32",
        NumericBaseType::UVlq64 => "UVlq64",
        NumericBaseType::UN => "UN",
        NumericBaseType::IN => "IN",
        NumericBaseType::UB(bits) => return Ok(format!("U{}", bits.0)),
        NumericBaseType::IB(bits) => return Ok(format!("I{}", bits.0)),
        other => bail!("the number type {other:?} has no Rust type that a trait can name"),
    }
    .to_owned())
}

fn param(scope: &[GenericParamOwned], idx: u32) -> Result<String> {
    let param = scope
        .get(idx as usize)
        .ok_or_else(|| anyhow!("parameter {idx} is not in scope"))?;
    names::ident(&param.ident)
}

fn length(len: &Length, scope: &[GenericParamOwned]) -> Result<String> {
    match len {
        Length::Fixed(len) => Ok(len.0.to_string()),
        Length::Param(idx) => param(scope, idx.0),
    }
}

fn const_arg(value: &ValueOwned) -> Result<String> {
    match value {
        ValueOwned::Bool(value) => Ok(value.to_string()),
        ValueOwned::Char(value) => Ok(format!("{value:?}")),
        ValueOwned::Numeric(number) => number
            .to_i128()
            .map(|n| n.to_string())
            .ok_or_else(|| anyhow!("{number:?} is not a const argument")),
        other => bail!("{other:?} is not a const argument"),
    }
}

fn derive_args(is_lifetime: bool, is_plain: bool) -> Vec<String> {
    let mut args = vec![];
    if !is_lifetime {
        args.push("borrowed".to_owned());
    }
    args.push("owned(feature = \"std\")".to_owned());
    args.push(
        if is_plain {
            "derive(Debug, Clone, Copy, PartialEq, Eq)"
        } else {
            "derive(Debug, Clone, PartialEq)"
        }
        .to_owned(),
    );
    args
}

fn size_directive(size: ElementSize) -> Option<&'static str> {
    match size {
        ElementSize::Unsized => None,
        ElementSize::UnsizedFinalStructure => Some("final_structure"),
        ElementSize::SelfDescribing => Some("self_describing"),
        ElementSize::Sized { .. } => Some("sized"),
    }
}

fn repr(repr: &Repr) -> String {
    match repr {
        Repr::Nibble => "nib".to_owned(),
        Repr::BitAligned(bits) => format!("u{bits}"),
        Repr::UNib32 => "unib32".to_owned(),
        Repr::ByteAlignedU8 => "u8".to_owned(),
        Repr::ByteAlignedU16 => "u16".to_owned(),
        Repr::ByteAlignedU32 => "u32".to_owned(),
    }
}

/// Whether an enum without a word on it gets a variant for the values of later versions: an evolvable one with a free
/// discriminant.
fn has_future_version(def: &ItemEnumOwned) -> bool {
    let max = match def.repr {
        Repr::Nibble => 15,
        Repr::BitAligned(bits) => 1u32
            .checked_shl(u32::from(bits))
            .map_or(u32::MAX, |n| n - 1),
        Repr::ByteAlignedU8 => u32::from(u8::MAX),
        Repr::ByteAlignedU16 => u32::from(u16::MAX),
        Repr::UNib32 | Repr::ByteAlignedU32 => u32::MAX,
    };
    let used: HashSet<u32> = def.variants.iter().map(|v| v.discriminant.0).collect();
    let is_full = u64::try_from(used.len()).is_ok_and(|used| used > u64::from(max));
    def.size == ElementSize::Unsized && !is_full
}

/// Type parameters that none of `fields` names: the source holds them in a `PhantomData`, which the model leaves out.
fn unused_params<'a>(
    params: &'a [GenericParamOwned],
    fields: impl IntoIterator<Item = &'a FieldsOwned>,
) -> impl Iterator<Item = &'a str> {
    let mut used = HashSet::new();
    for fields in fields {
        if let FieldsOwned::Named(fields) | FieldsOwned::Unnamed(fields) = fields {
            for field in fields {
                used_params(&field.ty, &mut used);
            }
        }
    }
    (0u32..)
        .zip(params)
        .filter(move |(idx, param)| {
            matches!(param.kind, GenericParamKindOwned::Type) && !used.contains(idx)
        })
        .map(|(_, param)| param.ident.as_str())
}

fn used_params(ty: &TypeOwned, used: &mut HashSet<u32>) {
    match ty {
        TypeOwned::Param(idx) => {
            used.insert(idx.0);
        }
        TypeOwned::Vec(ty)
        | TypeOwned::Series(ty)
        | TypeOwned::Box(ty)
        | TypeOwned::EnumSet(ty)
        | TypeOwned::Option { some_ty: ty }
        | TypeOwned::Array { ty, .. }
        | TypeOwned::MaxLen { ty, .. } => used_params(ty, used),
        TypeOwned::Result { ok_ty, err_ty } => {
            used_params(ok_ty, used);
            used_params(err_ty, used);
        }
        TypeOwned::Tuple(types) => types.iter().for_each(|ty| used_params(ty, used)),
        TypeOwned::Instance { args, .. } => {
            for arg in args {
                if let GenericArgOwned::Type(ty) = arg {
                    used_params(ty, used);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_float_is_within_its_bounds_or_refused() {
        let float = |base| TypeOwned::NumericAny(NumericAnyTypeOwned::Base(base));
        let (single, double) = (float(NumericBaseType::F32), float(NumericBaseType::F64));
        assert_eq!(float_within(&single, [-5, 25, -1]).unwrap(), "0.0");
        assert_eq!(float_within(&single, [50, 225, -2]).unwrap(), "1.375");
        assert_eq!(float_within(&double, [-3, -1, 2]).unwrap(), "-200.0");
        // the float nearest to 0.1 is above it
        assert!(float_within(&double, [1, 1, -1]).is_err());
        // steps of 1 that an f32 can't tell apart there
        let steps = [1_000_000_000, 1_000_000_001, 0];
        assert!(float_within(&single, steps).is_err());
        assert_eq!(float_within(&double, steps).unwrap(), "1000000000.5");
        assert!(float_within(&single, [1, 2, 99]).is_err());
        assert!(float_within(&double, [i128::MAX - 1, i128::MAX, 0]).is_err());
    }
}
