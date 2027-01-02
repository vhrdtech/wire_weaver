//! `ww_si` quantities in dynamic clients (CLT-31): a value of `ww_si::Quantity<U>` (ww_si 0.2 and later) known only
//! from introspection data, with its unit.
//!
//! A use of `Volt` in an API is `Quantity<units::Volt>`; once the bundle is
//! [prepared](ww_self::generics::prepare), it is a concrete definition that records the generic one and its arguments
//! ([instance_of](ww_self::ItemStructOwned::instance_of)). [unit_of] finds the unit marker there and looks it up:
//!
//! - a marker of `ww_si::units` by its name in [ww_si::units::by_name] (symbol, dimension and scale known),
//! - `units::Per<A, B>`, `units::Times<A, B>` and `units::Sqrt<A>` as a tree of their parts (`N·m/(rad/s)`),
//! - a unit of any other crate (a user's `unit! { pub struct Rpm = "rpm", .. }`) by the
//!   [definition](ww_self::ItemStructOwned::marker) the bundle carries (INT-13): symbol, dimension and exact factor,
//! - a marker without a definition (hand-written, from a bundle of before INT-13) by its name and docs only.
//!
//! [ww_self::units] resolves the same types to a canonical expression, for comparing units across crates.
//!
//! A value of `ww_si::AnyQuantity` (STD-37) carries its unit as an `SIExpr`: a named unit in full, or a reference by
//! its identity to one the API lists (UNIT-7), looked up in the bundle, which is a `UnitTable` of the API's units
//! (`exact_units`' own among them), and then in `ww_si`'s own. A named unit `ww_si` has becomes the same [DynUnit] as
//! the typed quantity's, a device's own named unit keeps the definition the bundle or the value gave. A value the
//! client writes is compacted against the bundle: the API's units go by reference.
//!
//! [DynQuantity] is a value with that unit: `3300 mV` as stored, `3.3 V` with `{:#}`, [DynQuantity::to_si_f64]. Units
//! are shown, named and converted by `ww_si::tree`, the code that does it for typed quantities.

use shrink_wrap::{DeserializeShrinkWrap, RefBox, SerializeShrinkWrapOwned};
use std::fmt;
use ww_numeric::{NumericBaseType, NumericValue};
pub use ww_self::units::NumBounds;
use ww_self::units::{Wrapper, wrapper_of};
use ww_self::{
    ApiBundleOwned, FieldsOwned, FieldsValueOwned, GenericArgOwned, InstanceOfOwned,
    ItemStructOwned, MarkerDefOwned, OriginDefOwned, TypeOwned, ValueOwned,
};
use ww_si::exact_units::codec::CodecDefOwned;
use ww_si::exact_units::{
    BaseSource, MarkerId, MarkerIdOwned, QuantityExpr, Registry, Rounding, UnitDefOwned,
};
use ww_si::tree::{self, Tree};
use ww_si::{AnyQuantity, AnyQuantityOwned, Magnitude, Offset, SIExpr, SIExprOwned, UnitTable};
pub use ww_si::{Dim, DimOwned, MAX_UNIT_DEPTH, Prefix, UnitExpr};

mod arith;
pub mod expr;
mod plain;
mod scaled;

pub use arith::ArithError;
pub use plain::Plain;

/// The unit of a `Quantity<U>`, built from `U` as introspection data describes it, or of an `AnyQuantity`, built
/// from the `SIExpr` the device sent with the value.
// A few per API on a host, the size of a named one doesn't matter there
#[allow(
    clippy::large_enum_variant,
    reason = "boxing the large variant would add an allocation for no gain here"
)]
#[derive(Clone, Debug, PartialEq)]
pub enum DynUnit {
    /// A named unit of `ww_si::units`: symbol, dimension and scale are known.
    Known(&'static UnitExpr),
    /// A named unit `ww_si` doesn't have (a device's own `Rpm`): its definition as the device sent it in an
    /// `AnyQuantity`, or as the bundle defines the marker of a `Quantity<U>` (INT-13).
    Named(UnitDefOwned),
    /// A marker without a definition in the bundle (hand-written, or from a bundle of before INT-13): its name and
    /// docs, nothing else.
    Unknown { name: String, docs: Vec<String> },
    /// A reference (`SIExpr::Ref`) to a unit no table at hand lists: its identity, nothing else. Written back as the
    /// same reference.
    Ref(MarkerIdOwned),
    /// `units::Per<A, B>`, `A / B`.
    Per(Box<DynUnit>, Box<DynUnit>),
    /// `units::Times<A, B>`, `A · B`.
    Times(Box<DynUnit>, Box<DynUnit>),
    /// `A` to an integer power (`UnitExpr::Pow`, `SIExpr::Pow`).
    Pow(Box<DynUnit>, i8),
    /// `units::Sqrt<A>`, `√A` (`UnitExpr::Sqrt`, `SIExpr::Sqrt`).
    Sqrt(Box<DynUnit>),
}

impl DynUnit {
    /// The unit of a typed `Quantity<U>`, `U::EXPR`: the same tree a dynamic client builds from introspection data.
    pub fn from_expr(expr: &'static UnitExpr) -> Self {
        match expr {
            UnitExpr::Named(_) => DynUnit::Known(expr),
            UnitExpr::Mul(a, b) => {
                DynUnit::Times(Box::new(Self::from_expr(a)), Box::new(Self::from_expr(b)))
            }
            UnitExpr::Div(a, b) => {
                DynUnit::Per(Box::new(Self::from_expr(a)), Box::new(Self::from_expr(b)))
            }
            UnitExpr::Pow(a, n) => DynUnit::Pow(Box::new(Self::from_expr(a)), *n),
            UnitExpr::Sqrt(a) => DynUnit::Sqrt(Box::new(Self::from_expr(a))),
        }
    }

    /// The unit of an `AnyQuantity`, its references looked up in `table` (the bundle, `ww_si::units::TABLE`, both
    /// chained): a named unit `ww_si` has is [Known](DynUnit::Known), so it is the same `DynUnit` as the typed
    /// quantity's; a reference `table` doesn't list is a [Ref](DynUnit::Ref). Followed [MAX_UNIT_DEPTH] levels deep,
    /// a part that is deeper or doesn't decode is an unknown `?`.
    pub fn from_si_expr<T: UnitTable + ?Sized>(expr: &SIExpr<'_>, table: &T) -> Self {
        fn named(def: ww_si::UnitDef<'_>) -> DynUnit {
            match SIExpr::Def(def).known() {
                Some(known) => DynUnit::Known(known),
                None => DynUnit::Named(def.into()),
            }
        }
        fn conv<T: UnitTable + ?Sized>(e: &SIExpr<'_>, table: &T, depth: usize) -> DynUnit {
            let unknown = || DynUnit::Unknown {
                name: "?".into(),
                docs: vec![],
            };
            if depth >= MAX_UNIT_DEPTH {
                return unknown();
            }
            let child = |r: &RefBox<'_, SIExpr<'_>>| match r.read() {
                Ok(e) => Box::new(conv(&e, table, depth + 1)),
                Err(_) => Box::new(unknown()),
            };
            match e {
                SIExpr::Def(def) => named(*def),
                SIExpr::Ref(id) => match table.unit(*id) {
                    Some(def) => named(def),
                    None => DynUnit::Ref((*id).into()),
                },
                SIExpr::Mul(a, b) => DynUnit::Times(child(a), child(b)),
                SIExpr::Div(a, b) => DynUnit::Per(child(a), child(b)),
                SIExpr::Pow(a, n) => DynUnit::Pow(child(a), *n),
                SIExpr::Sqrt(a) => DynUnit::Sqrt(child(a)),
            }
        }
        conv(expr, table, 0)
    }

    /// The unit as it goes on the wire in an `AnyQuantity`, its named units in full (a [Ref](DynUnit::Ref) as the
    /// reference it is), `None` when a part of it is an unknown marker (no dimension or scale to send).
    /// `SIExprOwned::compact` against the bundle turns the API's units into references.
    pub fn to_si_expr(&self) -> Option<SIExprOwned> {
        Some(match self {
            DynUnit::Known(expr) => SIExprOwned::from(*expr),
            DynUnit::Named(def) => SIExprOwned::Def(def.clone()),
            DynUnit::Unknown { .. } => return None,
            DynUnit::Ref(id) => SIExprOwned::Ref(id.clone()),
            DynUnit::Per(a, b) => {
                SIExprOwned::Div(Box::new(a.to_si_expr()?), Box::new(b.to_si_expr()?))
            }
            DynUnit::Times(a, b) => {
                SIExprOwned::Mul(Box::new(a.to_si_expr()?), Box::new(b.to_si_expr()?))
            }
            DynUnit::Pow(a, n) => SIExprOwned::Pow(Box::new(a.to_si_expr()?), *n),
            DynUnit::Sqrt(a) => SIExprOwned::Sqrt(Box::new(a.to_si_expr()?)),
        })
    }

    /// The type name: `Volt`, `Per<Torque, AngularVelocity>`, `Rpm`.
    pub fn name(&self) -> String {
        tree::name(&Part::Dyn(self)).to_string()
    }

    /// The symbol as written after a number: `V`, `N·m/(rad/s)`, empty for a ratio; an unknown marker's or an
    /// unresolved reference's name stands for its symbol. Same as `Display`.
    pub fn symbol(&self) -> String {
        self.to_string()
    }

    /// [Self::symbol], `None` for a marker with no name to write: [DynUnit::Unknown] (hand-written, or from a
    /// bundle of before INT-13) and a unit whose symbol is empty (a ratio). A count whose `Of` is such a marker has
    /// no unit text (`3 sample` vs. a plain `3`, P2401#14dec-2328).
    pub fn named_symbol(&self) -> Option<String> {
        if matches!(self, DynUnit::Unknown { .. }) {
            return None;
        }
        let symbol = self.symbol();
        (!symbol.is_empty()).then_some(symbol)
    }

    /// The dimension: SI base-unit exponents and distinguished bases, `None` when a part of the unit is an unknown
    /// marker.
    pub fn dim(&self) -> Option<DimOwned> {
        tree::dim(&Part::Dyn(self)).map(DimOwned::from)
    }

    /// Factor to coherent SI (offsets left out, as in [UnitExpr::factor]), `None` with an unknown marker in it.
    pub fn factor(&self) -> Option<f64> {
        tree::factor(&Part::Dyn(self))
    }

    /// The exact factor to coherent SI, `None` with an unknown marker or a `Factor` / `Affine` scale in it: a
    /// pound-force second is 0.45359237 · 9.80665 N·s.
    pub fn magnitude(&self) -> Option<Magnitude> {
        tree::magnitude(&Part::Dyn(self))
    }

    /// A unit of `ww_si` by its type name, as [name](Self::name) writes it: `Newton`, `Times<PoundForce, Second>`,
    /// `Per<Meter, Second>`, `Pow<Meter, 3>`, `Sqrt<Hertz>`. Spaces don't matter.
    pub fn from_name(name: &str) -> Result<DynUnit, String> {
        let squeezed: String = name.chars().filter(|c| !c.is_whitespace()).collect();
        match parse_name(&squeezed, 0)? {
            (unit, "") => Ok(unit),
            (_, rest) => Err(format!("`{name}`: `{rest}` after the unit")),
        }
    }

    /// Docs of an unknown marker, empty otherwise.
    pub fn docs(&self) -> &[String] {
        match self {
            DynUnit::Unknown { docs, .. } => docs,
            _ => &[],
        }
    }
}

/// A [DynUnit] or a part of a `UnitExpr` in it, walked by `ww_si::tree`: shown, named and converted by the same
/// code as a typed quantity's unit.
#[derive(Clone, Copy)]
enum Part<'a> {
    Dyn(&'a DynUnit),
    Expr(&'static UnitExpr),
}

impl<'a> Tree<'a> for Part<'a> {
    fn node(&self) -> Option<tree::Node<'a, Self>> {
        match self {
            Part::Expr(expr) => Some(expr.node()?.map(Part::Expr)),
            Part::Dyn(unit) => Some(match unit {
                DynUnit::Known(expr) => expr.node()?.map(Part::Expr),
                DynUnit::Named(def) => tree::Node::Named {
                    crate_name: Some(&def.id.crate_name),
                    name: &def.id.name,
                    symbol: &def.names.symbol,
                    names: Some(def.names.as_names()),
                    dim: Some(def.dim.as_dim()),
                    scale: Some(def.scale),
                },
                DynUnit::Unknown { name, .. } => tree::Node::Named {
                    crate_name: None,
                    name,
                    symbol: name,
                    names: None,
                    dim: None,
                    scale: None,
                },
                DynUnit::Ref(id) => tree::Node::Named {
                    crate_name: Some(&id.crate_name),
                    name: &id.name,
                    symbol: &id.name,
                    names: None,
                    dim: None,
                    scale: None,
                },
                DynUnit::Per(a, b) => tree::Node::Div(Part::Dyn(a), Part::Dyn(b)),
                DynUnit::Times(a, b) => tree::Node::Mul(Part::Dyn(a), Part::Dyn(b)),
                DynUnit::Pow(a, n) => tree::Node::Pow(Part::Dyn(a), *n),
                DynUnit::Sqrt(a) => tree::Node::Sqrt(Part::Dyn(a)),
            }),
        }
    }
}

