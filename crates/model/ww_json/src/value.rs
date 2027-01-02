//! The value codec: [ValueOwned] <-> [serde_json::Value], guided by the type from the API model. The same walk
//! writes and reads TOML ([crate::toml]); the table below is the JSON form.
//!
//! | WireWeaver                       | JSON                                                                         |
//! |----------------------------------|------------------------------------------------------------------------------|
//! | `bool`                           | `true`, `false`                                                              |
//! | integers, `UNib32`, `u4`, `nib`  | number; beyond ±2⁵³ (and every `u128`/`i128` that large) a decimal string    |
//! | `f32`, `f64`                     | number; `"NaN"`, `"inf"`, `"-inf"` as strings                                |
//! | `String`                         | string                                                                       |
//! | `Vec<u8>`, `[u8; N]`             | lowercase hex string (a list of numbers accepted as input)                   |
//! | `RawUnsized` (undecoded bytes)   | lowercase hex string (a list of numbers accepted as input)                   |
//! | `Vec<T>`, `[T; N]`, `Series<T>`  | list                                                                         |
//! | tuple                            | list                                                                         |
//! | struct with named fields         | object, fields in the order of the definition                                |
//! | tuple struct                     | list, a single field one is its value                                        |
//! | unit struct                      | `null`                                                                       |
//! | enum unit variant                | `"Variant"`                                                                  |
//! | enum variant with fields         | `{"Variant": fields}`, fields as for a struct                                |
//! | enum variant of a newer version  | `"<unknown N>"` (read from a device, accepted back)                          |
//! | `Option<T>`                      | `null` or `T`                                                                |
//! | `Result<T, E>`                   | `{"Ok": T}` or `{"Err": E}`                                                  |
//! | `Range`, `RangeInclusive`        | `[start, end]`                                                               |
//! | `ww_si` quantity, `AnyQuantity`, `Fixed`, `Point`, `Coded` | text with the unit, `"5 ms"`; input also takes a quantity in any unit that converts exactly, or the stored number (not with [Codec::strict_units]) |
//! | `Index`, `IndexFrom1`, `Seq`     | the number; with its unit where `Of` names one, `"3 sample"` ([Codec::strict_units] requires it then) |
//!
//! Output is deterministic. Input is strict: an unknown field, a value of another kind and a number that does not
//! fit are errors naming the [JsonPath] of the failing value.

use crate::doc::{
    self, Doc, Form, Marker, float_text, hex, int_of, is_unit, numeric_doc, stored_text, u8s, unhex,
};
use crate::error::{ErrorKind, JsonError, JsonPath, Step};
use serde_json::Value as J;
use shrink_wrap::{INib32, Nibble, UNib32, UVlq32, UVlq64};
use ww_numeric::{NumericAnyTypeOwned, NumericBaseType as B, NumericValue as N};
use ww_quantity::{
    DynCount, DynQuantity, DynUnit, coded_of, count_of, fixed_of, is_any_quantity, is_quantity,
    parse_point_in, parse_quantity_in, point_of, stored_number, unit_of,
};
use ww_self::{
    ApiBundleOwned, ArgumentOwned, FieldOwned, FieldsOwned, FieldsValueOwned, ItemEnumOwned,
    MAX_DECODE_DEPTH, TypeOwned, ValueOwned, VariantOwned,
};

type Result<T> = std::result::Result<T, JsonError>;

/// The codec for the types of one API bundle (a [prepared](ww_self::generics::prepare) one).
///
/// ```
/// # use ww_json::Codec;
/// # fn f(bundle: &ww_self::ApiBundleOwned, ty: &ww_self::TypeOwned) {
/// let codec = Codec::new(bundle).root("args");
/// let value = codec.from_json(&serde_json::json!({"timeout": "5 ms"}), ty);
/// # }
/// ```
#[derive(Clone, Copy)]
pub struct Codec<'a> {
    bundle: &'a ApiBundleOwned,
    root: &'a str,
    raw: bool,
    scaled: bool,
    clock: bool,
    strict_units: bool,
}

impl<'a> Codec<'a> {
    /// A codec for `bundle`, errors rooted at `value`.
    pub fn new(bundle: &'a ApiBundleOwned) -> Self {
        Codec {
            bundle,
            root: "value",
            raw: false,
            scaled: false,
            clock: false,
            strict_units: false,
        }
    }

    /// The structural form: quantities, `Fixed`, `Point`, `Index`, `Seq` and the like as the structs they are on the
    /// wire (`{"value": 5000}`, `{"prefix": "Milli", "value": {"U32": 3300}}`), byte lists as lists of numbers.
    /// What the conformance corpus is written in, so every consumer reads the same values (TEST-23).
    pub fn raw(mut self) -> Self {
        self.raw = true;
        self
    }

    /// Quantities of a `Fixed` or `Coded` type written in the largest prefix of their unit that keeps them exact
    /// (INT-19): `"12.345 s"` for 12 345 000 000 ns, not `"12345000000 ns"`. The prefix is a multiple of three or the
    /// type's own, never above the unit itself or the type's own prefix ([DynQuantity::scaled]). Input is unchanged:
    /// it takes any unit that converts exactly, so what this writes reads back into the same value. The schemas of a
    /// scaled codec ([Codec::type_schema]) say so.
    pub fn scaled(mut self) -> Self {
        self.scaled = true;
        self
    }

    /// Quantities of seconds written as clock text ([clock_text_of](crate::clock_text_of)): `"3:31:15.25"` for
    /// 12 675 250 000 ns, where a person or an agent reads a time. A quantity with no exact clock text (a float, a
    /// fraction below a nanosecond) and every other quantity is written as before, [scaled](Codec::scaled) if that is
    /// set. Input reads clock text with or without this, so what this writes reads back into the same value. The
    /// schemas of such a codec ([Codec::type_schema]) say so.
    pub fn clock(mut self) -> Self {
        self.clock = true;
        self
    }

    /// Quantities read only as text with their unit (INT-28): a plain number, `5` or `"5"`, is refused for a `Fixed`,
    /// `Coded`, `Point` or `Quantity<U>`, naming the unit expected (`5 s`), where the default codec reads it as the
    /// stored number or the number in the unit itself. A ratio has no symbol, so a plain number is the ratio itself
    /// (`0.5` is 50 %). Clock text is read as before. For files a person writes, such as settings, where `handshake =
    /// 5` must not silently mean 5 s or 5 ms. Output is unchanged, so what this codec writes reads back. The schemas
    /// of such a codec say so.
    pub fn strict_units(mut self) -> Self {
        self.strict_units = true;
        self
    }

    /// The name errors start their path with (`args`, `items`).
    pub fn root(mut self, root: &'a str) -> Self {
        self.root = root;
        self
    }

    /// `value` of type `ty` as JSON.
    pub fn to_json(&self, value: &ValueOwned, ty: &TypeOwned) -> Result<J> {
        self.encode_doc(value, ty, Form::Json, &self.path())
            .map(doc::to_json)
    }

