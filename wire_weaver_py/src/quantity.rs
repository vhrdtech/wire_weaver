//! `ww.Quantity`: a value of a `ww_si::Quantity<U>` with its unit (CLT-31), what `decode` / `read` give for one.

use crate::convert::numeric_to_py;
use exact_units::{Exp, MarkerId, Prefix};
use pyo3::basic::CompareOp;
use pyo3::exceptions::{PyTypeError, PyValueError, PyZeroDivisionError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFloat, PyInt};
use std::borrow::Cow;
use std::hash::{DefaultHasher, Hasher};
use wire_weaver_client::ww_numeric::NumericValue;
use wire_weaver_client::ww_self::OriginDefOwned;
use wire_weaver_client::ww_self::units::{Bound as Bound_, Light};
use ww_quantity::{
    ArithError, DynQuantity, DynUnit, Plain, float_number, parse_quantity, whole_number,
};

/// A value with a unit, as the device sent it: `value` in units of `prefix`, `str()` is `3300 mV`, `number` the
/// value in the unit itself (3.3), `to_si()` in coherent SI. Read from a `ww_si::Quantity`, an `AnyQuantity` or an
/// `exact_units::Fixed` (CLT-54), whose scale, storage and bounds are fixed by its type: `1730000000000000 µs` exactly
/// from a `u64`, `4 KiB`. A `Point` (CLT-65) reads the same way, shown in its own origin instead of its `Fixed`'s raw
/// unit: `str()` is `25.5 °C`, `number` 25.5, `to_si()` 298.65 (K); `origin` names the origin (`"Celsius"`).
///
/// It calculates and compares with its unit (TOOL-46), by the rules `exact_units` has for typed values: `V + mV`,
/// `V * A` is W, `V / A` is Ω, a plain number multiplies and divides, `V + A` is a `ValueError`. Equal values are
/// equal and hash the same however they are written (3300 mV and 3.3 V).
#[pyclass(module = "wire_weaver", name = "Quantity", frozen)]
pub struct Quantity {
    pub(crate) q: DynQuantity,
    /// The code a `Coded` value was read as (LVL-6), `None` for any other quantity.
    pub(crate) code: Option<i128>,
    /// The light a `Coded` value's code means through its codec's transfer curve (STD-112), `None` without one.
    pub(crate) light: Option<Light>,
}

impl Quantity {
    /// The quantity in Rust.
    pub fn quantity(&self) -> &DynQuantity {
        &self.q
    }
}

#[pymethods]
impl Quantity {
    /// A quantity written as text, to write into any property or argument of its dimension: `Quantity("0.25 K")`,
    /// `Quantity("250 mK")`, `Quantity("1.5", "Ratio")`. The number then the unit's symbol, with a prefix or none;
    /// `unit` (a name as [convert](Self::convert) takes it) is the unit the text is in, needed for a number alone.
    /// Written into a `Fixed` it converts exactly into the stored scale or is refused, as one read from a device.
    #[new]
    #[pyo3(signature = (text, unit = None))]
    fn new(text: &str, unit: Option<&str>) -> PyResult<Self> {
        let unit = unit
            .map(DynUnit::from_name)
            .transpose()
            .map_err(PyValueError::new_err)?;
        let q = parse_quantity(text, unit.as_ref()).map_err(PyValueError::new_err)?;
        Ok(q.into())
    }