/// The distinguished bases of a [DynUnit]'s dimension, read off the tree when asked ([DynUnit::dim]).
impl BaseSource for Part<'_> {
    fn exp_of(&self, base: MarkerId<'_>) -> Option<i32> {
        tree::exp_of(self, base)
    }

    fn each_base<'s>(&'s self, f: &mut dyn FnMut(MarkerId<'s>)) -> bool {
        tree::each_base(self, f)
    }
}

/// The symbol, written as `ww_si` writes the same unit: `V`, `N·m/(rad/s)`, `(rad/s)·(rad/s)`.
impl fmt::Display for DynUnit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&tree::symbol(&Part::Dyn(self)), f)
    }
}

/// The scale of a quantity's number: a [Prefix] (`m` in `3300 mV`, `Ki`, `Pow10` 10⁻⁴, a scale from a newer version),
/// or any other exact scale of an `exact_units::Fixed` (CLT-54): a user's `scale!`, a power of two without a symbol
/// (`Q15`'s 2⁻¹⁵).
#[derive(Clone, Debug, PartialEq)]
pub enum DynPrefix {
    Si(Prefix),
    /// Written before the unit's symbol; empty for a factor shown as such (`3·2⁻¹⁵`). The magnitude is boxed: it is
    /// a few hundred bytes, which every `DynPrefix` would carry otherwise, the common [Si](Self::Si) one too.
    Exact {
        symbol: String,
        magnitude: Box<Magnitude>,
    },
}

impl DynPrefix {
    pub const UNIT: DynPrefix = DynPrefix::Si(Prefix::Unit);

    /// The scale with `symbol` and `magnitude`: a named prefix when one is it (`m`, `Ki`), as `Fixed` shows it.
    pub fn new(symbol: &str, magnitude: Magnitude) -> Self {
        match Prefix::named_of(&magnitude) {
            Some(p) => DynPrefix::Si(p),
            None => DynPrefix::Exact {
                symbol: symbol.into(),
                magnitude: Box::new(magnitude),
            },
        }
    }

    /// The exact factor: 10⁻³ for `m`, 2¹⁰ for `Ki`; `None` for a scale from a newer version (`Prefix::Unknown`).
    pub fn magnitude(&self) -> Option<Magnitude> {
        match self {
            DynPrefix::Si(p) => p.magnitude(),
            DynPrefix::Exact { magnitude, .. } => Some(**magnitude),
        }
    }

    /// The prefix, `None` for another scale of a `Fixed`.
    pub fn si(&self) -> Option<Prefix> {
        match self {
            DynPrefix::Si(p) => Some(*p),
            DynPrefix::Exact { .. } => None,
        }
    }

    /// Written before the unit: `m`, `µ`, `Ki`; empty for the unit itself and for a scale without a symbol.
    pub fn symbol(&self) -> &str {
        match self {
            DynPrefix::Si(p) => p.symbol(),
            DynPrefix::Exact { symbol, .. } => symbol,
        }
    }

    /// `Milli`, `Unit`; another scale by its symbol, or its factor (`2⁻¹⁵`) without one.
    pub fn name(&self) -> String {
        match self {
            DynPrefix::Si(p) => p.name().into(),
            DynPrefix::Exact { symbol, .. } if !symbol.is_empty() => symbol.clone(),
            DynPrefix::Exact { magnitude, .. } => {
                magnitude.to_string().trim_start_matches('·').into()
            }
        }
    }

    /// `x` times the factor; NaN for a factor with μ₀ or G left in it, which has no value without a named set
    /// (exact_units NUM-10).
    pub fn scale_f64(&self, x: f64) -> f64 {
        match self {
            DynPrefix::Si(p) => p.scale_f64(x),
            DynPrefix::Exact { magnitude, .. } => magnitude.apply_f64(x).unwrap_or(f64::NAN),
        }
    }
}

impl From<Prefix> for DynPrefix {
    fn from(p: Prefix) -> Self {
        DynPrefix::Si(p)
    }
}

/// What a `Fixed` stores its number in: the number type and the bounds marker's range.
#[derive(Clone, Debug, PartialEq)]
pub struct Storage {
    pub base: NumericBaseType,
    pub bounds: NumBounds,
}

impl Storage {
    /// `u32`, `ub4`, `f32`.
    pub fn name(&self) -> String {
        ww_self::expr::base_name(&self.base)
    }

    /// The number type is a float.
    pub fn is_float(&self) -> bool {
        matches!(self.base, NumericBaseType::F32 | NumericBaseType::F64)
    }
}

/// An `exact_units::Fixed<U, P, T, B>` as introspection data describes it: unit, scale and storage (CLT-54).
#[derive(Clone, Debug, PartialEq)]
pub struct FixedType {
    pub unit: DynUnit,
    pub prefix: DynPrefix,
    pub storage: Storage,
}

impl FixedType {
    /// What follows its numbers: `µs`, `KiB`, `·33/40960 V` for a scale without a symbol.
    pub fn symbol(&self) -> String {
        prefix_unit(&self.prefix, &self.unit)
    }

    /// Whether its numbers are written with an exponent: a ratio has no symbol that could take a prefix such as deci or
    /// kilo, so 35 tenths are `35e-1`.
    pub fn writes_exponent(&self) -> bool {
        self.unit.symbol().is_empty() && self.symbol().starts_with('e')
    }
}