    /// The JSON `json` as a value of type `ty`.
    pub fn from_json(&self, json: &J, ty: &TypeOwned) -> Result<ValueOwned> {
        self.decode_doc(&doc::from_json(json), ty, Form::Json, &self.path())
    }

    /// The arguments of a method or stream function as one JSON object, by name, in the order of the definition
    /// (a `#[flatten]` argument's fields in its place).
    pub fn args_to_json(&self, values: &[ValueOwned], args: &[ArgumentOwned]) -> Result<J> {
        let mut ser = self.ser(Form::Json);
        let fields = ser.fields_of(args)?;
        if values.len() > fields.len() {
            return Err(JsonError::new(
                &ser.path,
                ErrorKind::Length {
                    expected: format!("at most {} arguments", fields.len()),
                    got: values.len(),
                },
            ));
        }
        let mut members = Vec::with_capacity(values.len());
        for (field, value) in fields.iter().zip(values) {
            let name = field.ident.clone().unwrap_or_default();
            ser.path.push(Step::Field(name.clone()));
            members.push((name, ser.value(value, &field.ty, 1)?));
            ser.path.pop();
        }
        Ok(doc::to_json(Doc::Map(members)))
    }

    /// The JSON object `json` of arguments as their values, in the order of the definition. An argument with a
    /// default (an `Option`, `Vec` or `String` one at the end, or one with `#[default]`) may be left out; an
    /// `Option` one in the middle is `None` when left out.
    pub fn args_from_json(&self, json: &J, args: &[ArgumentOwned]) -> Result<Vec<ValueOwned>> {
        let mut de = self.de(Form::Json);
        let fields = de.fields_of(args)?;
        let doc = doc::from_json(json);
        let Doc::Map(members) = &doc else {
            return Err(de.wrong(&doc, "an object of arguments"));
        };
        let names: Vec<String> = fields.iter().filter_map(|f| f.ident.clone()).collect();
        de.check_names(members, &names)?;
        de.named_values(members, &fields, true, 1)
    }

    fn ser(&self, form: Form) -> Ser<'a> {
        Ser {
            bundle: self.bundle,
            path: self.path(),
            raw: self.raw,
            scaled: self.scaled,
            clock: self.clock,
            form,
        }
    }

    fn de(&self, form: Form) -> De<'a> {
        De {
            bundle: self.bundle,
            path: self.path(),
            raw: self.raw,
            strict_units: self.strict_units,
            form,
        }
    }

    /// `value` of type `ty` as a document of `form`, errors at `path`.
    pub(crate) fn encode_doc(
        &self,
        value: &ValueOwned,
        ty: &TypeOwned,
        form: Form,
        path: &JsonPath,
    ) -> Result<Doc> {
        let mut ser = self.ser(form);
        ser.path = path.clone();
        ser.value(value, ty, 0)
    }

    /// The document `doc` of `form` as a value of type `ty`, errors at `path`.
    pub(crate) fn decode_doc(
        &self,
        doc: &Doc,
        ty: &TypeOwned,
        form: Form,
        path: &JsonPath,
    ) -> Result<ValueOwned> {
        let mut de = self.de(form);
        de.path = path.clone();
        de.value(doc, ty, 0)
    }

    /// `base` of type `ty` with what `doc` holds set on it: a struct takes the members `doc` names, each onto its
    /// field of `base`, and keeps the rest; any other type is replaced by `doc`.
    pub(crate) fn onto_doc(
        &self,
        base: &ValueOwned,
        doc: &Doc,
        ty: &TypeOwned,
        form: Form,
    ) -> Result<ValueOwned> {
        self.de(form).onto(base, doc, ty, 0)
    }

    /// The bundle the types come from.
    pub(crate) fn bundle(&self) -> &'a ApiBundleOwned {
        self.bundle
    }

    /// Whether quantities are written as the structs they are on the wire.
    pub(crate) fn is_raw(&self) -> bool {
        self.raw
    }

    /// Whether quantities are written in the largest prefix that keeps them exact.
    pub(crate) fn is_scaled(&self) -> bool {
        self.scaled
    }

    /// Whether quantities of seconds are written as clock text.
    pub(crate) fn is_clock(&self) -> bool {
        self.clock
    }

    /// Whether quantities are read only as text with their unit.
    pub(crate) fn is_strict_units(&self) -> bool {
        self.strict_units
    }

    /// The path errors start with.
    pub(crate) fn path(&self) -> JsonPath {
        JsonPath::new(self.root)
    }
}