    /// The number as stored, in units of `prefix`: `3300` for 3300 mV.
    #[getter]
    fn value<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        numeric_to_py(py, &self.q.value)
    }

    /// The prefix's name: `"Milli"`, `"Kibi"`, `"Unit"` for none, `"Pow10"`, `"Pow2"` or `"FullScale"` for a scale
    /// without a name, its number in [prefix_param](Self::prefix_param); another scale of a `Fixed` by its symbol, or
    /// its factor without one (`"2⁻¹⁵"`).
    #[getter]
    fn prefix(&self) -> String {
        self.q.prefix.name()
    }

    /// The number of a scale without a name: `-4` for `Pow10` 10⁻⁴, `-15` for `Pow2` 2⁻¹⁵, `16` for `FullScale`
    /// 1/65535; the tag of a scale from a newer version (`"Unknown"`, `1000`); `None` for a named prefix.
    #[getter]
    fn prefix_param(&self) -> Option<i32> {
        match self.q.prefix.si()? {
            Prefix::Unknown(tag) => Some(tag.into()),
            p => p.param().map(Into::into),
        }
    }

    /// The prefix as a power of ten: `-3` for milli, `-4` for `Pow10` 10⁻⁴; `None` for a scale that is no power of
    /// ten (a binary prefix, `Pow2`, `FullScale`).
    #[getter]
    fn exponent(&self) -> Option<i8> {
        self.q.prefix.magnitude()?.as_pow10()
    }

    /// The prefix's scale as a float: `0.001` for milli, `1024.0` for kibi, `1/65535` for `FullScale` 16; `nan` for
    /// a scale from a newer version.
    #[getter]
    fn scale(&self) -> f64 {
        self.q.prefix.scale_f64(1.0)
    }

    /// Whether this is an `exact_units::Fixed`: its number is stored in `storage` at the scale `prefix`, and what is
    /// written into it is converted exactly (`5 ms` into µs is 5000) or refused.
    #[getter]
    fn fixed(&self) -> bool {
        self.q.storage.is_some()
    }

    /// The code an `exact_units::codec::Coded` value was read as (LVL-6): `128` for the G.711 μ-law byte 0x80, whose
    /// [value](Self::value) is the linear sample it means, 8031. `None` for any other quantity, and for one written
    /// by hand: writing a quantity into a `Coded` encodes it by the codec, exactly, or refuses it.
    #[getter]
    fn code(&self) -> Option<i128> {
        self.code
    }

    /// The light the [code](Self::code) means through its codec's transfer curve (STD-112), in
    /// [light_unit](Self::light_unit), as a float: the display luminance in cd/m² of a 10-bit PQ code
    /// (`Coded<Transfer<Narrow10, Pq>, ..>`), 10000.0 for code 940. The curve's float edge, each `pow` rounded;
    /// [light_exact](Self::light_exact) is the exact value where there is one. `None` for a codec without a curve
    /// and for a code outside the curve's domain (below black).
    #[getter]
    fn light(&self) -> Option<f64> {
        self.light.as_ref().map(|l| l.approx)
    }

    /// The light exactly, a `fractions.Fraction`, where it is a rational: PQ's code 64 (0) and 940 (10000), every
    /// code of BT.709's toe; `None` where the light is irrational or there is no curve.
    #[getter]
    fn light_exact<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let Some(f) = self.light.as_ref().and_then(|l| l.exact) else {
            return Ok(None);
        };
        // ±num/den · 10^exp, whole: Python's integers hold every Fraction exactly
        let (num, den) = f.mantissa();
        let fraction = py.import("fractions")?.getattr("Fraction")?;
        let mut value = fraction
            .call1((num, den))?
            .mul(fraction.call1((10,))?.pow(f.exp10(), py.None())?)?;
        if f.is_negative() {
            value = value.neg()?;
        }
        Ok(Some(value))
    }

    /// The unit of the [light](Self::light), its marker's name: `"Nit"` for PQ, `"Ratio"` for a relative scene light;
    /// `None` without a curve.
    #[getter]
    fn light_unit(&self) -> Option<String> {
        self.light.as_ref().map(|l| l.unit.name.clone())
    }

    /// The numbers a `Fixed` allows, as stored: `(1, 5000)` for `Range<1, 5000>`, an end `None` when open; `None`
    /// without bounds.
    #[getter]
    fn bounds<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let Some(storage) = &self.q.storage else {
            return Ok(None);
        };
        let bounds = &storage.bounds;
        if bounds.is_none() {
            return Ok(None);
        }
        let end = |b: Option<Bound_>| -> PyResult<Bound<'py, PyAny>> {
            Ok(match b {
                None => py.None().into_bound(py),
                Some(Bound_::Int(i)) => i.into_pyobject(py)?.into_any(),
                Some(Bound_::Float(x)) => x.into_pyobject(py)?.into_any(),
            })
        };
        Ok(Some(
            (end(bounds.min)?, end(bounds.max)?)
                .into_pyobject(py)?
                .into_any(),
        ))
    }

    /// The symbol written after the number: the unit's own (`"V"`, `"N·m/(rad/s)"`, empty for a ratio; a unit
    /// `ww_si` doesn't know has its name here), or, for a point ([Self::origin] set), its origin's own symbol
    /// instead (`"°C"` for a reading whose [Self::unit] is `"Kelvin"`, CLT-65).
    #[getter]
    fn symbol(&self) -> String {
        self.q.symbol()
    }

    /// The unit's type name: `"Volt"`, `"Per<Torque, AngularVelocity>"`, `"Rpm"`; a point's own `unit` ([Self::origin]
    /// set) is its `Fixed`'s, `"Kelvin"` for a temperature, not the origin.
    #[getter]
    fn unit(&self) -> String {
        self.q.unit.name()
    }

    /// The origin's name, read from a `Point<O, Fixed<U, ..>>` (CLT-65): `"Celsius"`, `"BoardTemp"`, `"Angle"` for a
    /// heading. `None` for a plain `ww_si.Quantity`, `AnyQuantity` or `exact_units.Fixed`.
    #[getter]
    fn origin(&self) -> Option<String> {
        self.q.origin_name().map(str::to_string)
    }

    /// The dimension as base-unit exponents, `{"kg": 1, "m": 2, "s": -3, "A": -1}` for a volt, `{"rad": 1, "s": -1}`
    /// for an angular velocity, `{"bit": 1}` for a byte, other distinguished bases by their marker's name
    /// (`{"Sample": 1, "s": -1}`), halves as floats (V/√Hz: `{"kg": 1, "m": 2, "s": -2.5, "A": -1}`), `{}`
    /// when dimensionless, `None` when the unit is a marker known by its name only (not one of `ww_si`, nor a unit a
    /// device sent with its dimension in an `AnyQuantity`, nor one the API's model lists), or a reference to a unit
    /// the model doesn't list. A unit of another system than SI counts in that system's bases ([Self::system],
    /// exact_units UNIT-9): the gauss is `{"g": 0.5, "cm": -0.5, "s": -1}`.
    #[getter]
    fn dim<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyDict>>> {
        let Some(dim) = self.q.unit.dim() else {
            return Ok(None);
        };
        let dict = PyDict::new(py);
        let exps = dim.exps();
        let system = dim.as_dim().system();
        let true_bases: Vec<(String, Exp)> = match system.def() {
            Some(def) if !def.is_si() => (0..def.base_count())
                .map(|i| (def.symbol(i).unwrap_or("?").to_string(), exps[i]))
                .collect(),
            // SI in the order a unit is read, kg, m, s; a system known by its id only by its bases' positions
            Some(_) => {
                let [s, m, kg, a, k, mol, cd] = exps;
                [
                    ("kg", kg),
                    ("m", m),
                    ("s", s),
                    ("A", a),
                    ("K", k),
                    ("mol", mol),
                    ("cd", cd),
                ]
                .map(|(symbol, e)| (symbol.to_string(), e))
                .to_vec()
            }
            None => exps
                .iter()
                .enumerate()
                .map(|(i, e)| (format!("base{i}"), *e))
                .collect(),
        };
        // a distinguished base by its marker's name, exact_units' Radian and Bit by the spelling a unit! line uses
        let bases = dim.bases().iter().map(|b| {
            let id = b.base.as_id();
            let name = if id == MarkerId::RADIAN {
                "rad".to_string()
            } else if id == MarkerId::BIT {
                "bit".to_string()
            } else {
                b.base.name.clone()
            };
            (name, b.exp)
        });
        for (symbol, exp) in true_bases.into_iter().chain(bases) {
            match exp.whole() {
                Some(0) => {}
                Some(e) => dict.set_item(symbol, e)?,
                // a half: V/√Hz has s -2.5
                None => dict.set_item(symbol, f64::from(exp.halves()) / 2.0)?,
            }
        }
        Ok(Some(dict))
    }

    /// The system of units the dimension counts in (exact_units UNIT-9): `"Si"`, `"Gaussian"` for the gauss,
    /// `"Natural"`; `None` where [Self::dim] is.
    #[getter]
    fn system(&self) -> Option<String> {
        self.q.unit.dim().map(|dim| dim.system().name.clone())
    }

    /// The number type the device stores it in: `"U16"`, `"F32"` for a `Quantity`, which may hold any; a `Fixed`'s
    /// as its type names it, `"u64"`.
    #[getter]
    fn storage(&self) -> String {
        match &self.q.storage {
            Some(storage) => storage.name(),
            None => format!("{:?}", self.q.value.ty()),
        }
    }

    /// Doc lines of a unit `ww_si` doesn't know, empty otherwise.
    #[getter]
    fn docs(&self) -> Vec<String> {
        self.q.unit.docs().to_vec()
    }

    /// The value in coherent SI through the unit's scale: 3300 mV is 3.3, 90 ° is 1.5708 (rad), 20 °C is 293.15 (K).
    /// `ValueError` for a unit `ww_si` doesn't know.
    fn to_si(&self) -> PyResult<f64> {
        self.q.to_si_f64().ok_or_else(|| {
            PyValueError::new_err(format!(
                "unit {} is not known to ww_si and has no scale to SI",
                self.q.unit.name()
            ))
        })
    }

    /// The same quantity in `unit`, a unit of `ww_si` by its type name (`"Times<Newton, Second>"`, `"Meter"`) or
    /// another quantity's unit: exactly, or `ValueError`, never the number reinterpreted in another unit. 2 lbf·s in
    /// `"Times<Newton, Second>"` is `8896443230521 p(N·s)`; a pound of mass doesn't convert to a pound-force, an
    /// integer that no SI prefix holds whole is refused (convert a float for a rounded value).
    fn convert(&self, unit: &Bound<'_, PyAny>) -> PyResult<Quantity> {
        let unit = match quantity_of(unit, Some(&self.q.unit), None)? {
            Some(q) => q.unit,
            None => {
                DynUnit::from_name(&unit.extract::<String>()?).map_err(PyValueError::new_err)?
            }
        };
        let q = self.q.convert(&unit).map_err(PyValueError::new_err)?;
        Ok(q.into())
    }

    /// The value in the unit itself, without the prefix, as a float: 3.3 for 3300 mV; for a point ([Self::origin]
    /// set), the number shown in its own origin instead (25.5 for 25.5 °C, not the `Fixed`'s raw Kelvin reading,
    /// CLT-65). In another unit: divide by a quantity of it, `float(q / ww.Quantity("1 mV"))`.
    #[getter]
    fn number(&self) -> f64 {
        self.q.to_f64()
    }

    /// The number of a quantity without a dimension: 0.5 for `50 %` or for `1 V / 2 V`. `TypeError` for one with a
    /// unit, whose number depends on the unit it is asked in: write [q.number](Self::number).
    fn __float__(&self) -> PyResult<f64> {
        self.q.dimensionless().ok_or_else(|| {
            let unit = self.q.unit.name();
            let hint = match self.q.origin_name() {
                Some(origin) => format!("is a point ({origin}): write q.number for its number there"),
                None => format!(
                    "is in {unit}, not a plain number: write q.number for its number in {unit}, or divide by another \
                     quantity, e.g. float(q / Quantity(\"1\", \"{unit}\")), for its number in that one"
                ),
            };
            PyTypeError::new_err(format!("{} {hint}, q.to_si() in SI", self.q))
        })
    }

    /// The quantity as plain data for the `Quantity` of another extension module (TOOL-48), a class of its own:
    /// `(value, numerator, denominator, unit, origin, si)`, as [ww_quantity::Plain] has them.
    fn __ww_quantity__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let plain = self.q.to_plain().map_err(PyValueError::new_err)?;
        let value = numeric_to_py(py, &plain.value)?;
        let (num, den) = plain.scale;
        let data = (value, num, den, plain.unit, plain.origin, plain.si);
        Ok(data.into_pyobject(py)?.into_any())
    }

    fn __add__(&self, o: Operand<'_>) -> PyResult<Quantity> {
        result(self.q.checked_add(&*o.beside(&self.q)?))
    }

    /// `0 + q`, where `sum()` starts; no other number adds to a quantity.
    fn __radd__<'py>(slf: &Bound<'py, Self>, o: &Bound<'py, PyAny>) -> PyResult<Py<PyAny>> {
        let py = slf.py();
        if o.is_exact_instance_of::<PyInt>() && !o.is_truthy()? {
            return Ok(slf.clone().into_any().unbind());
        }
        Ok(py.NotImplemented())
    }

    fn __sub__(&self, o: Operand<'_>) -> PyResult<Quantity> {
        result(self.q.checked_sub(&*o.beside(&self.q)?))
    }

    fn __mul__(&self, o: Factor<'_>) -> PyResult<Quantity> {
        result(match o {
            Factor::Quantity(o) => self.q.checked_mul(&*o.beside(&self.q)?),
            Factor::Number(n) => self.q.checked_scale(&n.0),
        })
    }

    fn __rmul__(&self, n: Number) -> PyResult<Quantity> {
        result(self.q.checked_scale(&n.0))
    }

    fn __truediv__(&self, o: Factor<'_>) -> PyResult<Quantity> {
        result(match o {
            Factor::Quantity(o) => self.q.checked_div(&*o.beside(&self.q)?),
            Factor::Number(n) => self.q.checked_unscale(&n.0),
        })
    }

    /// `1 / q`: `1 / ww.Quantity("10 ms")` is 100 Hz.
    fn __rtruediv__(&self, n: Number) -> PyResult<Quantity> {
        let ratio = DynUnit::from_name("Ratio").map_err(PyValueError::new_err)?;
        let n = DynQuantity::new(Prefix::Unit, n.0, ratio);
        result(n.checked_div(&self.q))
    }

    fn __neg__(&self) -> PyResult<Quantity> {
        result(self.q.checked_neg())
    }

    /// The quantity itself, a point too.
    fn __pos__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __abs__(&self) -> PyResult<Quantity> {
        result(self.q.checked_abs())
    }

    /// `==` is False between two kinds of quantity; `<` and the others raise `ValueError` naming both units.
    fn __richcmp__(&self, o: Operand<'_>, op: CompareOp) -> PyResult<bool> {
        let o = o.beside(&self.q);
        match op {
            // a quantity of another module in a unit unknown here is no quantity of this one
            CompareOp::Eq => Ok(o.is_ok_and(|o| self.q.same_value(&o))),
            CompareOp::Ne => Ok(!o.is_ok_and(|o| self.q.same_value(&o))),
            _ => {
                let order = self.q.checked_cmp(&*o?).map_err(arith_err)?;
                Ok(order.is_some_and(|order| op.matches(order)))
            }
        }
    }

    fn __hash__(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.q.hash_value(&mut hasher);
        hasher.finish()
    }

    fn __str__(&self) -> String {
        self.q.to_string()
    }

    fn __repr__(&self) -> String {
        format!("Quantity({} {})", self.q, self.storage())
    }
}