/// `ty` as a `Fixed`, `None` for any other type or one whose scale or storage doesn't resolve.
pub fn fixed_of(ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<FixedType> {
    let Wrapper::Fixed {
        unit: u,
        scale,
        storage,
        bounds,
    } = wrapper_of(ty, bundle)?
    else {
        return None;
    };
    let magnitude = ww_self::units::scale_of(scale, bundle).ok()?;
    let symbol = ww_self::units::scale_symbol_of(scale, bundle).ok()?;
    Some(FixedType {
        unit: unit(u, bundle, 0),
        prefix: DynPrefix::new(&symbol, magnitude),
        storage: Storage {
            base: ww_self::units::storage_of(storage, bundle).ok()?,
            bounds: ww_self::units::bounds_of(bounds, bundle).ok()?,
        },
    })
}

/// An `exact_units::codec::Coded<C, V, T>` as introspection data describes it (LVL-6): the codec's definition, which
/// a client runs without the `Codec` trait, the `Fixed` a code means, and the code's storage.
#[derive(Clone, Debug, PartialEq)]
pub struct CodedType {
    pub codec: CodecDefOwned,
    pub linear: FixedType,
    pub storage: NumericBaseType,
}

/// `ty` as a `Coded`, `None` for any other type or one whose codec, value or storage doesn't resolve.
pub fn coded_of(ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<CodedType> {
    let Wrapper::Coded {
        codec,
        value,
        storage,
    } = wrapper_of(ty, bundle)?
    else {
        return None;
    };
    Some(CodedType {
        codec: ww_self::units::codec_of(codec, bundle).ok()?,
        linear: fixed_of(value, bundle)?,
        storage: ww_self::units::storage_of(storage, bundle).ok()?,
    })
}

impl CodedType {
    /// The light code `raw` means through the codec's transfer curve (STD-112): a `Coded<Transfer<Narrow10, Pq>, ..>`
    /// code's display luminance in cd/m², exactly where it is a rational and by the curve's float edge. `None` for a
    /// codec without a curve, a spare code, a code outside the curve's domain, or a linear scale that is no exact
    /// rational step.
    pub fn light(&self, raw: i128) -> Option<ww_self::units::Light> {
        let step = ww_si::exact_units::Fraction::from_magnitude(&self.linear.prefix.magnitude()?)?;
        ww_self::units::codec_light(&self.codec, raw, step)
            .ok()
            .flatten()
    }
}

/// `ty` as a `Point<O, F>` (CLT-65): `O`'s definition and `F`, `None` for any other type or an origin that doesn't
/// resolve (a hand-written marker, or a bundle older than INT-13).
pub fn point_of(ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<(OriginDefOwned, TypeOwned)> {
    let Wrapper::Point { origin, coord } = wrapper_of(ty, bundle)? else {
        return None;
    };
    let origin = ww_self::units::origin_of(origin, bundle).ok()?;
    Some((origin, coord.clone()))
}

/// `def` as a [DynUnit]: the same `Known` a named unit of `ww_si` gets elsewhere, so it compares equal to one.
fn dyn_unit_of(def: &UnitDefOwned) -> DynUnit {
    match SIExpr::Def(def.as_def()).known() {
        Some(known) => DynUnit::Known(known),
        None => DynUnit::Named(def.clone()),
    }
}

/// A value of a `ww_si::Quantity<U>`, a `ww_si::AnyQuantity` or an `exact_units::Fixed<U, P, T, B>`: the prefix and
/// number the device sent, and the unit.
#[derive(Clone, Debug, PartialEq)]
pub struct DynQuantity {
    pub prefix: DynPrefix,
    pub value: NumericValue,
    pub unit: DynUnit,
    /// `Some` for a `Fixed`: its number type and bounds. A `Quantity` stores any number.
    pub storage: Option<Storage>,
    /// Set by [from_value](Self::from_value) for a `Point<O, Fixed<U, P, T, B>>` (CLT-65): `O`'s definition. The
    /// other fields are still the `Fixed`'s own reading (`unit` is `U`, `prefix` and `value` its raw number); methods
    /// that show or convert this quantity use `origin` to read it in `O`'s own scale and symbol instead (`25.5 °C`,
    /// not `2500 cK`).
    pub origin: Option<OriginDefOwned>,
}

impl DynQuantity {
    /// A quantity of an SI prefix, as a `Quantity` holds it.
    pub fn new(prefix: Prefix, value: NumericValue, unit: DynUnit) -> Self {
        DynQuantity {
            prefix: prefix.into(),
            value,
            unit,
            storage: None,
            origin: None,
        }
    }

    /// `value` of type `ty` as a quantity, `None` when `ty` is not a `ww_si::Quantity<U>`, `ww_si::AnyQuantity`,
    /// `exact_units::Fixed` or `exact_units::Point` (CLT-65), or the value doesn't match it.
    pub fn from_value(value: &ValueOwned, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<Self> {
        if let Some((origin, coord_ty)) = point_of(ty, bundle) {
            let coord_value = wrapped_field(value)?;
            let mut q = DynQuantity::from_value(coord_value, &coord_ty, bundle)?;
            // a device's own invariant (`Origin<Unit = U>`), not enforced by the wire or the model: refuse rather
            // than show a number through an origin whose unit doesn't match its Fixed's (CLT-65 review)
            if q.unit != dyn_unit_of(&origin.unit) {
                return None;
            }
            q.origin = Some(origin);
            return Some(q);
        }
        if is_any_quantity(ty, bundle) {
            // decoded by the derived type, the unit tree walked with its depth bound
            let bytes = value.ser_shrink_wrap_dyn(ty, bundle).ok()?;
            let q = AnyQuantity::from_ww_bytes(&bytes).ok()?;
            return Some(DynQuantity::new(
                q.prefix,
                q.value,
                DynUnit::from_si_expr(&q.unit, &units_of(bundle)),
            ));
        }
        if let Some(coded) = coded_of(ty, bundle) {
            let raw = wrapped_number(value)?.to_i128()?;
            // a spare code means no value
            let linear = ww_self::units::codec_decode(&coded.codec, raw).ok()??;
            return Some(DynQuantity {
                value: ww_self::expr::int_value(linear, &coded.linear.storage.base).ok()?,
                prefix: coded.linear.prefix,
                unit: coded.linear.unit,
                storage: Some(coded.linear.storage),
                origin: None,
            });
        }
        if let Some(fixed) = fixed_of(ty, bundle) {
            return Some(DynQuantity {
                prefix: fixed.prefix,
                value: wrapped_number(value)?,
                unit: fixed.unit,
                storage: Some(fixed.storage),
                origin: None,
            });
        }
        let unit = unit_of(ty, bundle)?;
        // decoded by the derived type: the unit is only in the type, every `Quantity<U>` has the same bytes, and a
        // `Pow10`, `Pow2` or `FullScale` prefix (STD-59) comes back with its scale
        let bytes = value.ser_shrink_wrap_dyn(ty, bundle).ok()?;
        let q = ww_si::Quantity::<ww_si::units::Ratio>::from_ww_bytes(&bytes).ok()?;
        Some(DynQuantity::new(q.prefix, q.value, unit))
    }

    /// The value of `ty` (a `ww_si::Quantity` of the same unit, an `AnyQuantity` with this unit, or a `Fixed` of a unit
    /// it converts to exactly) this quantity is, for writing it. Into a `Fixed` the number is converted exactly into
    /// its scale and storage: `5 ms` into `Fixed<Second, Micro, u32>` is 5000; `1.5 µs`, a number past `u32` or
    /// outside the bounds is an error naming the type.
    pub fn to_value(&self, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Result<ValueOwned, String> {
        if let Some(coded) = coded_of(ty, bundle) {
            let name = type_name(ty, bundle);
            let linear = self.fixed_number(&coded.linear, &name)?;
            let Some(linear) = linear.to_i128() else {
                return Err(format!(
                    "{self} can't be written into {name}: its code is of a whole number"
                ));
            };
            let code = ww_self::units::codec_encode(&coded.codec, linear, Rounding::NearestEven)
                .map_err(|e| format!("{self} can't be written into {name}: {e:#}"))?;
            // exact, as into a `Fixed`: a value between two codes is refused, naming the nearest
            // never a spare code: encode doesn't give one
            let back = ww_self::units::codec_decode(&coded.codec, code)
                .map_err(|e| format!("{self} can't be written into {name}: {e:#}"))?
                .ok_or_else(|| {
                    format!("{self} can't be written into {name}: {code} is a spare code")
                })?;
            if back != linear {
                let nearest = DynQuantity {
                    value: ww_self::expr::int_value(back, &coded.linear.storage.base)
                        .map_err(|e| format!("{e:#}"))?,
                    ..self.clone()
                };
                return Err(format!(
                    "{self} is no code of {}: the nearest is {} (code {code})",
                    coded.codec.id.as_id(),
                    DynQuantity {
                        prefix: coded.linear.prefix.clone(),
                        unit: coded.linear.unit.clone(),
                        storage: Some(coded.linear.storage.clone()),
                        ..nearest
                    }
                ));
            }
            let code = ww_self::expr::int_value(code, &coded.storage)
                .map_err(|e| format!("{name}: {e:#}"))?;
            return wrapper_value(code, ty, bundle);
        }
        if let Some(origin) = &self.origin {
            // the raw fields are the inner Fixed's own (unaffected by the origin), so the same origin's offset
            // cancels exactly and this is a plain Fixed write, converted as fixed_number always does; a different
            // origin needs the affine between them (offset and step, not just a scale factor) and is refused (CLT-65
            // review, filed as CLT-69): read a point back and write its own coord instead
            let (target_origin, coord_ty) = point_of(ty, bundle).ok_or_else(|| {
                format!(
                    "{self} is a point where {} is expected",
                    type_name(ty, bundle)
                )
            })?;
            if target_origin != *origin {
                return Err(format!(
                    "{self} (origin {}) where one of {} is expected",
                    origin.id.name, target_origin.id.name
                ));
            }
            let fixed = fixed_of(&coord_ty, bundle).ok_or_else(|| {
                format!("{} has no Fixed coordinate", type_name(&coord_ty, bundle))
            })?;
            let number = self.fixed_number(&fixed, &type_name(&coord_ty, bundle))?;
            let coord_value = wrapper_value(number, &coord_ty, bundle)?;
            return wrapper_value_from(coord_value, ty, bundle);
        }
        if let Some(fixed) = fixed_of(ty, bundle) {
            let number = self.fixed_number(&fixed, &type_name(ty, bundle))?;
            return wrapper_value(number, ty, bundle);
        }
        let (prefix, value) = self.si_parts()?;
        if is_any_quantity(ty, bundle) {
            let Some(unit) = self.unit.to_si_expr() else {
                return Err(format!(
                    "a quantity in {} has no dimension and scale to send in an AnyQuantity",
                    self.unit.name()
                ));
            };
            // the API's units by reference, as a device sends them
            let unit = unit.compact(bundle).map_err(|e| {
                format!(
                    "a quantity in {} can't be sent in an AnyQuantity: {e:?}",
                    self.unit.name()
                )
            })?;
            let bytes = AnyQuantityOwned {
                prefix,
                value,
                unit,
            }
            .to_ww_bytes_owned()
            .map_err(|e| format!("{e:?}"))?;
            return ValueOwned::des_shrink_wrap_dyn(&bytes, ty, bundle)
                .map_err(|e| format!("{e:#}"));
        }
        let Some(unit) = unit_of(ty, bundle) else {
            return Err(format!(
                "a quantity in {} where {} is expected",
                self.unit.name(),
                type_name(ty, bundle)
            ));
        };
        if unit != self.unit {
            if !same_quantity(&self.unit, &unit) {
                return Err(format!(
                    "a quantity in {} where one in {} is expected",
                    self.unit.name(),
                    unit.name()
                ));
            }
            return self.convert(&unit)?.to_value(ty, bundle);
        }
        // the unit is only in the type (`PhantomData`): every `Quantity<U>` has the same bytes
        let bytes = ww_si::Quantity::<ww_si::units::Ratio>::from_parts(prefix, value)
            .to_ww_bytes_owned()
            .map_err(|e| format!("{e:?}"))?;
        ValueOwned::des_shrink_wrap_dyn(&bytes, ty, bundle).map_err(|e| format!("{e:#}"))
    }

    /// The prefix and number, as a `ww_si::Quantity` holds them: a `Fixed`'s scale that no prefix is (`1/5`) converts
    /// to an SI prefix exactly, or is an error.
    pub fn si_parts(&self) -> Result<(Prefix, NumericValue), String> {
        let prefix = match &self.prefix {
            DynPrefix::Si(p) => Some(*p),
            DynPrefix::Exact { magnitude, .. } => Prefix::from_magnitude(magnitude),
        };
        match prefix {
            Some(p) => Ok((p, self.value)),
            None => {
                let si = self.convert(&self.unit)?;
                Ok((si.prefix.si().unwrap_or(Prefix::Unit), si.value))
            }
        }
    }

    /// The number a `Fixed` of type `ty_name` stores for this quantity, exactly, or an error.
    fn fixed_number(&self, fixed: &FixedType, ty_name: &str) -> Result<NumericValue, String> {
        let refuse = |why: String| format!("{self} can't be written into {ty_name}: {why}");
        // stored = value · factor, factor = this scale / the stored one, through the units when they differ
        let (Some(scale), Some(stored)) = (self.prefix.magnitude(), fixed.prefix.magnitude())
        else {
            return Err(refuse("a scale from a newer version".into()));
        };
        let mut factor = scale.checked_div(stored);
        if self.unit != fixed.unit {
            let (Some(from), Some(to)) = (self.unit.dim(), fixed.unit.dim()) else {
                return Err(refuse(format!(
                    "{} is not {}",
                    self.unit.name(),
                    fixed.unit.name()
                )));
            };
            if from != to {
                return Err(refuse(format!("dimension {from} is not {to}")));
            }
            let (Some(from), Some(to)) = (self.unit.magnitude(), fixed.unit.magnitude()) else {
                return Err(refuse("a unit without an exact factor to SI".into()));
            };
            factor = factor
                .and_then(|f| f.checked_mul(from))
                .and_then(|f| f.checked_div(to));
        }
        let factor =
            factor.map_err(|_| refuse("the factor leaves what a Magnitude holds".into()))?;
        let number = if fixed.storage.is_float() {
            let x = factor.apply_f64(self.value.to_f64()).ok_or_else(|| {
                refuse("the factor keeps a measured constant (μ₀, G): it has no value without a named set".into())
            })?;
            match fixed.storage.base {
                NumericBaseType::F32 => NumericValue::F32(x as f32),
                _ => NumericValue::F64(x),
            }
        } else {
            // the number as written, a float by its shortest decimal text, so `0.1 ms` is exactly 100 µs
            let (mantissa, exp) =
                decimal_of(&self.value).ok_or_else(|| refuse("not a finite number".into()))?;
            let stored = Magnitude::checked_pow10(exp)
                .and_then(|p| p.checked_mul(factor).ok())
                .and_then(|f| f.apply_int(mantissa))
                .ok_or_else(|| {
                    refuse(format!(
                        "not a whole number of {}",
                        prefix_unit(&fixed.prefix, &fixed.unit)
                    ))
                })?;
            ww_self::expr::int_value(stored, &fixed.storage.base)
                .map_err(|e| refuse(e.to_string()))?
        };
        if !fixed.storage.bounds.contains(&number) && number.to_f64().is_nan() {
            return Err(refuse("only a MaybeNan float holds NaN".into()));
        }
        if !fixed.storage.bounds.contains(&number) && number.to_f64().is_infinite() {
            return Err(refuse("a Finite float is never ±∞".into()));
        }
        if !fixed.storage.bounds.contains(&number) {
            return Err(refuse(format!(
                "{} is out of {}",
                show_number(&number),
                fixed.storage.bounds
            )));
        }
        Ok(number)
    }

    /// The value in the unit itself (no prefix) as `f64`, as `ww_si::Quantity::to_f64`; for a `Point`
    /// ([Self::origin] set), the number shown in its own origin instead (25.5 for 25.5 °C, not the raw `Fixed`
    /// reading it wraps), `NaN` for an origin whose offset or step is from a newer version.
    pub fn to_f64(&self) -> f64 {
        match &self.origin {
            Some(origin) => self.shown_f64(origin).unwrap_or(f64::NAN),
            None => self.prefix.scale_f64(self.value.to_f64()),
        }
    }

    /// The number from `origin`'s reference's zero, in `unit`, exact (an [Offset]): `raw · prefix + origin.offset`.
    /// `None` when the raw value doesn't fit `i64` or the sum doesn't fit an `Offset`'s 64-bit parts: rare (a huge
    /// counter-like `Point`), the caller falls back to [physical_f64](Self::physical_f64)'s plain float.
    fn physical_offset(&self, origin: &OriginDefOwned) -> Option<Offset> {
        let scale = self.prefix.magnitude()?;
        let x = i64::try_from(self.value.to_i128()?).ok()?;
        Offset::ratio(x, 1).mul(scale).checked_add(origin.offset)
    }

    /// This point shown in `origin`'s own scale, exact: `(physical − origin.shown) / origin.step`. `None` for the
    /// same reasons as [physical_offset](Self::physical_offset), or a step past what `Offset::checked_recip` holds.
    fn shown_offset(&self, origin: &OriginDefOwned) -> Option<Offset> {
        let physical = self.physical_offset(origin)?;
        let rel = physical.checked_add(origin.shown.neg())?;
        let step_recip = origin.step.checked_recip().ok()?;
        Some(rel.mul(step_recip))
    }

    /// [physical_offset](Self::physical_offset) as an `f64`, exactly when that computes, else straight float
    /// arithmetic (CLT-65 review: cancelling offsets in float lose precision, so the exact path is tried first).
    /// `None` for an offset with a measured constant left in it (μ₀, G), which has no value without a named set.
    fn physical_f64(&self, origin: &OriginDefOwned) -> Option<f64> {
        if let Some(exact) = self.physical_offset(origin) {
            return exact.checked_to_f64();
        }
        Some(self.prefix.scale_f64(self.value.to_f64()) + origin.offset.checked_to_f64()?)
    }

    /// [shown_offset](Self::shown_offset) as an `f64`, exactly when that computes, else straight float arithmetic.
    /// `None` for an offset with a measured constant left in it.
    fn shown_f64(&self, origin: &OriginDefOwned) -> Option<f64> {
        if let Some(exact) = self.shown_offset(origin) {
            return exact.checked_to_f64();
        }
        let physical = self.physical_f64(origin)?;
        let step = origin.step.checked_to_f64()?;
        Some((physical - origin.shown.checked_to_f64()?) / step)
    }

    /// This quantity in `unit`, exactly, or an error: never the number reinterpreted in another unit. The units have
    /// the same dimension and exact factors to SI (a pound-force second converts to newton seconds, a pound of mass
    /// doesn't, nor does a pound-force to a pound). An integer comes out as an integer with the largest SI prefix
    /// that keeps it whole (2 lbf·s is `8896443230521 p(N·s)`, 0 is `0` in the unit itself), an error when no prefix does (a factor that is not a
    /// fraction of integers whose denominator has only the primes 2 and 5, or a number past `i64`); a float is
    /// scaled and comes out as an `f64` in the unit itself. °C is a point (`exact_units::origins::Celsius`), not a
    /// unit: converting one ([Self::origin] set) is refused, convert through its origin instead.
    pub fn convert(&self, unit: &DynUnit) -> Result<DynQuantity, String> {
        if self.origin.is_some() {
            return Err(format!(
                "{self} is a point: convert it through its origin instead"
            ));
        }
        let refuse = |why: &str| format!("{} can't be converted to {}: {why}", self, unit.symbol());
        let (Some(from), Some(to)) = (self.unit.dim(), unit.dim()) else {
            return Err(refuse("a unit known by its name only"));
        };
        if from != to {
            return Err(refuse(&format!("dimension {from} is not {to}")));
        }
        let (Some(from), Some(to)) = (self.unit.magnitude(), unit.magnitude()) else {
            return Err(refuse("a unit without an exact factor to SI"));
        };
        let Some(scale) = self.prefix.magnitude() else {
            return Err(refuse("a scale from a newer version"));
        };
        let factor = scale
            .checked_mul(from)
            .ok()
            .and_then(|m| m.checked_div(to).ok())
            .ok_or_else(|| refuse("the factor leaves what a Magnitude holds"))?;
        if self.value.is_float() {
            return Ok(DynQuantity::new(
                Prefix::Unit,
                NumericValue::F64(self.value.to_f64() * factor.to_f64()),
                unit.clone(),
            ));
        }
        let x = self.value.to_i128().ok_or_else(|| refuse("not a number"))?;
        if x == 0 {
            return Ok(DynQuantity::new(
                Prefix::Unit,
                whole_number(0),
                unit.clone(),
            ));
        }
        let (num, den) = factor
            .to_ratio()
            .ok_or_else(|| refuse("the factor has a power of π"))?;
        let exact = |e: i8| -> Option<i64> {
            // x · num / den / 10^e
            let p = Magnitude::checked_pow10(e)?.to_ratio()?;
            let (n, d) = (
                i128::try_from(num.checked_mul(p.1)?).ok()?,
                i128::try_from(den.checked_mul(p.0)?).ok()?,
            );
            let y = x.checked_mul(n)?;
            (y % d == 0).then(|| i64::try_from(y / d).ok()).flatten()
        };
        // the largest prefix that keeps it whole: the smallest number
        let (prefix, y) = Prefix::ALL
            .into_iter()
            .filter_map(|p| p.si_pow10().and_then(exact).map(|y| (p, y)))
            .max_by_key(|(p, _)| p.si_pow10())
            .ok_or_else(|| {
                refuse(
                    "no SI prefix holds it as a whole number (convert a float for a rounded value)",
                )
            })?;
        Ok(DynQuantity::new(
            prefix,
            whole_number(y.into()),
            unit.clone(),
        ))
    }

    /// The value in coherent SI through the unit's scale (90 ° is 1.5708 rad, 20 °C is 293.15 K through its origin),
    /// `None` when the unit has an unknown marker in it, the prefix is a scale from a newer version
    /// (`Prefix::Unknown`), or (a `Point`) its origin's offset is.
    pub fn to_si_f64(&self) -> Option<f64> {
        self.prefix.magnitude()?;
        match &self.origin {
            Some(origin) => Some(self.physical_f64(origin)? * self.unit.factor()?),
            None => Some(self.to_f64() * self.unit.factor()?),
        }
    }

    /// The symbol written after the number: the unit's own, or, for a `Point` ([Self::origin] set), the origin's own
    /// symbol instead (`"°C"` for a reading whose `unit` is `"K"`).
    pub fn symbol(&self) -> String {
        match &self.origin {
            Some(origin) => origin.symbol.clone(),
            None => self.unit.symbol(),
        }
    }

    /// The origin's name, the `O` of the `Point<O, Fixed<U, ..>>` this is read from (CLT-65): `"Celsius"`,
    /// `"BoardTemp"`, `"Angle"`. `None` for a plain `ww_si::Quantity`, `AnyQuantity` or `exact_units::Fixed`.
    pub fn origin_name(&self) -> Option<&str> {
        self.origin.as_ref().map(|o| o.id.name.as_str())
    }
}

/// One unit at the start of `s` and what follows it, for [DynUnit::from_name].
fn parse_name(s: &str, depth: usize) -> Result<(DynUnit, &str), String> {
    if depth >= MAX_UNIT_DEPTH {
        return Err(format!("a unit deeper than {MAX_UNIT_DEPTH} levels"));
    }
    let end = s
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(s.len());
    let (ident, rest) = s.split_at(end);
    let Some(args) = rest.strip_prefix('<') else {
        let expr = ww_si::units::by_name(ident)
            .ok_or_else(|| format!("`{ident}` is not a named unit of ww_si"))?;
        return Ok((DynUnit::Known(expr), rest));
    };
    let (a, rest) = parse_name(args, depth + 1)?;
    fn close(rest: &str) -> Result<&str, String> {
        rest.strip_prefix('>')
            .ok_or_else(|| format!("`>` expected at `{rest}`"))
    }
    let a = Box::new(a);
    match ident {
        "Sqrt" => Ok((DynUnit::Sqrt(a), close(rest)?)),
        "Times" | "Per" | "Pow" => {
            let rest = rest
                .strip_prefix(',')
                .ok_or_else(|| format!("`,` expected at `{rest}`"))?;
            if ident == "Pow" {
                let end = rest.find('>').unwrap_or(rest.len());
                let n: i8 = rest[..end]
                    .parse()
                    .map_err(|_| format!("an exponent expected at `{rest}`"))?;
                return Ok((DynUnit::Pow(a, n), close(&rest[end..])?));
            }
            let (b, rest) = parse_name(rest, depth + 1)?;
            let b = Box::new(b);
            let unit = match ident {
                "Times" => DynUnit::Times(a, b),
                _ => DynUnit::Per(a, b),
            };
            Ok((unit, close(rest)?))
        }
        _ => Err(format!(
            "`{ident}<..>`: a compound unit is Times, Per, Pow or Sqrt"
        )),
    }
}

/// The whole number `i` in the narrowest type that holds it: `u8`, `u16`, `u32`, `u64` or `u128` when it is not
/// negative, else `i8`, `i16`, `i32`, `i64` or `i128`. A firmware enables only the number types it uses (ww_numeric's
/// features) and only `u8` is always there, so a host writes what a typed client would: `Ohm::base(120u8)`.
pub fn whole_number(i: i128) -> NumericValue {
    if i >= 0 {
        if let Ok(n) = u8::try_from(i) {
            NumericValue::U8(n)
        } else if let Ok(n) = u16::try_from(i) {
            NumericValue::U16(n)
        } else if let Ok(n) = u32::try_from(i) {
            NumericValue::U32(n)
        } else if let Ok(n) = u64::try_from(i) {
            NumericValue::U64(n)
        } else {
            NumericValue::U128(i.unsigned_abs())
        }
    } else if let Ok(n) = i8::try_from(i) {
        NumericValue::I8(n)
    } else if let Ok(n) = i16::try_from(i) {
        NumericValue::I16(n)
    } else if let Ok(n) = i32::try_from(i) {
        NumericValue::I32(n)
    } else if let Ok(n) = i64::try_from(i) {
        NumericValue::I64(n)
    } else {
        NumericValue::I128(i)
    }
}

/// A quantity written as text, `3300 mV`, `3.3 V`, `-5 V`, `1.2e-4 N·m/(rad/s)`: a number, then the unit's symbol with
/// a prefix in front of it or none. Spaces don't matter, `*` stands for `·` and `u` for `µ`. `unit` is the unit the
/// value must be in (a `Quantity<U>`), the number alone is in the unit itself; `None` (an `AnyQuantity`) takes any
/// named unit of `ww_si` by its symbol. Integers are stored in the narrowest type that holds them ([whole_number]),
/// other numbers as `f32` when that keeps the number as written, else `f64`.
pub fn parse_quantity(text: &str, unit: Option<&DynUnit>) -> Result<DynQuantity, String> {
    parse_quantity_in(text, unit, None)
}

/// [parse_quantity], where the text may also carry `scale`'s symbol in front of the unit (a `Fixed`'s own scale,
/// `Ki` or a user's `scale!`). Binary prefixes (`4 KiB`) are read too.
pub fn parse_quantity_in(
    text: &str,
    unit: Option<&DynUnit>,
    scale: Option<&DynPrefix>,
) -> Result<DynQuantity, String> {
    let squeezed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let (number, symbol) = squeezed.split_at(number_len(&squeezed));
    let symbol = symbol.replace('*', "·");
    let value = number_value(number).ok_or_else(|| format!("`{text}`: expected a number first"))?;
    let (prefix, unit) = match unit {
        Some(unit) => match prefix_before(&symbol, &unit.symbol(), scale) {
            Some(prefix) => (prefix, unit.clone()),
            // another unit of the same quantity, `1 d` where hours are expected: kept as written, a write into a
            // type converts it exactly or refuses it (`90 s` is no whole number of minutes)
            None => named_unit(&symbol, |u| same_quantity(u, unit)).ok_or_else(|| {
                format!(
                    "`{text}`: expected a quantity in {} ({}), e.g. `1 {}` or with a prefix",
                    unit.name(),
                    unit.symbol(),
                    unit.symbol()
                )
            })?,
        },
        // a ratio is written as a number alone or with `%`, `‰`, `ppm` or `ppb` (INT-21): read back the same
        None if symbol.is_empty() || ratio_prefix(&symbol).is_some() => {
            let ratio = DynUnit::from_name("Ratio").expect("ww_si lists Ratio");
            let prefix = ratio_prefix(&symbol).unwrap_or(DynPrefix::UNIT);
            (prefix, ratio)
        }
        None => named_unit(&symbol, |_| true)
            .ok_or_else(|| format!("`{text}`: no unit of ww_si has the symbol `{symbol}`"))?,
    };
    Ok(DynQuantity {
        prefix,
        value,
        unit,
        storage: None,
        origin: None,
    })
}

/// The named unit of `ww_si` and its prefix that `symbol` is, among the units `accept` takes: the unit without a
/// prefix wins (`mV` is milli volt, not a unit called `mV`), then the longest symbol.
fn named_unit(symbol: &str, accept: impl Fn(&DynUnit) -> bool) -> Option<(DynPrefix, DynUnit)> {
    ww_si::units::ALL
        .iter()
        .filter_map(|expr| match expr {
            UnitExpr::Named(def) if !def.names.symbol.is_empty() => {
                prefix_before(symbol, def.names.symbol, None).map(|p| (p, DynUnit::Known(expr)))
            }
            _ => None,
        })
        .filter(|(_, u)| accept(u))
        .max_by_key(|(p, u)| (*p == DynPrefix::UNIT, u.symbol().len()))
}

/// Whether `a` and `b` measure the same quantity, so a value in one is a value in the other: the same dimension, and
/// by `exact_units`' kinds a minute is a time like a second, a becquerel no hertz, a radian no ratio. A unit whose
/// kind `ww_si`'s table doesn't resolve (a device's own quantity) is the same only as itself.
pub fn same_quantity(a: &DynUnit, b: &DynUnit) -> bool {
    if a == b {
        return true;
    }
    let (Some(dim_a), Some(dim_b)) = (a.dim(), b.dim()) else {
        return false;
    };
    if dim_a != dim_b {
        return false;
    }
    kind(a, &dim_a).same(kind(b, &dim_b), &ww_si::units::TABLE) == Some(true)
}

/// The quantity `unit` measures: a named unit's own, its dimension's for a product, a quotient or a power.
fn kind<'a>(unit: &'a DynUnit, dim: &'a DimOwned) -> QuantityExpr<'a> {
    match unit {
        DynUnit::Known(UnitExpr::Named(def)) => def.quantity_expr(),
        DynUnit::Named(def) => def.as_def().quantity_expr(),
        _ => QuantityExpr::Derived(dim.as_dim()),
    }
}

/// The prefix a ratio's `symbol` stands for: a ratio has no symbol of its own, its prefixes are written as `%`, `‰`,
/// `ppm`, `ppb`. `exact_units` reads these words with any table, so the empty one leaves nothing else.
fn ratio_prefix(symbol: &str) -> Option<DynPrefix> {
    let unit = Registry::new(&[]).parse_unit(symbol, None).ok()?;
    let mut factors = unit.factors();
    let word = factors.next()?;
    (factors.next().is_none() && word.exp == 1).then(|| word.reading.prefix.into())
}

/// The prefix `symbol` has in front of `unit`'s symbol: `Unit` when it is that symbol (or empty). An SI or binary
/// prefix, or `scale`'s symbol; a compound unit's symbol may stand in parentheses after it (`k(N·m)`).
fn prefix_before(symbol: &str, unit: &str, scale: Option<&DynPrefix>) -> Option<DynPrefix> {
    let unit = unit.replace(' ', "");
    if symbol == unit || symbol.is_empty() {
        return Some(DynPrefix::UNIT);
    }
    if unit.is_empty()
        && let Some(p) = ratio_prefix(symbol)
    {
        return Some(p);
    }
    let head = symbol
        .strip_suffix(unit.as_str())
        .or_else(|| symbol.strip_suffix(&format!("({unit})")))?;
    if head == "u" {
        return Some(Prefix::Micro.into());
    }
    if let Some(scale) = scale
        && !scale.symbol().is_empty()
        && scale.symbol() == head
    {
        return Some(scale.clone());
    }
    // a scale without a symbol is written as its factor, `3·2⁻¹⁵ V`, `5·10⁻⁴ s` (see write_prefix_unit)
    if let Some(scale) = scale
        && let DynPrefix::Exact { symbol, magnitude } = scale
        && symbol.is_empty()
    {
        let factor: String = magnitude
            .to_string()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if factor == head {
            return Some(scale.clone());
        }
    }
    if head.starts_with('·') {
        // a prefix without a symbol, written as its factor: `10⁻⁴`, `2⁻¹⁵`, `1/65535`
        use ww_si::exact_units::{FullScaleBits, Pow2Exp, Pow10Exp};
        let candidates = (-63..=63i8)
            .filter_map(|e| Pow10Exp::new(e).map(Prefix::Pow10))
            .chain((-63..=63i8).filter_map(|e| Pow2Exp::new(e).map(Prefix::Pow2)))
            .chain((2..=32u8).filter_map(|n| FullScaleBits::new(n).map(Prefix::FullScale)));
        for p in candidates {
            let factor: String = p
                .magnitude()
                .map(|m| m.to_string())
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            if factor == head {
                return Some(DynPrefix::Si(p));
            }
        }
    }
    Prefix::ALL
        .into_iter()
        .find(|p| *p != Prefix::Unit && p.symbol() == head)
        .map(DynPrefix::Si)
}

/// Length of the number at the start of `text`: sign, digits, `_`, a point, an exponent when digits follow it (`5eV` is
/// 5 electron volt).
fn number_len(text: &str) -> usize {
    let b = text.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(b'-' | b'+')) {
        i += 1;
    }
    while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'_' || b[i] == b'.') {
        i += 1;
    }
    if i < b.len() && matches!(b[i], b'e' | b'E') {
        let mut j = i + 1;
        if j < b.len() && matches!(b[j], b'-' | b'+') {
            j += 1;
        }
        if j < b.len() && b[j].is_ascii_digit() {
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    i
}

fn number_value(text: &str) -> Option<NumericValue> {
    let text = text.replace('_', "");
    if let Ok(i) = text.parse::<i128>() {
        return Some(whole_number(i));
    }
    if let Ok(i) = text.parse::<u128>() {
        return Some(NumericValue::U128(i));
    }
    Some(float_number(text.parse().ok()?))
}

/// The number `f` as an `f32` when that keeps it as written (its shortest text is the same number), else as an `f64`:
/// a firmware that reads fractions mostly enables `f32` alone.
pub fn float_number(f: f64) -> NumericValue {
    match (f as f32).to_string().parse::<f64>() == Ok(f) {
        true => NumericValue::F32(f as f32),
        false => NumericValue::F64(f),
    }
}

/// `3300 mV`, the number as stored with its prefix; `{:#}` writes it in the unit itself: `3.3 V`. The same text as
/// `ww_si::Quantity`'s `Display`, or `exact_units::Fixed`'s for a `Fixed` (`4 KiB`, `{:#}` `4096 B`, exactly), written
/// by the same code.
impl fmt::Display for DynQuantity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // a point ([Self::origin]) has one form, as `exact_units::Point`'s `Display` does: the number in its own
        // origin, exactly when the offset and step work out to a terminating decimal (`write_exact`, honoring a
        // precision flag), else a float; `{:#}` writes the same, a point has no raw form to show. When even that
        // fails (an origin or scale from a newer version), fall through and show the `Fixed`'s own raw reading
        // honestly instead of a number under the wrong symbol (CLT-65 review)
        if let Some(origin) = &self.origin {
            let prec = f.precision();
            let shown = if let Some(total) = self.shown_offset(origin)
                && let Some(result) = write_exact(total, prec, f)
            {
                result?;
                true
            } else if let Some(x) = self.shown_f64(origin) {
                match prec {
                    Some(p) => write!(f, "{x:.p$}")?,
                    None => write!(f, "{x}")?,
                }
                true
            } else {
                false
            };
            if shown {
                return match origin.symbol.is_empty() {
                    true => Ok(()),
                    false => write!(f, " {}", origin.symbol),
                };
            }
        }
        let unit = Part::Dyn(&self.unit);
        if let (DynPrefix::Si(prefix), None) = (&self.prefix, &self.storage) {
            return fmt::Display::fmt(&tree::quantity(*prefix, &self.value, &unit), f);
        }
        // a scale from a newer version has no factor to write it in the unit itself
        // nor does one with a measured constant (μ₀, G) left in it, without a named set
        if (f.alternate() || refuses(&self.prefix, &unit))
            && let Some(magnitude) = self.prefix.magnitude()
            && !magnitude.has_measured()
        {
            match self.value.to_i128() {
                Some(x) => match (magnitude.apply_int(x), magnitude.as_pow10()) {
                    (Some(x), _) => write!(f, "{x}")?,
                    (None, Some(e)) => write_decimal(x, e, f)?,
                    (None, None) => write_f64(magnitude.apply_f64(x as f64), f)?,
                },
                None => write_f64(magnitude.apply_f64(self.value.to_f64()), f)?,
            }
            return tree::write_unit(Prefix::Unit, &unit, f);
        }
        f.write_str(&show_number(&self.value))?;
        write_prefix_unit(&self.prefix, &self.unit, f)
    }
}

/// Whether `unit` takes no such prefix, so `{}` writes the value in the unit itself, as `exact_units::Fixed` decides
/// it: a named prefix ([Prefix::is_named]) the unit's names don't allow (`tree::prefix_allowed`), `90 °` for 9000
/// centidegrees, not `9000 c°`. A unit known by its symbol only says nothing about its prefixes and keeps it.
fn refuses(prefix: &DynPrefix, unit: &Part<'_>) -> bool {
    let DynPrefix::Si(p) = *prefix else {
        return false;
    };
    let symbol_only = matches!(unit.node(), Some(tree::Node::Named { names: None, .. }));
    p.is_named() && !symbol_only && !tree::prefix_allowed(p, unit)
}

/// What follows a number: ` ms`, ` KiB`, `·2⁻¹⁵ V` for a factor without a symbol, as `exact_units::Fixed` writes it.
fn write_prefix_unit(
    prefix: &DynPrefix,
    unit: &DynUnit,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    match prefix {
        DynPrefix::Si(p) => tree::write_unit(*p, &Part::Dyn(unit), f),
        // a factor without a prefix: after the number, then the unit
        DynPrefix::Exact { symbol, magnitude } if symbol.is_empty() => {
            write!(f, "{magnitude}")?;
            tree::write_unit(Prefix::Unit, &Part::Dyn(unit), f)
        }
        DynPrefix::Exact { symbol, .. } => match unit.symbol().as_str() {
            "" => write!(f, " {symbol}"),
            u if matches!(unit, DynUnit::Known(_) | DynUnit::Named { .. }) => {
                write!(f, " {symbol}{u}")
            }
            u => write!(f, " {symbol}({u})"),
        },
    }
}

/// [write_prefix_unit] as text, without the space in front: `µs`, `KiB`.
fn prefix_unit(prefix: &DynPrefix, unit: &DynUnit) -> String {
    struct P<'a>(&'a DynPrefix, &'a DynUnit);
    impl fmt::Display for P<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write_prefix_unit(self.0, self.1, f)
        }
    }
    P(prefix, unit).to_string().trim_start().to_string()
}

/// A factor's product as a float; `None` (a measured constant left in it, which callers rule out first) as NaN.
fn write_f64(x: Option<f64>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}", x.unwrap_or(f64::NAN))
}