/// [Codec::to_json] with the root `value`.
pub fn to_json(value: &ValueOwned, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Result<J> {
    Codec::new(bundle).to_json(value, ty)
}

/// [Codec::from_json] with the root `value`.
pub fn from_json(json: &J, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Result<ValueOwned> {
    Codec::new(bundle).from_json(json, ty)
}

/// [Codec::args_to_json] with the root `args`.
pub fn args_to_json(
    values: &[ValueOwned],
    args: &[ArgumentOwned],
    bundle: &ApiBundleOwned,
) -> Result<J> {
    Codec::new(bundle).root("args").args_to_json(values, args)
}

/// [Codec::args_from_json] with the root `args`.
pub fn args_from_json(
    json: &J,
    args: &[ArgumentOwned],
    bundle: &ApiBundleOwned,
) -> Result<Vec<ValueOwned>> {
    Codec::new(bundle).root("args").args_from_json(json, args)
}

fn type_name(ty: &TypeOwned, bundle: &ApiBundleOwned) -> String {
    ty.human_name(false, bundle)
        .unwrap_or_else(|_| format!("{ty:?}"))
}

fn numeric_base(any: &NumericAnyTypeOwned) -> &B {
    match any {
        NumericAnyTypeOwned::Base(base)
        | NumericAnyTypeOwned::SubType { base, .. }
        | NumericAnyTypeOwned::ShiftScale { base, .. } => base,
    }
}

/// `u8`, `ub4`, `f32`.
pub(crate) fn base_name(base: &B) -> String {
    ww_self::expr::base_name(base)
}

/// Whether `ty` is exactly `u8`: a list of them is bytes.
pub(crate) fn is_u8(ty: &TypeOwned, bundle: &ApiBundleOwned) -> bool {
    matches!(
        ty.get_in_line(bundle),
        Ok(TypeOwned::NumericAny(NumericAnyTypeOwned::Base(B::U8)))
    )
}

/// What a quantity type is written as: the text of a quantity.
pub(crate) fn quantity_type(ty: &TypeOwned, bundle: &ApiBundleOwned) -> bool {
    is_quantity(ty, bundle) || coded_of(ty, bundle).is_some()
}

/// The fields of a definition that are values: the relocated presence flags are not.
pub(crate) fn value_fields(defs: &[FieldOwned]) -> impl Iterator<Item = &FieldOwned> {
    defs.iter().filter(|d| !d.is_flag())
}

fn field_names(defs: &[FieldOwned]) -> Vec<String> {
    value_fields(defs).filter_map(|d| d.ident.clone()).collect()
}

// ------------------------------------------------------------------------------------------------ value -> doc

struct Ser<'a> {
    bundle: &'a ApiBundleOwned,
    path: JsonPath,
    raw: bool,
    scaled: bool,
    clock: bool,
    form: Form,
}

impl Ser<'_> {
    fn err(&self, kind: ErrorKind) -> JsonError {
        JsonError::new(&self.path, kind)
    }

    fn mismatch(&self, value: &ValueOwned, ty: &TypeOwned) -> JsonError {
        self.err(ErrorKind::Mismatch(format!(
            "{value:?} is no {}",
            type_name(ty, self.bundle)
        )))
    }

    fn fields_of(&self, args: &[ArgumentOwned]) -> Result<Vec<FieldOwned>> {
        ArgumentOwned::as_fields(args, self.bundle)
            .map_err(|e| self.err(ErrorKind::Model(format!("{e:#}"))))
    }

    fn value(&mut self, value: &ValueOwned, ty: &TypeOwned, depth: usize) -> Result<Doc> {
        if depth >= MAX_DECODE_DEPTH {
            return Err(self.err(ErrorKind::TooDeep(MAX_DECODE_DEPTH)));
        }
        let bundle = self.bundle;
        let ty = ty
            .get_in_line(bundle)
            .map_err(|e| self.err(ErrorKind::Model(format!("{e:#}"))))?;
        if !self.raw && quantity_type(ty, bundle) {
            if let Some(q) = DynQuantity::from_value(value, ty, bundle) {
                return Ok(quantity_doc(&q, self.scaled, self.clock));
            }
            return Err(self.err(ErrorKind::Quantity(format!(
                "{value:?} is no value of {}",
                type_name(ty, bundle)
            ))));
        }
        if !self.raw
            && let Some(count) = DynCount::from_value(value, ty, bundle)
        {
            let unsupported = || self.err(ErrorKind::Unsupported(format!("{count}")));
            let doc = numeric_doc(&count.value).ok_or_else(unsupported)?;
            return Ok(match count.of.named_symbol() {
                Some(symbol) => Doc::String(format!(
                    "{} {symbol}",
                    doc_number_text(&doc).ok_or_else(unsupported)?
                )),
                None => doc,
            });
        }
        match (value, ty) {
            (_, TypeOwned::MaxLen { ty: inner, .. }) | (_, TypeOwned::Box(inner)) => {
                self.value(value, inner, depth + 1)
            }
            (ValueOwned::Bool(b), TypeOwned::Bool) => Ok(Doc::Bool(*b)),
            (ValueOwned::Char(c), TypeOwned::Char) => Ok(Doc::String(c.to_string())),
            (ValueOwned::EnumSet(mask), TypeOwned::EnumSet(item)) => {
                let variants = ww_self::enum_set::enum_set_variants(item, bundle)
                    .map_err(|e| self.err(ErrorKind::Model(format!("{e:#}"))))?;
                let (names, unknown) = ww_self::enum_set::enum_set_names(&variants, *mask);
                // a newer writer's variants as the decoder names a newer enum variant
                let bits = ww_self::enum_set::unknown_bits(unknown);
                Ok(Doc::List(
                    names
                        .into_iter()
                        .map(|name| self.form.variant_name(name))
                        .chain(bits.map(ww_self::enum_set::unknown_bit_name))
                        .map(Doc::String)
                        .collect(),
                ))
            }
            (ValueOwned::Numeric(n), TypeOwned::NumericAny(_)) => numeric_doc(n)
                .ok_or_else(|| self.err(ErrorKind::Unsupported(format!("number {n:?}")))),
            (ValueOwned::String(s), TypeOwned::String) => Ok(Doc::String(s.clone())),
            (ValueOwned::Raw(bytes), TypeOwned::RawUnsized) => Ok(Doc::String(hex(bytes))),
            (ValueOwned::Vec(items), TypeOwned::Vec(inner) | TypeOwned::Series(inner))
            | (ValueOwned::Array(items), TypeOwned::Array { ty: inner, .. }) => {
                if !self.raw
                    && is_u8(inner, bundle)
                    && !matches!(ty, TypeOwned::Series(_))
                    && let Some(bytes) = u8s(items)
                {
                    return Ok(Doc::String(hex(&bytes)));
                }
                self.list(items, |_| inner, depth)
            }
            (ValueOwned::Tuple(items), TypeOwned::Tuple(types)) => {
                if items.len() != types.len() {
                    return Err(self.mismatch(value, ty));
                }
                self.list(items, |i| &types[i], depth)
            }
            (ValueOwned::Struct { fields }, TypeOwned::Struct(s)) => {
                self.fields(fields, &s.fields, depth)
            }
            (ValueOwned::Enum { variant, fields }, TypeOwned::Enum(e)) => {
                match e.variants.iter().find(|v| &v.ident == variant) {
                    Some(def) => {
                        let name = self.form.variant_name(variant);
                        if matches!(fields, FieldsValueOwned::Unit) {
                            return Ok(Doc::String(name));
                        }
                        self.path.push(Step::Field(name.clone()));
                        let inner = self.fields(fields, &def.fields, depth);
                        self.path.pop();
                        Ok(Doc::Map(vec![(name, inner?)]))
                    }
                    // a variant of a newer version, its fields skipped (SW-16): its name, as the decoder gives it
                    None if variant.starts_with("<unknown ")
                        && matches!(fields, FieldsValueOwned::Unit) =>
                    {
                        Ok(Doc::String(variant.clone()))
                    }
                    None => Err(self.err(ErrorKind::UnknownVariant {
                        enum_name: e.ident.clone(),
                        name: variant.clone(),
                        expected: e.variants.iter().map(|v| v.ident.clone()).collect(),
                    })),
                }
            }
            (ValueOwned::Option(v), TypeOwned::Option { some_ty }) => match v {
                Some(v) => self.value(v, some_ty, depth + 1),
                None => Ok(Doc::Null),
            },
            (ValueOwned::Result(r), TypeOwned::Result { ok_ty, err_ty }) => {
                let (name, v, ty) = match r {
                    Ok(v) => ("Ok", v, ok_ty),
                    Err(v) => ("Err", v, err_ty),
                };
                self.path.push(Step::Field(name.into()));
                let inner = self.value(v, ty, depth + 1);
                self.path.pop();
                Ok(Doc::Map(vec![(name.into(), inner?)]))
            }
            (ValueOwned::Range(r), TypeOwned::Range(_)) => self.bounds(&r.start, &r.end),
            (ValueOwned::RangeInclusive(r), TypeOwned::RangeInclusive(_)) => {
                self.bounds(r.start(), r.end())
            }
            (ValueOwned::Opaque(_), _) => Err(self.err(ErrorKind::Unsupported(
                "a value of a type this host has no definition of has no text form".into(),
            ))),
            (value, ty) => Err(self.mismatch(value, ty)),
        }
    }

    fn bounds(&self, start: &N, end: &N) -> Result<Doc> {
        let both = numeric_doc(start).zip(numeric_doc(end));
        both.map(|(a, b)| Doc::List(vec![a, b]))
            .ok_or_else(|| self.err(ErrorKind::Unsupported("a range of this number type".into())))
    }

    fn list<'t>(
        &mut self,
        items: &[ValueOwned],
        ty: impl Fn(usize) -> &'t TypeOwned,
        depth: usize,
    ) -> Result<Doc> {
        let mut out = Vec::with_capacity(items.len());
        for (idx, item) in items.iter().enumerate() {
            self.path.push(Step::Index(idx));
            out.push(self.value(item, ty(idx), depth + 1)?);
            self.path.pop();
        }
        Ok(Doc::List(out))
    }

    fn fields(
        &mut self,
        values: &FieldsValueOwned,
        defs: &FieldsOwned,
        depth: usize,
    ) -> Result<Doc> {
        match (values, defs) {
            (FieldsValueOwned::Named(values), FieldsOwned::Named(defs)) => {
                let mut members = Vec::with_capacity(values.len());
                // in the order of the definition, whatever order the value came in
                for def in value_fields(defs) {
                    let name = def.ident.clone().unwrap_or_default();
                    let Some((_, value)) = values.iter().find(|(n, _)| *n == name) else {
                        continue;
                    };
                    self.path.push(Step::Field(name.clone()));
                    members.push((name, self.value(value, &def.ty, depth + 1)?));
                    self.path.pop();
                }
                Ok(Doc::Map(members))
            }
            (FieldsValueOwned::Unnamed(values), FieldsOwned::Unnamed(defs)) => {
                if values.len() != defs.len() {
                    return Err(self.err(ErrorKind::Mismatch(format!(
                        "{} fields where {} are defined",
                        values.len(),
                        defs.len()
                    ))));
                }
                if let ([value], [def]) = (values.as_slice(), defs.as_slice()) {
                    return self.value(value, &def.ty, depth + 1);
                }
                self.list(values, |i| &defs[i].ty, depth)
            }
            // TOML has no null: a unit is an empty table there
            (FieldsValueOwned::Unit, _) => Ok(match self.form {
                Form::Json => Doc::Null,
                Form::Toml => Doc::Map(vec![]),
            }),
            _ => Err(self.err(ErrorKind::Mismatch(
                "fields do not match their definition".into(),
            ))),
        }
    }
}