/// A `Quantity` argument of an extension module's own functions: of that module, or of another one that links this
/// crate, such as the `wire_weaver` wheel (TOOL-48).
pub struct AnyQuantity(pub DynQuantity);

impl<'py> FromPyObject<'_, 'py> for AnyQuantity {
    type Error = PyErr;

    fn extract(obj: Borrowed<'_, 'py, PyAny>) -> PyResult<Self> {
        match quantity_of(&obj, None, None)? {
            Some(q) => Ok(AnyQuantity(q)),
            None => Err(PyTypeError::new_err("expected a Quantity")),
        }
    }
}

impl From<DynQuantity> for Quantity {
    fn from(q: DynQuantity) -> Self {
        Quantity {
            q,
            code: None,
            light: None,
        }
    }
}

fn result(q: Result<DynQuantity, ArithError>) -> PyResult<Quantity> {
    q.map(Quantity::from).map_err(arith_err)
}

fn arith_err(e: ArithError) -> PyErr {
    match e {
        ArithError::Units(why) => PyValueError::new_err(why),
        ArithError::DivisionByZero => PyZeroDivisionError::new_err(e.to_string()),
    }
}

/// What a quantity multiplies with and divides by.
#[derive(FromPyObject)]
enum Factor<'py> {
    Quantity(Operand<'py>),
    Number(Number),
}