/// An integer at a power of ten below the unit, exactly: 1500 at 10⁻⁶ is `0.0015` (as `exact_units::Fixed` writes it).
fn write_decimal(x: i128, e: i8, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    if !(-38..0).contains(&e) {
        return write_f64(Magnitude::pow10(e).apply_f64(x as f64), f);
    }
    let digits = e.unsigned_abs() as u32;
    let p = 10u128.pow(digits);
    let m = x.unsigned_abs();
    let (int, mut frac) = (m / p, m % p);
    let mut width = digits as usize;
    while frac % 10 == 0 {
        frac /= 10;
        width -= 1;
    }
    let sign = if x < 0 { "-" } else { "" };
    write!(f, "{sign}{int}.{frac:0width$}")
}

/// `total` (a point's exact shown value, [DynQuantity::shown_offset]) as decimal text: rounded to `prec` digits
/// when given (`{:.N}`), else the shortest terminating decimal; `None` when it doesn't terminate and no `prec` was
/// given, or a part overflows `i128` (the caller falls back to a float, as `exact_units::Point`'s own `Display`
/// does for the same reasons, point.rs `Affine`).
fn write_exact(
    total: Offset,
    prec: Option<usize>,
    f: &mut fmt::Formatter<'_>,
) -> Option<fmt::Result> {
    let (num, den) = total.to_ratio()?;
    let den_i = i128::try_from(den).ok()?;
    if let Some(prec) = prec {
        let scale = 10i128.checked_pow(u32::try_from(prec).ok()?)?;
        let rounded = round_div(num.checked_mul(scale)?, den_i)?;
        // the sign of the exact value, not of the rounded one: -0.001 at prec 0 is still "-0" (Number::is_negative)
        return Some(write_decimal_fixed(rounded, num < 0, prec, f));
    }
    if den == 1 {
        return Some(write!(f, "{num}"));
    }
    let (rest, a) = strip_pow(den, 2);
    let (rest, b) = strip_pow(rest, 5);
    if rest != 1 {
        return None;
    }
    let e = a.max(b);
    let pow = 10i128.checked_pow(e)?;
    let mantissa = num.checked_mul(pow)?.checked_div(den_i)?;
    Some(write_decimal(mantissa, -i8::try_from(e).ok()?, f))
}