/// A quantity as text: as `clock` text where it is a time that has one, else `scaled` in the largest prefix that
/// keeps it exact; a value that is no finite number as the plain number (`"NaN"`).
fn quantity_doc(q: &DynQuantity, scaled: bool, clock: bool) -> Doc {
    if q.origin.is_none() && q.value.is_float() && !q.value.to_f64().is_finite() {
        return numeric_doc(&q.value).unwrap_or(Doc::Null);
    }
    if let Some(text) = clock.then(|| crate::clock_text_of(q)).flatten() {
        return Doc::String(text);
    }
    Doc::String(match scaled {
        true => q.scaled(),
        false => q.to_string(),
    })
}

/// `doc`'s number as plain text (`"3"`, `"340282366920938463463374607431768211455"`), for a count written with its
/// unit: `None` for a [Doc] a count's number never is.
fn doc_number_text(doc: &Doc) -> Option<String> {
    match doc {
        Doc::Int(i) => Some(i.to_string()),
        Doc::String(s) => Some(s.clone()),
        _ => None,
    }
}

// ------------------------------------------------------------------------------------------------ doc -> value

struct De<'a> {
    bundle: &'a ApiBundleOwned,
    path: JsonPath,
    raw: bool,
    /// Quantities only as text with their unit ([Codec::strict_units]).
    strict_units: bool,
    form: Form,
}