/// The other quantity of an operator: one of this module, or of another extension module that links its own copy of
/// this crate (TOOL-48), told by its `__ww_quantity__`.
enum Operand<'py> {
    Own(Bound<'py, Quantity>),
    Other(Bound<'py, PyAny>),
}

impl<'py> FromPyObject<'_, 'py> for Operand<'py> {
    type Error = PyErr;

    /// Only tells what it is: an error here makes the operator `NotImplemented`.
    fn extract(obj: Borrowed<'_, 'py, PyAny>) -> PyResult<Self> {
        if let Ok(q) = obj.cast::<Quantity>() {
            return Ok(Operand::Own(q.to_owned()));
        }
        if obj.get_type().hasattr(PLAIN)? {
            return Ok(Operand::Other(obj.to_owned()));
        }
        Err(PyTypeError::new_err("not a quantity"))
    }
}

impl Operand<'_> {
    /// The quantity, its unit and origin read as those of `q` where they have the same name.
    fn beside(&self, q: &DynQuantity) -> PyResult<Cow<'_, DynQuantity>> {
        match self {
            Operand::Own(o) => Ok(Cow::Borrowed(&o.get().q)),
            Operand::Other(o) => {
                other_quantity(o, Some(&q.unit), q.origin.as_ref()).map(Cow::Owned)
            }
        }
    }
}