/// `n` with every factor of `p` divided out, and how many there were: `strip_pow(200, 5)` is `(8, 2)`.
fn strip_pow(mut n: u128, p: u128) -> (u128, u32) {
    let mut count = 0u32;
    while n > 1 && n.is_multiple_of(p) {
        n /= p;
        count += 1;
    }
    (n, count)
}

/// `n / d` rounded to the nearest integer, half away from zero (`d` > 0, as every denominator here is). `None` on
/// overflow: unseen in practice, `n` and `d` come from a `prec`-scaled [Offset] well under `i128`.
fn round_div(n: i128, d: i128) -> Option<u128> {
    let (n, d) = (n.unsigned_abs(), d.unsigned_abs());
    let (q, r) = (n / d, n % d);
    let double_r = r.checked_mul(2)?;
    // a tie rounds to even, as exact_units' own Number::write_abs does
    let up = double_r > d || (double_r == d && q % 2 == 1);
    q.checked_add(u128::from(up))
}

/// `m` at a fixed `prec` decimal digits, no trimming (unlike [write_decimal]): `2550` at `prec` 2 is `"25.50"`, so
/// a `{:.N}` precision shows exactly `N` digits. `negative` is the exact value's own sign, not `m`'s (`m` is
/// already its magnitude): a value that rounds to zero still shows `-0` when it was negative, as `exact_units`'
/// `Number::is_negative` does.
fn write_decimal_fixed(
    m: u128,
    negative: bool,
    prec: usize,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    let sign = if negative { "-" } else { "" };
    if prec == 0 {
        return write!(f, "{sign}{m}");
    }
    let Some(p) = 10u128.checked_pow(u32::try_from(prec).unwrap_or(u32::MAX)) else {
        return write!(f, "{sign}{m}");
    };
    let (int, frac) = (m / p, m % p);
    write!(f, "{sign}{int}.{frac:0prec$}")
}