impl De<'_> {
    fn err(&self, kind: ErrorKind) -> JsonError {
        JsonError::new(&self.path, kind)
    }

    fn wrong(&self, j: &Doc, expected: &str) -> JsonError {
        self.err(ErrorKind::WrongType {
            expected: expected.into(),
            found: self.form.kind_of(j),
        })
    }

    fn range(&self, value: impl std::fmt::Display, base: &B) -> JsonError {
        self.err(ErrorKind::OutOfRange {
            value: value.to_string(),
            ty: base_name(base),
        })
    }

    fn model(&self, e: impl std::fmt::Display) -> JsonError {
        self.err(ErrorKind::Model(e.to_string()))
    }

    fn fields_of(&self, args: &[ArgumentOwned]) -> Result<Vec<FieldOwned>> {
        ArgumentOwned::as_fields(args, self.bundle).map_err(|e| self.model(format!("{e:#}")))
    }

    /// An error for the first member of `members` that `names` doesn't have.
    fn check_names(&self, members: &[(String, Doc)], names: &[String]) -> Result<()> {
        match members.iter().find(|(k, _)| !names.contains(k)) {
            Some((unknown, _)) => Err(self.err(ErrorKind::UnknownField {
                name: unknown.clone(),
                expected: names.to_vec(),
            })),
            None => Ok(()),
        }
    }

    /// A set of enum variants: a list of variant names, `<unknown N>` for a bit no variant has.
    fn enum_set(&self, j: &Doc, item: &TypeOwned) -> Result<ValueOwned> {
        let variants = ww_self::enum_set::enum_set_variants(item, self.bundle)
            .map_err(|e| self.model(format!("{e:#}")))?;
        let Doc::List(elems) = j else {
            return Err(self.wrong(j, "a list of variant names"));
        };
        let mut mask = 0u32;
        for elem in elems {
            let bit = match elem {
                Doc::String(name) => variants
                    .iter()
                    .find(|v| v.ident == name || self.form.variant_name(v.ident) == *name)
                    .map(|v| v.discriminant)
                    .or_else(|| ww_self::enum_set::parse_unknown_bit(name))
                    .ok_or_else(|| {
                        self.err(ErrorKind::UnknownVariant {
                            enum_name: enum_name(item, self.bundle),
                            name: name.clone(),
                            expected: variants
                                .iter()
                                .map(|v| self.form.variant_name(v.ident))
                                .collect(),
                        })
                    })?,
                other => return Err(self.wrong(other, "a variant name")),
            };
            mask |= 1 << bit;
        }
        Ok(ValueOwned::EnumSet(mask))
    }

    /// A `char`: a string of exactly one character.
    fn char(&self, j: &Doc) -> Result<ValueOwned> {
        let Doc::String(s) = j else {
            return Err(self.wrong(j, "a string of one character"));
        };
        let mut chars = s.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => Ok(ValueOwned::Char(c)),
            _ => Err(self.err(ErrorKind::Length {
                expected: "one character".into(),
                got: s.chars().count(),
            })),
        }
    }

    fn value(&mut self, j: &Doc, ty: &TypeOwned, depth: usize) -> Result<ValueOwned> {
        if depth >= MAX_DECODE_DEPTH {
            return Err(self.err(ErrorKind::TooDeep(MAX_DECODE_DEPTH)));
        }
        let bundle = self.bundle;
        let ty = ty
            .get_in_line(bundle)
            .map_err(|e| self.model(format!("{e:#}")))?;
        if !self.raw && quantity_type(ty, bundle) {
            return self.quantity(j, ty);
        }
        if !self.raw
            && let Some(of) = count_of(ty, bundle)
        {
            return self.count(j, ty, &of);
        }
        let name = || type_name(ty, bundle);
        Ok(match ty {
            TypeOwned::Bool => match j {
                Doc::Bool(b) => ValueOwned::Bool(*b),
                j => return Err(self.wrong(j, "a boolean")),
            },
            TypeOwned::Char => self.char(j)?,
            TypeOwned::EnumSet(item) => self.enum_set(j, item)?,
            TypeOwned::NumericAny(any) => ValueOwned::Numeric(self.numeric(j, numeric_base(any))?),
            TypeOwned::String => match j {
                Doc::String(s) => ValueOwned::String(s.clone()),
                j => return Err(self.wrong(j, "a string")),
            },
            TypeOwned::RawUnsized => {
                let u8_ty = TypeOwned::NumericAny(NumericAnyTypeOwned::Base(B::U8));
                let list_ty = TypeOwned::Vec(Box::new(u8_ty.clone()));
                let bytes = self
                    .items(j, &u8_ty, &list_ty, None, depth)?
                    .into_iter()
                    .filter_map(|item| match item {
                        ValueOwned::Numeric(N::U8(byte)) => Some(byte),
                        _ => None,
                    })
                    .collect();
                ValueOwned::Raw(bytes)
            }
            TypeOwned::MaxLen { max_len, ty: inner } => {
                let value = self.value(j, inner, depth + 1)?;
                let len = match &value {
                    ValueOwned::String(s) => s.len(),
                    ValueOwned::Vec(items) | ValueOwned::Array(items) => items.len(),
                    _ => 0,
                };
                let max = max_len.fixed().map_err(|e| self.model(e))?;
                if len > max as usize {
                    return Err(self.err(ErrorKind::Length {
                        expected: format!("at most {max} elements (bytes for a string)"),
                        got: len,
                    }));
                }
                value
            }
            TypeOwned::Vec(inner) | TypeOwned::Series(inner) => {
                ValueOwned::Vec(self.items(j, inner, ty, None, depth)?)
            }
            TypeOwned::Array { len, ty: inner } => {
                let len = len.fixed().map_err(|e| self.model(e))?;
                ValueOwned::Array(self.items(j, inner, ty, Some(len as usize), depth)?)
            }
            TypeOwned::Tuple(types) => {
                let Doc::List(a) = j else {
                    return Err(self.wrong(j, &format!("a list of {} elements", types.len())));
                };
                if a.len() != types.len() {
                    return Err(self.err(ErrorKind::Length {
                        expected: format!("a list of {} elements", types.len()),
                        got: a.len(),
                    }));
                }
                let mut values = Vec::with_capacity(a.len());
                for (idx, (j, ty)) in a.iter().zip(types).enumerate() {
                    self.path.push(Step::Index(idx));
                    values.push(self.value(j, ty, depth + 1)?);
                    self.path.pop();
                }
                ValueOwned::Tuple(values)
            }
            TypeOwned::Struct(s) => ValueOwned::Struct {
                fields: self.fields(j, &s.fields, depth)?,
            },
            TypeOwned::Enum(e) => self.variant(j, e, depth)?,
            TypeOwned::Option { some_ty } => ValueOwned::Option(match j {
                Doc::Null => None,
                j => Some(Box::new(self.value(j, some_ty, depth + 1)?)),
            }),
            TypeOwned::Result { ok_ty, err_ty } => {
                let Doc::Map(members) = j else {
                    return Err(
                        self.wrong(j, &format!("{} with `Ok` or `Err`", self.form.map_word()))
                    );
                };
                let [(key, v)] = members.as_slice() else {
                    return Err(
                        self.wrong(j, &format!("{} with `Ok` or `Err`", self.form.map_word()))
                    );
                };
                let ty = match key.as_str() {
                    "Ok" => ok_ty,
                    "Err" => err_ty,
                    _ => {
                        return Err(self.err(ErrorKind::UnknownField {
                            name: key.clone(),
                            expected: vec!["Ok".into(), "Err".into()],
                        }));
                    }
                };
                self.path.push(Step::Field(key.clone()));
                let inner = self.value(v, ty, depth + 1);
                self.path.pop();
                let inner = Box::new(inner?);
                ValueOwned::Result(if key == "Ok" { Ok(inner) } else { Err(inner) })
            }
            TypeOwned::Box(inner) => self.value(j, inner, depth + 1)?,
            TypeOwned::Range(b) | TypeOwned::RangeInclusive(b) => {
                let Doc::List(a) = j else {
                    return Err(self.wrong(j, "a list of [start, end]"));
                };
                if a.len() != 2 {
                    return Err(self.err(ErrorKind::Length {
                        expected: "a list of [start, end]".into(),
                        got: a.len(),
                    }));
                }
                self.path.push(Step::Index(0));
                let start = self.numeric(&a[0], b);
                self.path.pop();
                self.path.push(Step::Index(1));
                let end = self.numeric(&a[1], b);
                self.path.pop();
                let (start, end) = (start?, end?);
                if matches!(ty, TypeOwned::Range(_)) {
                    ValueOwned::Range(start..end)
                } else {
                    ValueOwned::RangeInclusive(start..=end)
                }
            }
            TypeOwned::Flag
            | TypeOwned::OutOfLine { .. }
            | TypeOwned::Instance { .. }
            | TypeOwned::Param(_) => {
                return Err(self.err(ErrorKind::Unsupported(format!(
                    "type {} is not a value of the model",
                    name()
                ))));
            }
        })
    }

    /// The variant of `e` that `name` names: as defined, or in TOML also in snake_case.
    fn find_variant<'e>(&self, e: &'e ItemEnumOwned, name: &str) -> Option<&'e VariantOwned> {
        e.variants.iter().find(|v| v.ident == name).or_else(|| {
            (self.form == Form::Toml)
                .then(|| {
                    e.variants
                        .iter()
                        .find(|v| self.form.variant_name(&v.ident) == name)
                })
                .flatten()
        })
    }

    fn variant(&mut self, j: &Doc, e: &ItemEnumOwned, depth: usize) -> Result<ValueOwned> {
        let (variant, payload) = match j {
            Doc::String(name) => (name.clone(), None),
            Doc::Map(members) if members.len() == 1 => {
                let (k, v) = &members[0];
                (k.clone(), Some(v))
            }
            _ => {
                return Err(self.wrong(
                    j,
                    &format!(
                        "a variant name or {} with one variant of {}",
                        self.form.map_word(),
                        e.ident
                    ),
                ));
            }
        };
        let Some(def) = self.find_variant(e, &variant) else {
            // a variant from a newer version, as the dynamic decoder reads it
            if variant.starts_with("<unknown ") && payload.is_none() {
                return Ok(ValueOwned::Enum {
                    variant,
                    fields: FieldsValueOwned::Unit,
                });
            }
            return Err(self.err(ErrorKind::UnknownVariant {
                enum_name: e.ident.clone(),
                name: variant,
                expected: e
                    .variants
                    .iter()
                    .map(|v| self.form.variant_name(&v.ident))
                    .collect(),
            }));
        };
        let fields = match (&def.fields, payload) {
            (FieldsOwned::Unit, None) => FieldsValueOwned::Unit,
            (FieldsOwned::Unit, Some(p)) if is_unit(p) => FieldsValueOwned::Unit,
            (_, Some(payload)) => {
                self.path.push(Step::Field(variant.clone()));
                let fields = self.fields(payload, &def.fields, depth);
                self.path.pop();
                fields?
            }
            (_, None) => {
                return Err(self.err(ErrorKind::WrongType {
                    expected: format!(
                        "{{\"{variant}\": fields}}, {}::{} has fields",
                        e.ident, def.ident
                    ),
                    found: "a string",
                }));
            }
        };
        Ok(ValueOwned::Enum {
            variant: def.ident.clone(),
            fields,
        })
    }

    /// `base` with what `j` holds set on it ([Codec::onto_doc]). In TOML, a one-key marker table takes the field
    /// over its ordinary type: `{ use_parent = true }` is `base` itself, `{ unset_to_none = true }` is `None` of
    /// an `Option` field (Q22/Q23).
    fn onto(
        &mut self,
        base: &ValueOwned,
        j: &Doc,
        ty: &TypeOwned,
        depth: usize,
    ) -> Result<ValueOwned> {
        if depth >= MAX_DECODE_DEPTH {
            return Err(self.err(ErrorKind::TooDeep(MAX_DECODE_DEPTH)));
        }
        if self.form == Form::Toml {
            match doc::marker(j) {
                Some(Marker::UseParent) => return Ok(base.clone()),
                Some(Marker::UnsetToNone) => {
                    return match ty.get_in_line(self.bundle) {
                        Ok(TypeOwned::Option { .. }) => Ok(ValueOwned::Option(None)),
                        Ok(resolved) => Err(self.err(ErrorKind::Unsupported(format!(
                            "`{{ unset_to_none = true }}` sets only an Option field to none, not {}",
                            type_name(resolved, self.bundle)
                        )))),
                        Err(e) => Err(self.model(format!("{e:#}"))),
                    };
                }
                None => {}
            }
        }
        let bundle = self.bundle;
        let ty = ty
            .get_in_line(bundle)
            .map_err(|e| self.model(format!("{e:#}")))?;
        let quantity = !self.raw && quantity_type(ty, bundle);
        match (base, j, ty) {
            (_, _, TypeOwned::Box(inner)) if !quantity => self.onto(base, j, inner, depth + 1),
            (
                ValueOwned::Struct {
                    fields: FieldsValueOwned::Named(base_fields),
                },
                Doc::Map(members),
                TypeOwned::Struct(s),
            ) if !quantity => {
                let FieldsOwned::Named(defs) = &s.fields else {
                    return Err(self.err(ErrorKind::Mismatch(
                        "named fields on a struct without them".into(),
                    )));
                };
                self.check_names(members, &field_names(defs))?;
                let mut fields = Vec::with_capacity(defs.len());
                for def in value_fields(defs) {
                    let name = def.ident.clone().unwrap_or_default();
                    let old = base_fields.iter().find(|(n, _)| *n == name).map(|(_, v)| v);
                    let value = match (Doc::get(members, &name), old) {
                        (Some(j), Some(old)) => {
                            self.path.push(Step::Field(name.clone()));
                            let value = self.onto(old, j, &def.ty, depth + 1);
                            self.path.pop();
                            value?
                        }
                        (Some(j), None) => {
                            self.path.push(Step::Field(name.clone()));
                            let value = self.value(j, &def.ty, depth + 1);
                            self.path.pop();
                            value?
                        }
                        (None, Some(old)) => old.clone(),
                        (None, None) => continue,
                    };
                    fields.push((name, value));
                }
                Ok(ValueOwned::Struct {
                    fields: FieldsValueOwned::Named(fields),
                })
            }
            (ValueOwned::Option(Some(old)), Doc::Map(_), TypeOwned::Option { some_ty })
                if !quantity =>
            {
                Ok(ValueOwned::Option(Some(Box::new(self.onto(
                    old,
                    j,
                    some_ty,
                    depth + 1,
                )?))))
            }
            _ => self.value(j, ty, depth),
        }
    }

    fn items(
        &mut self,
        j: &Doc,
        inner: &TypeOwned,
        list_ty: &TypeOwned,
        len: Option<usize>,
        depth: usize,
    ) -> Result<Vec<ValueOwned>> {
        let bundle = self.bundle;
        if is_u8(inner, bundle)
            && !matches!(list_ty, TypeOwned::Series(_))
            && let Doc::String(text) = j
        {
            let bytes = unhex(text).ok_or_else(|| {
                self.err(ErrorKind::WrongType {
                    expected: "a hex string of whole bytes (`dead01`)".into(),
                    found: "a string",
                })
            })?;
            self.check_len(len, bytes.len())?;
            return Ok(bytes
                .into_iter()
                .map(|b| ValueOwned::Numeric(N::U8(b)))
                .collect());
        }
        let Doc::List(a) = j else {
            let what = match (len, is_u8(inner, bundle)) {
                (_, true) => "a hex string or a list of bytes".to_string(),
                (Some(len), _) => format!("a list of {len} elements"),
                (None, _) => "a list".to_string(),
            };
            return Err(self.wrong(j, &what));
        };
        self.check_len(len, a.len())?;
        let mut out = Vec::with_capacity(a.len());
        for (idx, j) in a.iter().enumerate() {
            self.path.push(Step::Index(idx));
            out.push(self.value(j, inner, depth + 1)?);
            self.path.pop();
        }
        Ok(out)
    }

    fn check_len(&self, expected: Option<usize>, got: usize) -> Result<()> {
        match expected {
            Some(len) if len != got => Err(self.err(ErrorKind::Length {
                expected: format!("{len} elements"),
                got,
            })),
            _ => Ok(()),
        }
    }

    fn fields(&mut self, j: &Doc, defs: &FieldsOwned, depth: usize) -> Result<FieldsValueOwned> {
        Ok(match defs {
            FieldsOwned::Named(defs) => {
                let Doc::Map(members) = j else {
                    return Err(self.wrong(j, &format!("{} of fields", self.form.map_word())));
                };
                self.check_names(members, &field_names(defs))?;
                let fields: Vec<FieldOwned> = value_fields(defs).cloned().collect();
                FieldsValueOwned::Named(self.named_values_pairs(
                    members,
                    &fields,
                    false,
                    depth + 1,
                )?)
            }
            FieldsOwned::Unnamed(defs) => {
                let items: Vec<&Doc> = match j {
                    Doc::List(a) if defs.len() != 1 => a.iter().collect(),
                    j if defs.len() == 1 => vec![j],
                    _ => return Err(self.wrong(j, &format!("a list of {} fields", defs.len()))),
                };
                if items.len() != defs.len() {
                    return Err(self.err(ErrorKind::Length {
                        expected: format!("{} fields", defs.len()),
                        got: items.len(),
                    }));
                }
                let mut values = Vec::with_capacity(defs.len());
                for (idx, (j, def)) in items.into_iter().zip(defs).enumerate() {
                    if defs.len() != 1 {
                        self.path.push(Step::Index(idx));
                    }
                    values.push(self.value(j, &def.ty, depth + 1)?);
                    if defs.len() != 1 {
                        self.path.pop();
                    }
                }
                FieldsValueOwned::Unnamed(values)
            }
            FieldsOwned::Unit if is_unit(j) => FieldsValueOwned::Unit,
            FieldsOwned::Unit => {
                let expected = match self.form {
                    Form::Json => "null (a unit has no fields)",
                    Form::Toml => "an empty table (a unit has no fields)",
                };
                return Err(self.wrong(j, expected));
            }
        })
    }

    /// The values of `fields` from `members`, in the order of the definition. `args`: the arguments of a call,
    /// where a trailing one with a default may be left out (arguments are positional on the wire).
    fn named_values(
        &mut self,
        members: &[(String, Doc)],
        fields: &[FieldOwned],
        args: bool,
        depth: usize,
    ) -> Result<Vec<ValueOwned>> {
        Ok(self
            .named_values_pairs(members, fields, args, depth)?
            .into_iter()
            .map(|(_, v)| v)
            .collect())
    }

    fn named_values_pairs(
        &mut self,
        members: &[(String, Doc)],
        fields: &[FieldOwned],
        args: bool,
        depth: usize,
    ) -> Result<Vec<(String, ValueOwned)>> {
        let name_of = |def: &FieldOwned| def.ident.clone().unwrap_or_default();
        let last_given = fields
            .iter()
            .rposition(|d| Doc::get(members, &name_of(d)).is_some());
        let mut values = vec![];
        for (idx, def) in fields.iter().enumerate() {
            let name = name_of(def);
            let Some(j) = Doc::get(members, &name) else {
                let is_option = matches!(
                    def.ty.get_in_line(self.bundle),
                    Ok(TypeOwned::Option { .. })
                );
                let after_given = last_given.is_none_or(|last| idx > last);
                if args && after_given && (def.default.is_some() || is_option) {
                    // a trailing argument with a default: the device reads it
                } else if is_option {
                    values.push((name, ValueOwned::Option(None)));
                } else if def.default.is_some() && !args {
                    // a struct's default is filled in during serialization
                } else {
                    return Err(self.err(ErrorKind::MissingField { name }));
                }
                continue;
            };
            self.path.push(Step::Field(name.clone()));
            let value = self.value(j, &def.ty, depth);
            self.path.pop();
            values.push((name, value?));
        }
        Ok(values)
    }

    fn numeric(&self, j: &Doc, base: &B) -> Result<N> {
        let big = self.form.big_int();
        if matches!(base, B::F32 | B::F64) {
            let v = match j {
                Doc::Int(i) => Some(*i as f64),
                Doc::Float(x) => Some(*x),
                Doc::Beyond(s) => return Err(self.range(s, base)),
                Doc::String(s) => {
                    let v = s.trim().parse::<f64>().ok();
                    // `inf` is written so; digits that end there are a number too large
                    if v.is_some_and(f64::is_infinite) && s.contains(|c: char| c.is_ascii_digit()) {
                        return Err(self.range(s.trim(), base));
                    }
                    v
                }
                _ => None,
            }
            .ok_or_else(|| self.wrong(j, &format!("a number of {}", base_name(base))))?;
            if matches!(base, B::F64) {
                return Ok(N::F64(v));
            }
            let narrow = v as f32;
            return if narrow.is_infinite() && v.is_finite() {
                Err(self.range(float_text(v), base))
            } else {
                Ok(N::F32(narrow))
            };
        }
        if matches!(base, B::U128) {
            let v = match j {
                Doc::String(s) => s.trim().parse::<u128>().ok(),
                Doc::Int(i) => u128::try_from(*i).ok(),
                _ => None,
            }
            .ok_or_else(|| self.wrong(j, &format!("an integer of u128 (a string beyond {big})")))?;
            return Ok(N::U128(v));
        }
        let v = int_of(j).ok_or_else(|| {
            self.wrong(
                j,
                &format!("an integer of {} (a string beyond {big})", base_name(base)),
            )
        })?;
        let range = || self.range(v, base);
        macro_rules! int {
            ($t:ty) => {
                <$t>::try_from(v).map_err(|_| range())?
            };
        }
        Ok(match base {
            B::Nibble => N::Nibble(Nibble::new(int!(u8)).ok_or_else(range)?),
            B::U8 => N::U8(int!(u8)),
            B::U16 => N::U16(int!(u16)),
            B::U32 => N::U32(int!(u32)),
            B::UNib32 => N::UNib32(UNib32(int!(u32))),
            B::UVlq32 => N::UVlq32(UVlq32(int!(u32))),
            B::UVlq64 => N::UVlq64(UVlq64(int!(u64))),
            B::U64 => N::U64(int!(u64)),
            B::I8 => N::I8(int!(i8)),
            B::I16 => N::I16(int!(i16)),
            B::I32 => N::I32(int!(i32)),
            B::INib32 => N::INib32(INib32(int!(i32))),
            B::I64 => N::I64(int!(i64)),
            B::I128 => N::I128(v),
            // the value types the dynamic decoder gives bit-sized numbers
            B::UB(bits) => {
                let bits = bits.0;
                if v < 0 || (bits < 64 && v >= 1i128 << bits) {
                    return Err(range());
                }
                match bits {
                    0..=8 => N::U8(int!(u8)),
                    9..=16 => N::U16(int!(u16)),
                    17..=32 => N::U32(int!(u32)),
                    _ => N::U64(int!(u64)),
                }
            }
            B::IB(bits) => {
                let bits = bits.0;
                if bits == 0 || v < -(1i128 << (bits - 1)) || v >= 1i128 << (bits - 1) {
                    return Err(range());
                }
                match bits {
                    0..=8 => N::I8(int!(i8)),
                    9..=16 => N::I16(int!(i16)),
                    17..=32 => N::I32(int!(i32)),
                    _ => N::I64(int!(i64)),
                }
            }
            other => {
                return Err(self.err(ErrorKind::Unsupported(format!(
                    "number type {} has no text form",
                    base_name(other)
                ))));
            }
        })
    }

    /// A quantity: text with a unit, or the stored number.
    fn quantity(&self, j: &Doc, ty: &TypeOwned) -> Result<ValueOwned> {
        let bundle = self.bundle;
        let quantity = |e: String| self.err(ErrorKind::Quantity(e));
        let expected = || {
            self.wrong(
                j,
                &format!(
                    "a quantity as text with its unit (`5 ms`) or a number, for {}",
                    type_name(ty, bundle)
                ),
            )
        };
        if let Doc::Beyond(number) = j {
            return Err(quantity(format!("`{number}` is a number too large")));
        }
        let (Doc::Int(_) | Doc::Float(_) | Doc::String(_)) = j else {
            return Err(expected());
        };
        // a number alone: what the type stores, or for a `Quantity<U>` the number in the unit itself; with strict units
        // only a ratio's, which has no symbol to write
        if let Some(text) = stored_text(j)
            && self.strict_units
            && let Some(example) = unit_example(ty, bundle)
        {
            return Err(quantity(format!(
                "`{text}` is a number without its unit: write it with one, e.g. `{text} {example}`"
            )));
        }
        if let Some(text) = stored_text(j)
            && !self.strict_units
            && !is_written_ratio(j, ty, bundle)
        {
            if let Some(value) = stored_number(&text, ty, bundle) {
                return value.map_err(quantity);
            }
            if let Some(unit) = unit_of(ty, bundle) {
                return parse_quantity_in(&text, Some(&unit), None)
                    .and_then(|q| q.to_value(ty, bundle))
                    .map_err(quantity);
            }
        }
        let number_text;
        let text = match j {
            Doc::String(text) => text.as_str(),
            // with strict units only a ratio's number gets here: the ratio itself, read as text in its unit
            number if self.strict_units && !is_any_quantity(ty, bundle) => {
                number_text = stored_text(number).unwrap_or_default();
                &number_text
            }
            number => {
                let number = stored_text(number).unwrap_or_default();
                return Err(quantity(format!(
                    "`{number}` is a number alone, which has no unit: write its symbol (`{number} V`)"
                )));
            }
        };
        if let Some(point) = parse_point_in(text, ty, bundle) {
            return point.map_err(quantity);
        }
        let fixed = fixed_of(ty, bundle);
        let coded = coded_of(ty, bundle);
        let unit = unit_of(ty, bundle)
            .or_else(|| fixed.as_ref().map(|f| f.unit.clone()))
            .or_else(|| coded.as_ref().map(|c| c.linear.unit.clone()));
        let scale = fixed
            .as_ref()
            .map(|f| f.prefix.clone())
            .or_else(|| coded.as_ref().map(|c| c.linear.prefix.clone()));
        if unit.is_none() && !is_any_quantity(ty, bundle) {
            return Err(expected());
        }
        // `3:31:15` for a quantity of seconds (INT-25)
        let seconds;
        let mut text = text;
        if unit.as_ref().is_some_and(|u| u.symbol() == "s")
            && let Some(clock) = crate::clock::to_seconds(text)
        {
            seconds = clock.map_err(quantity)?;
            text = &seconds;
        }
        parse_quantity_in(text, unit.as_ref(), scale.as_ref())
            .and_then(|q| q.to_value(ty, bundle))
            .map_err(quantity)
    }

    /// A count (`Index`, `IndexFrom1`, `Seq`): the stored number alone, or, where `of` names a unit, text with its
    /// symbol (`"3 sample"`, counted from P2401#14dec-2328). With [Codec::strict_units] a named `of` requires the
    /// text form, the same trap a plain quantity is (INT-28); a count whose `of` has no name
    /// ([DynUnit::named_symbol]) stays plain either way, and the non-strict reader keeps taking a plain number of a
    /// named one too, for a file written before this (old files).
    fn count(&self, j: &Doc, ty: &TypeOwned, of: &DynUnit) -> Result<ValueOwned> {
        let bundle = self.bundle;
        let quantity = |e: String| self.err(ErrorKind::Quantity(e));
        let symbol = of.named_symbol();
        if let (Doc::String(text), Some(symbol)) = (j, &symbol)
            && let Some(number) = text.trim().strip_suffix(symbol.as_str())
            && !number.trim_end().is_empty()
        {
            return stored_number(number.trim_end(), ty, bundle)
                .unwrap_or_else(|| unreachable!("ty is a count type"))
                .map_err(quantity);
        }
        let Some(text) = stored_text(j) else {
            return Err(self.wrong(
                j,
                &match &symbol {
                    Some(symbol) => {
                        format!("a count as text with its unit (`1 {symbol}`) or a number")
                    }
                    None => "a number".into(),
                },
            ));
        };
        if let Some(symbol) = &symbol
            && self.strict_units
        {
            return Err(quantity(format!(
                "`{text}` is a number without its unit: write it with one, e.g. `{text} {symbol}`"
            )));
        }
        stored_number(&text, ty, bundle)
            .unwrap_or_else(|| unreachable!("ty is a count type"))
            .map_err(quantity)
    }
}