/// The method a `Quantity` of any extension module gives its plain data with.
const PLAIN: &str = "__ww_quantity__";

/// `obj` as a quantity: one of this module, or of another one that links this crate. `unit` and `origin` are ones the
/// other module may mean besides those of `ww_si`. `None` for anything else.
pub(crate) fn quantity_of(
    obj: &Bound<'_, PyAny>,
    unit: Option<&DynUnit>,
    origin: Option<&OriginDefOwned>,
) -> PyResult<Option<DynQuantity>> {
    match obj.extract::<Operand<'_>>() {
        Ok(Operand::Own(q)) => Ok(Some(q.get().q.clone())),
        Ok(Operand::Other(q)) => other_quantity(&q, unit, origin).map(Some),
        Err(_) => Ok(None),
    }
}

fn other_quantity(
    obj: &Bound<'_, PyAny>,
    unit: Option<&DynUnit>,
    origin: Option<&OriginDefOwned>,
) -> PyResult<DynQuantity> {
    let (value, num, den, name, origin_name, si): (Number, _, _, _, _, _) =
        obj.call_method0(PLAIN)?.extract()?;
    let plain = Plain {
        value: value.0,
        scale: (num, den),
        unit: name,
        origin: origin_name,
        si,
    };
    DynQuantity::from_plain(&plain, unit, origin).map_err(PyValueError::new_err)
}

/// A plain number: `int`, `float`, a numpy scalar or another `numbers.Real`. An array isn't one, so that numpy's own
/// operators take it element by element; nor is a `bool`.
struct Number(NumericValue);

impl<'py> FromPyObject<'_, 'py> for Number {
    type Error = PyErr;

    fn extract(obj: Borrowed<'_, 'py, PyAny>) -> PyResult<Self> {
        let number = obj.is_instance_of::<PyInt>() || obj.is_instance_of::<PyFloat>() || {
            let real = obj.py().import("numbers")?.getattr("Real")?;
            obj.is_instance(&real)?
        };
        if !number || obj.is_instance_of::<PyBool>() {
            return Err(PyTypeError::new_err("not a number"));
        }
        if let Ok(i) = obj.extract::<i128>() {
            return Ok(Number(whole_number(i)));
        }
        Ok(Number(float_number(obj.extract::<f64>()?)))
    }
}