/// The number as stored: integers exactly, floats by their shortest text (`f32` 3.3, not 3.299999952316284).
fn show_number(n: &NumericValue) -> String {
    match *n {
        NumericValue::F32(x) => x.to_string(),
        NumericValue::F64(x) => x.to_string(),
        n => match n.to_i128() {
            Some(i) => i.to_string(),
            None => n.to_f64().to_string(),
        },
    }
}

/// A number as mantissa and power of ten, exactly as written: an integer as is, a float by its shortest decimal
/// text (`0.1f32` is 1·10⁻¹). `None` for NaN and infinities.
fn decimal_of(n: &NumericValue) -> Option<(i128, i8)> {
    if let Some(i) = n.to_i128() {
        return Some((i, 0));
    }
    let text = show_number(n);
    let (int, frac) = text.split_once('.').unwrap_or((&text, ""));
    let mantissa: i128 = format!("{int}{frac}").parse().ok()?;
    Some((mantissa, -i8::try_from(frac.len()).ok()?))
}

/// The number of a transparent wrapper's value (`Fixed`, `Index`, ..): its one field.
fn wrapped_number(value: &ValueOwned) -> Option<NumericValue> {
    match wrapped_field(value)? {
        ValueOwned::Numeric(n) => Some(*n),
        _ => None,
    }
}

/// The value of a transparent wrapper's one field (`Fixed`, `Index`, `IndexFrom1`, `Seq`, `Point`'s `coord`).
fn wrapped_field(value: &ValueOwned) -> Option<&ValueOwned> {
    match value {
        ValueOwned::Struct {
            fields: FieldsValueOwned::Named(f),
        } => f.first().map(|(_, v)| v),
        ValueOwned::Struct {
            fields: FieldsValueOwned::Unnamed(f),
        } => f.first(),
        _ => None,
    }
}

/// The value of the transparent wrapper `ty` holding `number`, checked as the device checks it (bounds, an
/// `IndexFrom1`'s 0).
fn wrapper_value(
    number: NumericValue,
    ty: &TypeOwned,
    bundle: &ApiBundleOwned,
) -> Result<ValueOwned, String> {
    wrapper_value_from(ValueOwned::Numeric(number), ty, bundle)
}

/// The value of the transparent wrapper `ty` holding `field` as its one value: a number for `Fixed`, `Index`,
/// `IndexFrom1` or `Seq` ([wrapper_value]), a `Fixed`'s own value for a `Point`'s `coord`. Checked as the device
/// checks it (bounds, an `IndexFrom1`'s 0): a no-op for a `Point`, whose field isn't numeric itself.
fn wrapper_value_from(
    field: ValueOwned,
    ty: &TypeOwned,
    bundle: &ApiBundleOwned,
) -> Result<ValueOwned, String> {
    let Ok(TypeOwned::Struct(s)) = ty.get_in_line(bundle) else {
        return Err(format!("{} is not a struct", type_name(ty, bundle)));
    };
    let fields = match &s.fields {
        FieldsOwned::Named(f) => FieldsValueOwned::Named(vec![(
            f.first().and_then(|f| f.ident.clone()).unwrap_or_default(),
            field,
        )]),
        FieldsOwned::Unnamed(_) => FieldsValueOwned::Unnamed(vec![field]),
        FieldsOwned::Unit => return Err(format!("{} holds no value", type_name(ty, bundle))),
    };
    ww_self::units::check_wrapper(s, &fields, bundle).map_err(|e| format!("{e:#}"))?;
    Ok(ValueOwned::Struct { fields })
}

/// A number as written (`5000`, `-3`, `1.5`) as the stored value of the `exact_units` wrapper `ty` (`Fixed`, `Index`,
/// `IndexFrom1`, `Seq`): the number itself, not in the unit (what a script wrote into the plain field before), range
/// and bounds checked. `None` when `ty` is no such wrapper.
pub fn stored_number(
    text: &str,
    ty: &TypeOwned,
    bundle: &ApiBundleOwned,
) -> Option<Result<ValueOwned, String>> {
    let wrapper = wrapper_of(ty, bundle)?;
    let storage = match wrapper {
        Wrapper::Fixed { storage, .. }
        | Wrapper::Index { storage, .. }
        | Wrapper::IndexFrom1 { storage, .. }
        | Wrapper::Seq { storage, .. }
        | Wrapper::Coded { storage, .. } => storage,
        // a `Point`'s storage is its `coord`'s, and a plain number there is ambiguous (raw or shown): writing one
        // is not supported yet (CLT-65 covers reading a Point, not writing one)
        Wrapper::Point { .. } => return None,
    };
    let name = type_name(ty, bundle);
    Some((|| {
        let base = ww_self::units::storage_of(storage, bundle).map_err(|e| format!("{e:#}"))?;
        let text: String = text
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '_')
            .collect();
        let number = match base {
            NumericBaseType::F32 | NumericBaseType::F64 => {
                let x: f64 = text
                    .parse()
                    .map_err(|_| format!("`{text}` is not a number for {name}"))?;
                match base {
                    NumericBaseType::F32 => NumericValue::F32(x as f32),
                    _ => NumericValue::F64(x),
                }
            }
            _ => {
                let i: i128 = text
                    .parse()
                    .map_err(|_| format!("`{text}` is not a whole number, as {name} stores"))?;
                ww_self::expr::int_value(i, &base).map_err(|e| format!("{name}: {e:#}"))?
            }
        };
        wrapper_value(number, ty, bundle)
    })())
}

/// A `Point`'s value (`ty` is `Point<O, Fixed<..>>`) from text, `None` when `ty` is no `Point`: the number in the origin's
/// own symbol (`25.5 °C`), or an absolute quantity in the coordinate's unit with an SI prefix (`298.15 K`). The
/// number is placed exactly (the origin's offset and step as fractions) and written into the coordinate's scale and
/// storage; a position that falls between two stored steps, out of bounds or in another unit is an error. A plain
/// number is ambiguous (raw or shown) and is not accepted here, see [stored_number].
pub fn parse_point_in(
    text: &str,
    ty: &TypeOwned,
    bundle: &ApiBundleOwned,
) -> Option<Result<ValueOwned, String>> {
    let (origin, coord_ty) = point_of(ty, bundle)?;
    Some((|| {
        let name = type_name(ty, bundle);
        let refuse = |why: String| format!("`{text}` can't be written into {name}: {why}");
        let fixed = fixed_of(&coord_ty, bundle)
            .ok_or_else(|| refuse(format!("{} is no Fixed", type_name(&coord_ty, bundle))))?;
        let squeezed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        // the number in the origin's own symbol, else in the coordinate's unit
        let symbol: String = origin
            .symbol
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let own = match symbol.is_empty() {
            true => None,
            false => squeezed.strip_suffix(symbol.as_str()),
        };
        let q = match own {
            Some(number) => parse_quantity_in(number, Some(&fixed.unit), None),
            None => parse_quantity_in(text, Some(&fixed.unit), None),
        }
        .map_err(|e| refuse(format!("expected a number in {}: {e}", origin.symbol)))?;
        let (mantissa, exp) =
            decimal_of(&q.value).ok_or_else(|| refuse("not a finite number".into()))?;
        let number = i64::try_from(mantissa)
            .ok()
            .zip(Magnitude::checked_pow10(exp))
            .map(|(m, p)| Offset::ratio(m, 1).mul(p))
            .ok_or_else(|| refuse("the number is past what an exact offset holds".into()))?;
        let mut scale = q
            .prefix
            .magnitude()
            .ok_or_else(|| refuse("a scale from a newer version".into()))?;
        // another unit of the coordinate's quantity: its factor to the coordinate's unit, exactly
        if q.unit != fixed.unit {
            scale = q
                .unit
                .magnitude()
                .zip(fixed.unit.magnitude())
                .and_then(|(from, to)| scale.checked_mul(from).ok()?.checked_div(to).ok())
                .ok_or_else(|| {
                    refuse(format!(
                        "{} has no exact factor to {}",
                        q.unit.name(),
                        fixed.unit.name()
                    ))
                })?;
        }
        let stored_scale = fixed
            .prefix
            .magnitude()
            .and_then(|m| m.checked_recip().ok())
            .ok_or_else(|| refuse("a scale from a newer version".into()))?;
        let x = number.mul(scale);
        // physical = shown · step + shown zero, and raw · scale = physical - offset
        let physical = match own {
            Some(_) => x.mul(origin.step).checked_add(origin.shown),
            None => Some(x),
        };
        let raw = physical
            .and_then(|p| p.checked_add(origin.offset.neg()))
            .map(|r| r.mul(stored_scale))
            .ok_or_else(|| refuse("the position doesn't fit exact arithmetic".into()))?;
        let value = if fixed.storage.is_float() {
            let x = raw
                .checked_to_f64()
                .ok_or_else(|| refuse("not a finite number".into()))?;
            match fixed.storage.base {
                NumericBaseType::F32 => NumericValue::F32(x as f32),
                _ => NumericValue::F64(x),
            }
        } else {
            let whole = match raw.to_ratio() {
                Some((n, 1)) => n,
                _ => {
                    return Err(refuse(format!(
                        "not a whole number of {}",
                        prefix_unit(&fixed.prefix, &fixed.unit)
                    )));
                }
            };
            ww_self::expr::int_value(whole, &fixed.storage.base)
                .map_err(|e| refuse(e.to_string()))?
        };
        DynQuantity {
            prefix: fixed.prefix.clone(),
            value,
            unit: fixed.unit.clone(),
            storage: Some(fixed.storage.clone()),
            origin: Some(origin),
        }
        .to_value(ty, bundle)
    })())
}

/// `ty`'s name for messages: `Fixed<Second, Micro, u32, Unbounded>`.
fn type_name(ty: &TypeOwned, bundle: &ApiBundleOwned) -> String {
    ty.human_name(false, bundle)
        .unwrap_or_else(|_| "another type".into())
}

/// What an `exact_units` `Index`, `IndexFrom1` or `Seq` counts with (CLT-54).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountKind {
    /// 0-based position in a table.
    Index,
    /// 1-based, never 0.
    IndexFrom1,
    /// A wrapping sequence number.
    Seq,
}

/// A value of an `exact_units` `Index<Of, T, B>`, `IndexFrom1<Of, T, B>` or `Seq<Of, T>`: the number and what it
/// counts. Shown `#3 (Sample)`, `#1 (Channel, from 1)`, `seq 41 (Frame)`.
#[derive(Clone, Debug, PartialEq)]
pub struct DynCount {
    pub kind: CountKind,
    pub value: NumericValue,
    /// The `Of` marker: what is counted.
    pub of: DynUnit,
}