/// The unit and prefix a quantity of `ty` is written in, for the error of a number without one (`ms`, `°C`); `None`
/// for a ratio, whose number alone is the ratio itself, and for an `AnyQuantity`, which has no unit of its own.
fn unit_example(ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<String> {
    let symbol = if let Some((origin, _)) = point_of(ty, bundle) {
        return Some(origin.symbol);
    } else if let Some(fixed) = fixed_of(ty, bundle) {
        (!fixed.unit.symbol().is_empty()).then(|| fixed.symbol())
    } else if let Some(coded) = coded_of(ty, bundle) {
        (!coded.linear.unit.symbol().is_empty()).then(|| coded.linear.symbol())
    } else {
        unit_of(ty, bundle).map(|u| u.symbol())
    };
    symbol.filter(|s| !s.is_empty())
}

/// Whether `j` is the text of a ratio in tenths, tens or thousands, which has no symbol and is written with an exponent:
/// `35e-1` is the ratio 3.5 and not the number the type stores.
fn is_written_ratio(j: &Doc, ty: &TypeOwned, bundle: &ApiBundleOwned) -> bool {
    matches!(j, Doc::String(text) if text.contains(['e', 'E']))
        && fixed_of(ty, bundle)
            .or_else(|| coded_of(ty, bundle).map(|coded| coded.linear))
            .is_some_and(|fixed| fixed.writes_exponent())
}

/// The name of the enum of a set, for errors.
fn enum_name(item: &TypeOwned, bundle: &ApiBundleOwned) -> String {
    item.human_name(false, bundle)
        .unwrap_or_else(|_| "the enum".into())
}