impl DynCount {
    /// `value` of type `ty` as a count, `None` when `ty` is no `Index`, `IndexFrom1` or `Seq`.
    pub fn from_value(value: &ValueOwned, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<Self> {
        let (kind, of) = match wrapper_of(ty, bundle)? {
            Wrapper::Index { of, .. } => (CountKind::Index, of),
            Wrapper::IndexFrom1 { of, .. } => (CountKind::IndexFrom1, of),
            Wrapper::Seq { of, .. } => (CountKind::Seq, of),
            Wrapper::Fixed { .. } | Wrapper::Coded { .. } | Wrapper::Point { .. } => return None,
        };
        Some(DynCount {
            kind,
            value: wrapped_number(value)?,
            of: unit(of, bundle, 0),
        })
    }

    /// The value of `ty` (an `Index`, `IndexFrom1` or `Seq` of the same kind, counting what [Self::of] does) this
    /// count is, for writing it: the number as stored, checked as the device checks it (bounds, an `IndexFrom1`'s
    /// 0). For a `DynCount` already at hand (Python takes the number directly, through `stored_number`): `Seq {
    /// kind: CountKind::Seq, value: .., of }.to_value(ty, bundle)` instead of building the wire type by hand.
    pub fn to_value(&self, ty: &TypeOwned, bundle: &ApiBundleOwned) -> Result<ValueOwned, String> {
        let (kind, of, storage) = match wrapper_of(ty, bundle) {
            Some(Wrapper::Index { of, storage, .. }) => (CountKind::Index, of, storage),
            Some(Wrapper::IndexFrom1 { of, storage, .. }) => (CountKind::IndexFrom1, of, storage),
            Some(Wrapper::Seq { of, storage }) => (CountKind::Seq, of, storage),
            _ => {
                return Err(format!(
                    "{self} where {} is expected",
                    type_name(ty, bundle)
                ));
            }
        };
        if kind != self.kind {
            return Err(format!(
                "{self} where {} is expected",
                type_name(ty, bundle)
            ));
        }
        let of = unit(of, bundle, 0);
        if of != self.of {
            return Err(format!(
                "{self} where one counting {} is expected",
                of.name()
            ));
        }
        // the number as a DynCount holds it may be of another storage (a Rust caller's own, or read from a
        // different line): convert it to ty's own, exactly, or refuse (CLT-65 review)
        let base = ww_self::units::storage_of(storage, bundle).map_err(|e| format!("{e:#}"))?;
        let x = self
            .value
            .to_i128()
            .ok_or_else(|| format!("{self}: not a whole number"))?;
        let number = ww_self::expr::int_value(x, &base).map_err(|e| {
            format!(
                "{self} can't be written into {}: {e:#}",
                type_name(ty, bundle)
            )
        })?;
        wrapper_value(number, ty, bundle)
    }
}

impl fmt::Display for DynCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (n, of) = (show_number(&self.value), self.of.name());
        match self.kind {
            CountKind::Index => write!(f, "#{n} ({of})"),
            CountKind::IndexFrom1 => write!(f, "#{n} ({of}, from 1)"),
            CountKind::Seq => write!(f, "seq {n} ({of})"),
        }
    }
}

/// The units an `SIExpr` reference of a value of this API resolves through: the bundle's, then `ww_si`'s own (a
/// unit the API doesn't use, sent in full or by a device built with a newer model).
pub fn units_of(bundle: &ApiBundleOwned) -> [&dyn UnitTable; 2] {
    [bundle, &ww_si::units::TABLE]
}

/// The unit of `ty` if it is a `ww_si::Quantity<U, B>` of ww_si 0.2 or later, in a
/// [prepared](ww_self::generics::prepare) bundle. `B`, its bounds (STD-59), is the second argument; a device built
/// before them sends `Quantity<U>`.
pub fn unit_of(ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<DynUnit> {
    let inst = instance_of(ty, bundle)?;
    if !is_ww_si(inst.type_idx.0, None, "Quantity", bundle) {
        return None;
    }
    let (GenericArgOwned::Type(u), _bounds) = (inst.args.first()?, inst.args.get(1)) else {
        return None;
    };
    if inst.args.len() > 2 {
        return None;
    }
    Some(unit(u, bundle, 0))
}

/// The `Of` unit of `ty`, an `exact_units::Index`, `IndexFrom1` or `Seq` ([DynCount::of]): what it counts. `None`
/// for any other type.
pub fn count_of(ty: &TypeOwned, bundle: &ApiBundleOwned) -> Option<DynUnit> {
    let of = match wrapper_of(ty, bundle)? {
        Wrapper::Index { of, .. } | Wrapper::IndexFrom1 { of, .. } | Wrapper::Seq { of, .. } => of,
        Wrapper::Fixed { .. } | Wrapper::Coded { .. } | Wrapper::Point { .. } => return None,
    };
    Some(unit(of, bundle, 0))
}

/// Whether `ty` is a `ww_si::Quantity<U>`, see [unit_of], a `ww_si::AnyQuantity`, an `exact_units::Fixed` or a
/// `Point` (CLT-65).
pub fn is_quantity(ty: &TypeOwned, bundle: &ApiBundleOwned) -> bool {
    unit_of(ty, bundle).is_some()
        || is_any_quantity(ty, bundle)
        || fixed_of(ty, bundle).is_some()
        || point_of(ty, bundle).is_some()
}

/// Whether `ty` is a `ww_si::AnyQuantity`, a value with its unit (ww_si 0.2 and later).
pub fn is_any_quantity(ty: &TypeOwned, bundle: &ApiBundleOwned) -> bool {
    matches!(ty.get_in_line(bundle), Ok(TypeOwned::Struct(s)) if is_ww_si_struct(s, None, "AnyQuantity", bundle))
}

fn instance_of<'a>(ty: &'a TypeOwned, bundle: &'a ApiBundleOwned) -> Option<&'a InstanceOfOwned> {
    match ty.get_in_line(bundle).ok()? {
        TypeOwned::Struct(s) => s.instance_of.as_ref(),
        TypeOwned::Enum(e) => e.instance_of.as_ref(),
        _ => None,
    }
}

/// `bundle.types[type_idx]` is `ww_si::<path>::<ident>` of ww_si 0.2 or later, or `exact_units::<path>::<ident>`.
fn is_ww_si(type_idx: u32, path: Option<&[&str]>, ident: &str, bundle: &ApiBundleOwned) -> bool {
    let Ok((TypeOwned::Struct(s), _)) = bundle.get_ty(type_idx) else {
        return false;
    };
    is_ww_si_struct(s, path, ident, bundle)
}

/// `s` is `ww_si::<path>::<ident>` of ww_si 0.2 or later, or `exact_units::<path>::<ident>`: the unit markers
/// moved there (STD-61), a device built against an older ww_si still names them in ww_si.
fn is_ww_si_struct(
    s: &ItemStructOwned,
    path: Option<&[&str]>,
    ident: &str,
    bundle: &ApiBundleOwned,
) -> bool {
    let Ok(version) = bundle.crate_version(s.crate_idx.0) else {
        return false;
    };
    let v = &version.version;
    let path_matches = match (&s.path, path) {
        (None, None) => true,
        (Some(a), Some(b)) => a.iter().map(String::as_str).eq(b.iter().copied()),
        _ => false,
    };
    let known_crate = match version.crate_id.as_str() {
        "ww_si" => (v.major.0, v.minor.0) >= (0, 2),
        "exact_units" => true,
        _ => false,
    };
    known_crate && s.ident == ident && path_matches
}

fn unit(ty: &TypeOwned, bundle: &ApiBundleOwned, depth: usize) -> DynUnit {
    let by_type_name = || DynUnit::Unknown {
        name: ty.human_name(false, bundle).unwrap_or_else(|_| "?".into()),
        docs: vec![],
    };
    if depth >= MAX_UNIT_DEPTH {
        return by_type_name();
    }
    let Ok(TypeOwned::Struct(s)) = ty.get_in_line(bundle) else {
        return by_type_name();
    };
    if let Some(inst) = &s.instance_of {
        let units = Some(&["units"][..]);
        // what the generic marker is: its definition (INT-13), or its name in a bundle of ww_si 0.2 without one
        let is = |def: MarkerDefOwned, name: &str| {
            matches!(bundle.get_ty(inst.type_idx.0), Ok((TypeOwned::Struct(g), _))
                if g.marker() == Some(&def))
                || is_ww_si(inst.type_idx.0, units, name, bundle)
        };
        if let [GenericArgOwned::Type(_), GenericArgOwned::Type(u)] = inst.args.as_slice()
            && is(MarkerDefOwned::Of, "Of")
        {
            // `Of<Q, U>` (UNIT-8) is written and shown as `U`, as its `UnitExpr` is: the quantity is in the type and
            // the model (`ww_self::units::CanonicalUnit::quantity`), not in a value's unit
            return unit(u, bundle, depth + 1);
        }
        if let [GenericArgOwned::Type(a), GenericArgOwned::Type(b)] = inst.args.as_slice() {
            let (a, b) = (
                Box::new(unit(a, bundle, depth + 1)),
                Box::new(unit(b, bundle, depth + 1)),
            );
            if is(MarkerDefOwned::Per, "Per") {
                return DynUnit::Per(a, b);
            }
            if is(MarkerDefOwned::Times, "Times") {
                return DynUnit::Times(a, b);
            }
        }
        if let [GenericArgOwned::Type(a)] = inst.args.as_slice()
            && is(MarkerDefOwned::Sqrt, "Sqrt")
        {
            return DynUnit::Sqrt(Box::new(unit(a, bundle, depth + 1)));
        }
        return by_type_name();
    }
    // a unit of ww_si / exact_units is the same `UnitExpr` a typed quantity has (its definition in the model is the
    // same, a test of wire_weaver_core checks), so both compare equal
    if let TypeOwned::OutOfLine { type_idx } = ty
        && is_ww_si(type_idx.0, Some(&["units"]), &s.ident, bundle)
        && let Some(expr) = ww_si::units::by_name(&s.ident)
    {
        return DynUnit::Known(expr);
    }
    // any other crate's unit by the definition the bundle carries, also a unit by convention (exact_units'
    // `customary`, which a host doesn't need to enable for it)
    if let Some(def) = s.marker().and_then(MarkerDefOwned::unit_def) {
        return DynUnit::Named(def.clone());
    }
    // a marker without a definition: hand-written, or from a bundle older than INT-13
    DynUnit::Unknown {
        name: s.ident.clone(),
        docs: s.docs.clone(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use shrink_wrap::SerializeShrinkWrap;
    use ww_si::units::{AngularVelocity, Degree, Meter, Per, Ratio, Second, Speed, Times, Torque};

    #[test]
    fn quantities_from_text() {
        let any = |text: &str| {
            let q = parse_quantity(text, None).unwrap();
            (q.prefix.si().unwrap(), q.value, q.unit.symbol())
        };
        // °C is a point, not a unit (TODO(STD-74): text input of points)
        assert_eq!(
            any("293 K"),
            (Prefix::Unit, NumericValue::U16(293), "K".into())
        );
        // an exponent only with digits after it: 5 electron volt
        assert_eq!(any("5eV"), (Prefix::Unit, NumericValue::U8(5), "eV".into()));
        assert_eq!(
            any("1e3 eV"),
            (Prefix::Unit, NumericValue::F32(1000.0), "eV".into())
        );
        assert_eq!(
            any("4.7 kΩ"),
            (Prefix::Kilo, NumericValue::F32(4.7), "Ω".into())
        );
        assert_eq!(any("10 µs").0, Prefix::Micro);
        assert_eq!(any("10 us").0, Prefix::Micro);
        // a number f32 can't keep as written stays f64
        assert_eq!(
            any("3.141592653589793 m").1,
            NumericValue::F64(std::f64::consts::PI)
        );
        assert_eq!(any("3_000_000_000 m").1, NumericValue::U32(3_000_000_000));
        assert!(parse_quantity("20 furlongs", None).is_err());
        assert!(parse_quantity("V", None).is_err());
        // a number alone, or with a ratio's prefix, is a ratio: the form a ratio is written in (INT-21)
        let ratio = DynUnit::from_name("Ratio").unwrap();
        let five = parse_quantity("5", None).unwrap();
        assert_eq!((five.prefix, five.unit), (DynPrefix::UNIT, ratio.clone()));
        let percent = parse_quantity("5 %", None).unwrap();
        assert_eq!(
            (percent.prefix, percent.unit),
            (Prefix::Centi.into(), ratio)
        );
        // with the unit given, it is in the unit itself
        let ratio = DynUnit::from_name("Ratio").unwrap();
        assert_eq!(
            parse_quantity("1.5", Some(&ratio)).unwrap().value,
            NumericValue::F32(1.5)
        );
    }

    /// A whole number is written in the narrowest type that holds it, so a firmware built with few number types
    /// (`u8`, `u16`, `u32`, `uvlq32` and `f32`, as a CAN adapter's) reads what a person types.
    #[test]
    fn whole_numbers_take_the_narrowest_type() {
        let cases = [
            (0, NumericValue::U8(0)),
            (120, NumericValue::U8(120)),
            (256, NumericValue::U16(256)),
            (70_000, NumericValue::U32(70_000)),
            (1 << 40, NumericValue::U64(1 << 40)),
            (-1, NumericValue::I8(-1)),
            (-300, NumericValue::I16(-300)),
            (-70_000, NumericValue::I32(-70_000)),
            (-(1 << 40), NumericValue::I64(-(1 << 40))),
        ];
        for (i, expected) in cases {
            assert_eq!(whole_number(i), expected, "{i}");
        }
        let firmware = [
            NumericBaseType::U8,
            NumericBaseType::U16,
            NumericBaseType::U32,
            NumericBaseType::UVlq32,
            NumericBaseType::F32,
        ];
        for text in [
            "0 Ω",
            "120 Ω",
            "0.12 kΩ",
            "120.5 Ω",
            "4700 Ω",
            "3_000_000_000 Ω",
        ] {
            let q = parse_quantity(text, Some(&DynUnit::from_name("Ohm").unwrap())).unwrap();
            assert!(firmware.contains(&q.value.ty()), "{text}: {:?}", q.value);
        }
    }

    /// Text in another unit of the expected one's quantity reads in the unit written; a write converts it (INT-29).
    #[test]
    fn text_in_another_unit_of_the_quantity() {
        let unit = |name: &str| DynUnit::from_name(name).unwrap();
        let read = |text: &str, expected: &str| {
            let q = parse_quantity(text, Some(&unit(expected))).unwrap();
            (q.value, q.unit.symbol())
        };
        assert_eq!(read("1 d", "Hour"), (NumericValue::U8(1), "d".into()));
        assert_eq!(read("2 min", "Second"), (NumericValue::U8(2), "min".into()));
        assert_eq!(read("90 s", "Minute"), (NumericValue::U8(90), "s".into()));
        // the expected unit's own symbol and prefixes first: `ms` is milli second, not a unit `ms`
        assert_eq!(read("5 ms", "Second").1, "s");
        // another dimension, or the same dimension in another kind, is refused naming the expected unit
        for (text, expected) in [("5 V", "Second"), ("5 Bq", "Hertz"), ("5 rad", "Ratio")] {
            let err = parse_quantity(text, Some(&unit(expected))).unwrap_err();
            assert!(
                err.contains(&format!("expected a quantity in {expected}")),
                "{err}"
            );
        }
        assert!(same_quantity(&unit("Day"), &unit("Second")));
        assert!(same_quantity(
            &unit("Per<Meter, Second>"),
            &unit("MilePerHour")
        ));
        assert!(!same_quantity(&unit("Hertz"), &unit("Becquerel")));
    }
    use ww_si::{Quantity, Unit};

    /// `Display` (both forms), `to_f64`, `to_si_f64` and the dimension of a typed quantity and of the dynamic one
    /// built from its parts.
    fn same<U: Unit>(q: Quantity<U>) {
        let d = DynQuantity::new(q.prefix, q.value, DynUnit::from_expr(U::EXPR));
        assert_eq!(d.to_string(), q.to_string());
        assert_eq!(format!("{d:#}"), format!("{q:#}"));
        assert_eq!(d.unit.symbol(), U::EXPR.symbol().to_string());
        assert_eq!(d.unit.name(), U::EXPR.name().to_string());
        assert_eq!(d.unit.dim(), Some(U::DIM.into()));
        assert_eq!(d.to_f64(), q.to_f64());
        assert_eq!(d.to_si_f64(), Some(q.to_si_f64()));
        // as an AnyQuantity: its unit on the wire gives the same DynUnit back, and goes out the same way
        let any = ww_si::AnyQuantity::from(q);
        let mut buf = [0u8; 1024];
        let bytes = any.to_ww_bytes(&mut buf).unwrap();
        let back = ww_si::AnyQuantity::from_ww_bytes(bytes).unwrap();
        assert_eq!(DynUnit::from_si_expr(&back.unit, &()), d.unit);
        assert_eq!(d.unit.to_si_expr().unwrap(), SIExprOwned::from(U::EXPR));
        // by reference: the same unit through a table that lists it, its names through none
        let compact = SIExprOwned::from(U::EXPR)
            .compact(&ww_si::units::TABLE)
            .unwrap();
        let bytes = compact.to_ww_bytes_owned().unwrap();
        let compact = SIExpr::from_ww_bytes(&bytes).unwrap();
        assert_eq!(
            DynUnit::from_si_expr(&compact, &ww_si::units::TABLE),
            d.unit
        );
        let unresolved = DynUnit::from_si_expr(&compact, &());
        assert_eq!(unresolved.dim(), None);
        assert_eq!(
            unresolved
                .to_si_expr()
                .unwrap()
                .to_ww_bytes_owned()
                .unwrap(),
            bytes
        );
    }

    #[test]
    fn written_as_typed_quantities_are() {
        same(Quantity::<Speed>::milli(1500u16));
        same(Quantity::<Ratio>::centi(42u8));
        same(Quantity::<Ratio>::micro(-3i32));
        same(Quantity::<Ratio>::kilo(1u8));
        same(Quantity::<Degree>::from_f32(90.0));
        same(Quantity::<Per<Torque, AngularVelocity>>::from_f32(1.2e-4));
        same(Quantity::<
            Per<Torque, Times<AngularVelocity, AngularVelocity>>,
        >::milli(5u8));
        same(Quantity::<Per<Per<Meter, Second>, Second>>::base(3u8));
        same(Quantity::<Times<Per<Meter, Second>, Second>>::micro(7u32));
        same(Quantity::<Times<Times<Meter, Meter>, Meter>>::kilo(2u8));
        same(Quantity::<Square>::base(4u8));
        same(Quantity::<Per<Meter, Square>>::milli(4u8));
    }

    /// A user's marker that is a power: `m²`.
    #[derive(Copy, Clone, Debug, Default)]
    struct Square;

    impl Unit for Square {
        type Bare = Self;
        const DIM: ww_si::Dim<'static> = ww_si::Dim::new(0, 2, 0, 0, 0, 0, 0);
        const EXPR: &'static UnitExpr = &UnitExpr::Pow(<Meter as Unit>::EXPR, 2);
        const SI_EXPR: &'static SIExpr<'static> = &SIExpr::Pow(
            RefBox::Ref {
                value: <Meter as Unit>::SI_EXPR,
            },
            2,
        );
    }

    #[test]
    fn powers_and_unknown_parts() {
        let d = DynUnit::from_expr(<Square as Unit>::EXPR);
        assert_eq!(d.to_string(), "m²");
        assert_eq!(d.name(), "Pow<Meter, 2>");
        let unknown = DynUnit::Pow(
            Box::new(DynUnit::Unknown {
                name: "Rpm".into(),
                docs: vec![],
            }),
            2,
        );
        assert_eq!(unknown.to_string(), "Rpm²");
        assert_eq!((unknown.dim(), unknown.factor()), (None, None));
        assert_eq!(unknown.to_si_expr(), None);
    }

    /// `U`'s definition, as `tests/conformance`'s `unit_def` helper builds it.
    fn unit_def<U: Unit>() -> UnitDefOwned {
        (*U::EXPR.def().expect("a named unit")).into()
    }

    fn marker_id(crate_name: &str, name: &str) -> MarkerIdOwned {
        MarkerIdOwned {
            crate_name: crate_name.into(),
            name: name.into(),
        }
    }

    /// `exact_units::origins::Celsius` as `origin_of` would resolve it: offset and shown the same, no modulus.
    pub(crate) fn celsius_origin() -> OriginDefOwned {
        OriginDefOwned {
            id: marker_id("exact_units", "Celsius"),
            unit: unit_def::<ww_si::units::Kelvin>(),
            symbol: "°C".into(),
            reference: ww_self::units::unit_zero(),
            offset: Offset::decimal(27315, -2),
            modulus: None,
            step: Magnitude::ONE,
            shown: Offset::decimal(27315, -2),
        }
    }

    /// `exact_units::origins::Fahrenheit`: 0 °F is 45967/180 K, a degree 5/9 K.
    pub(crate) fn fahrenheit_origin() -> OriginDefOwned {
        OriginDefOwned {
            id: marker_id("exact_units", "Fahrenheit"),
            unit: unit_def::<ww_si::units::Kelvin>(),
            symbol: "°F".into(),
            reference: ww_self::units::unit_zero(),
            offset: Offset::ratio(45967, 180),
            modulus: None,
            step: Magnitude::ratio(5, 9),
            shown: Offset::ratio(45967, 180),
        }
    }

    /// CLT-65 review: `physical_f64`/`shown_f64` used to add then subtract nearly-equal offsets in plain `f64`,
    /// losing precision for almost every raw value (`-49.99` showed as `-49.990000000000001`). Over the whole
    /// `i16` range, both a terminating-decimal origin (°C, Centi) and an identity one (°F, its own `Rational<5,
    /// 9>`, offset and shown the same) must show exactly what the typed `Point` does, not a float's noise.
    #[test]
    fn points_shown_exactly_over_i16() {
        use ww_si::origins::{Celsius, Fahrenheit};
        use ww_si::prefix::{Centi, Rational};
        use ww_si::units::Kelvin;
        use ww_si::{Fixed, Origin, Point};

        type DegC = Point<Celsius, Fixed<Kelvin, Centi, i16>>;
        type DegF = Point<Fahrenheit, Fixed<Kelvin, Rational<5, 9>, i16>>;
        let celsius = celsius_origin();
        let fahrenheit = fahrenheit_origin();
        assert_eq!(celsius.offset, <Celsius as Origin>::OFFSET);
        assert_eq!(fahrenheit.offset, <Fahrenheit as Origin>::OFFSET);
        for raw in i16::MIN..=i16::MAX {
            let c = DynQuantity {
                prefix: Prefix::Centi.into(),
                value: NumericValue::I16(raw),
                unit: DynUnit::from_expr(<Kelvin as Unit>::EXPR),
                storage: Some(Storage {
                    base: NumericBaseType::I16,
                    bounds: NumBounds::default(),
                }),
                origin: Some(celsius.clone()),
            };
            assert_eq!(c.to_string(), DegC::from_raw(raw).to_string(), "°C {raw}");

            let f = DynQuantity {
                prefix: DynPrefix::new("", Magnitude::ratio(5, 9)),
                value: NumericValue::I16(raw),
                unit: DynUnit::from_expr(<Kelvin as Unit>::EXPR),
                storage: Some(Storage {
                    base: NumericBaseType::I16,
                    bounds: NumBounds::default(),
                }),
                origin: Some(fahrenheit.clone()),
            };
            assert_eq!(f.to_string(), DegF::from_raw(raw).to_string(), "°F {raw}");
            assert_eq!(f.to_f64(), f64::from(raw), "°F {raw}");
        }
    }

    /// `{:.N}` on a point rounds the exact value, as the typed `Point`'s own `Display` does (point.rs's `prec`).
    #[test]
    fn points_honor_precision() {
        use ww_si::origins::Celsius;
        use ww_si::prefix::Centi;
        use ww_si::units::Kelvin;
        use ww_si::{Fixed, Point};

        type DegC = Point<Celsius, Fixed<Kelvin, Centi, i16>>;
        let celsius = celsius_origin();
        for raw in [-4999i16, 0, 1, 12345, -1] {
            let c = DynQuantity {
                prefix: Prefix::Centi.into(),
                value: NumericValue::I16(raw),
                unit: DynUnit::from_expr(<Kelvin as Unit>::EXPR),
                storage: Some(Storage {
                    base: NumericBaseType::I16,
                    bounds: NumBounds::default(),
                }),
                origin: Some(celsius.clone()),
            };
            let typed = DegC::from_raw(raw);
            for prec in 0..4 {
                assert_eq!(
                    format!("{c:.prec$}"),
                    format!("{typed:.prec$}"),
                    "°C {raw} at {prec}"
                );
            }
        }
    }
}
