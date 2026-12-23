//! Python objects <-> [ValueOwned], guided by the types in an [ApiBundleOwned].
//!
//! | WireWeaver                        | Python                                                              |
//! |-----------------------------------|---------------------------------------------------------------------|
//! | `bool`                            | `bool`                                                              |
//! | integers, `UNib32`, `INib32`, `u4`, `nib` | `int` (range is checked)                                    |
//! | `f32`, `f64`                      | `float` (`int` accepted)                                            |
//! | `String`, `&str`                  | `str`                                                               |
//! | `char`                            | `str` of one character (another length is a `ValueError`)           |
//! | `EnumSet<E>`                      | `set` of variant names, `"<unknown N>"` for a newer variant (any iterable of names accepted; an unknown name is a `ValueError`) |
//! | `Vec<u8>`, `[u8; N]`              | `bytes` (`bytearray` or a list of ints accepted)                    |
//! | `Vec<T>`, `[T; N]`                | `list` (any iterable accepted)                                      |
//! | `RawUnsized` (undecoded bytes)    | `bytes` (`bytearray`, a hex `str` or a list of ints accepted)        |
//! | tuple                             | `tuple`                                                             |
//! | struct with named fields          | `dict` (dataclass, namedtuple or any object with attributes accepted)|
//! | tuple struct                      | `tuple`, a single field one is its value                            |
//! | unit struct                       | `None`                                                              |
//! | enum unit variant                 | `"Variant"`                                                         |
//! | enum variant with fields          | `{"Variant": fields}`, fields as for a struct                       |
//! | enum variant from a newer version | `"<unknown N>"` (decoded only, `N` its discriminant)                |
//! | `Option<T>`                       | `None` or `T`                                                       |
//! | `Result<T, E>`                    | `{"Ok": T}` or `{"Err": E}`                                         |
//! | `Range`, `RangeInclusive`         | `(start, end)` (`range` with step 1 accepted)                       |
//! | `Series<T>`                       | `list` of `T`, any iterable accepted (columns as numpy arrays: `decode_columns`) |
//! | `ww_si` quantity (`Volt`, ..)      | `Quantity` (a `Quantity` of the same unit, or a number in the unit itself accepted) |
//! | `exact_units::Fixed`              | `Quantity` (a `Quantity` converted exactly into its scale and storage, or the stored number accepted) |
//! | `exact_units::Point`              | `Quantity`, shown in its own origin (`Quantity.origin`, CLT-65); a `Quantity` read from the same origin writes back exactly, another origin is refused (not supported yet), a `dict` of its `coord` (its inner `Fixed`) is still accepted |
//! | `Index`, `IndexFrom1`, `Seq`      | `dict` of the number, as a struct (the number alone accepted)       |

use crate::opaque::Opaque;
use crate::quantity::{Quantity, quantity_of};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{
    PyBool, PyByteArray, PyBytes, PyDict, PyFloat, PyInt, PyList, PyRange, PySet, PyString, PyTuple,
};
use shrink_wrap::{INib32, Nibble, UNib32, UVlq32, UVlq64};
use wire_weaver_client::ww_numeric::{NumericAnyTypeOwned, NumericBaseType, NumericValue};
use wire_weaver_client::ww_self::enum_set::{
    enum_set_names, enum_set_variants, parse_unknown_bit, unknown_bit_name, unknown_bits,
};
use wire_weaver_client::ww_self::{
    ApiBundleOwned, FieldOwned, FieldsOwned, FieldsValueOwned, TypeOwned, ValueOwned,
};
use ww_quantity::{
    DynQuantity, Prefix, coded_of, fixed_of, float_number, is_any_quantity, point_of,
    stored_number, unit_of, whole_number,
};

pub(crate) fn to_value(
    obj: &Bound<'_, PyAny>,
    ty: &TypeOwned,
    bundle: &ApiBundleOwned,
) -> PyResult<ValueOwned> {
    to_value_at(obj, ty, bundle, 0)
}

/// Deepest nesting of a value [to_value] converts: a self-referential type (`Option<Box<Node>>` in `Node`) is
/// as deep as the object, which can also refer to itself (`l = []; l.append(l)`). As deep as a dynamic decoder
/// reads.
const MAX_VALUE_DEPTH: usize = wire_weaver_client::ww_self::MAX_DECODE_DEPTH;

/// `obj` as a quantity to write into `ty`, one of another extension module too: a unit or an origin of the API's own
/// is known by its name in `ty`.
fn quantity_for(
    obj: &Bound<'_, PyAny>,
    ty: &TypeOwned,
    bundle: &ApiBundleOwned,
) -> PyResult<Option<DynQuantity>> {
    if obj.is_instance_of::<Quantity>() {
        return quantity_of(obj, None, None);
    }
    let point = point_of(ty, bundle);
    let coord = point.as_ref().map_or(ty, |(_, coord)| coord);
    let unit = fixed_of(coord, bundle)
        .map(|fixed| fixed.unit)
        .or_else(|| coded_of(ty, bundle).map(|coded| coded.linear.unit))
        .or_else(|| unit_of(ty, bundle));
    quantity_of(obj, unit.as_ref(), point.as_ref().map(|(origin, _)| origin))
}

/// [to_value] of a value nested `depth` levels deep.
fn to_value_at(
    obj: &Bound<'_, PyAny>,
    ty: &TypeOwned,
    bundle: &ApiBundleOwned,
    depth: usize,
) -> PyResult<ValueOwned> {
    if obj.is_instance_of::<Opaque>() {
        return Err(PyTypeError::new_err(
            "an Opaque value can't be sent: its type has no definition on this host",
        ));
    }
    if depth >= MAX_VALUE_DEPTH {
        return Err(PyValueError::new_err(format!(
            "value is nested deeper than {MAX_VALUE_DEPTH} levels"
        )));
    }
    let ty = resolve(ty, bundle)?;
    // a value with its unit: a `ww.Quantity` (read from any quantity) brings the unit along
    if is_any_quantity(ty, bundle)
        && let Some(q) = quantity_for(obj, ty, bundle)?
    {
        return q.to_value(ty, bundle).map_err(PyValueError::new_err);
    }
    // an exact_units wrapper: a Quantity converts exactly into a Fixed or a codec's code (LVL-6), a number is what
    // it stores (CLT-54)
    if (fixed_of(ty, bundle).is_some() || coded_of(ty, bundle).is_some())
        && let Some(q) = quantity_for(obj, ty, bundle)?
    {
        return q.to_value(ty, bundle).map_err(PyValueError::new_err);
    }
    // a Point: a Quantity read from the same origin writes back exactly, the offset cancelling (CLT-65); any other
    // origin needs the affine between them and is refused by to_value, naming it
    if point_of(ty, bundle).is_some()
        && let Some(q) = quantity_for(obj, ty, bundle)?
    {
        return q.to_value(ty, bundle).map_err(PyValueError::new_err);
    }
    if (obj.is_instance_of::<PyInt>() && !obj.is_instance_of::<PyBool>())
        || obj.is_instance_of::<PyFloat>()
    {
        let text = obj.str()?.to_string();
        if let Some(value) = stored_number(&text, ty, bundle) {
            return value.map_err(PyValueError::new_err);
        }
    }
    // text is no number: name what a number with a unit takes, rather than its struct's fields
    if obj.is_instance_of::<PyString>()
        && (fixed_of(ty, bundle).is_some()
            || coded_of(ty, bundle).is_some()
            || point_of(ty, bundle).is_some())
    {
        return Err(PyTypeError::new_err(format!(
            "{}: expected a ww.Quantity or a number, got str (ww.Quantity({:?}) reads text)",
            type_name(ty, bundle),
            obj.str()?.to_string()
        )));
    }
    if let Some(unit) = unit_of(ty, bundle) {
        let q = if let Some(q) = quantity_for(obj, ty, bundle)? {
            Some(q)
        } else if obj.is_instance_of::<PyInt>() && !obj.is_instance_of::<PyBool>() {
            let n: i64 = obj.extract()?;
            Some(DynQuantity::new(Prefix::Unit, whole_number(n.into()), unit))
        } else if obj.is_instance_of::<PyFloat>() {
            Some(DynQuantity::new(
                Prefix::Unit,
                float_number(obj.extract()?),
                unit,
            ))
        } else {
            None
        };
        if let Some(q) = q {
            return q.to_value(ty, bundle).map_err(PyValueError::new_err);
        }
    }
    let expected = || {
        PyTypeError::new_err(format!(
            "expected {}, got {}: {}",
            type_name(ty, bundle),
            obj.get_type()
                .name()
                .map(|n| n.to_string())
                .unwrap_or_default(),
            obj.repr().map(|r| r.to_string()).unwrap_or_default()
        ))
    };
    Ok(match ty {
        TypeOwned::Bool => {
            let b = obj.cast::<PyBool>().map_err(|_| expected())?;
            ValueOwned::Bool(b.is_true())
        }
        TypeOwned::Char => {
            let s = obj.cast::<PyString>().map_err(|_| expected())?;
            let s = s.to_str()?;
            let mut chars = s.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => ValueOwned::Char(c),
                _ => {
                    return Err(PyValueError::new_err(format!(
                        "expected a str of one character, got {} characters: {s:?}",
                        s.chars().count()
                    )));
                }
            }
        }
        TypeOwned::EnumSet(item) => enum_set_from_py(obj, item, bundle)?,
        TypeOwned::NumericAny(any) => ValueOwned::Numeric(to_numeric(obj, numeric_base(any))?),
        TypeOwned::String => {
            let s = obj.cast::<PyString>().map_err(|_| expected())?;
            ValueOwned::String(s.to_str()?.to_string())
        }
        TypeOwned::MaxLen { max_len, ty: inner } => {
            let value = to_value_at(obj, inner, bundle, depth + 1)?;
            let len = match &value {
                ValueOwned::String(s) => s.len(),
                ValueOwned::Vec(items) | ValueOwned::Array(items) => items.len(),
                _ => 0,
            };
            let max_len = max_len
                .fixed()
                .map_err(|e| PyTypeError::new_err(e.to_string()))?;
            if len > max_len as usize {
                return Err(PyValueError::new_err(format!(
                    "{len} elements, at most {max_len} allowed (bytes for a string)"
                )));
            }
            value
        }
        // the bytes of a value the model doesn't name (a typed detail on the protocol, STD-138)
        TypeOwned::RawUnsized => ValueOwned::Raw(raw_bytes(obj).map_err(|e| {
            if e.is_instance_of::<PyTypeError>(obj.py()) {
                expected()
            } else {
                e
            }
        })?),
        TypeOwned::Vec(inner) => {
            ValueOwned::Vec(to_items(obj, inner, bundle, depth).map_err(|e| {
                if e.is_instance_of::<PyTypeError>(obj.py()) && !is_iterable(obj) {
                    expected()
                } else {
                    e
                }
            })?)
        }
        TypeOwned::Array { len, ty: inner } => {
            let len = len
                .fixed()
                .map_err(|e| PyTypeError::new_err(e.to_string()))?;
            let items = to_items(obj, inner, bundle, depth)?;
            if items.len() != len as usize {
                return Err(PyValueError::new_err(format!(
                    "expected {len} elements, got {}",
                    items.len()
                )));
            }
            ValueOwned::Array(items)
        }
        TypeOwned::Tuple(types) => {
            let items = sequence(obj).ok_or_else(expected)?;
            if items.len() != types.len() {
                return Err(PyValueError::new_err(format!(
                    "expected a tuple of {} elements, got {}",
                    types.len(),
                    items.len()
                )));
            }
            let values = items
                .iter()
                .zip(types)
                .map(|(item, ty)| to_value_at(item, ty, bundle, depth + 1))
                .collect::<PyResult<_>>()?;
            ValueOwned::Tuple(values)
        }
        TypeOwned::Struct(item_struct) => ValueOwned::Struct {
            fields: to_fields(obj, &item_struct.fields, &item_struct.ident, bundle, depth)?,
        },
        TypeOwned::Enum(item_enum) => {
            let (variant, payload) = if let Ok(name) = obj.cast::<PyString>() {
                (name.to_str()?.to_string(), None)
            } else if let Ok(dict) = obj.cast::<PyDict>()
                && dict.len() == 1
            {
                let (k, v) = dict.iter().next().expect("one item");
                let name = k.cast::<PyString>().map_err(|_| expected())?;
                (name.to_str()?.to_string(), Some(v))
            } else {
                return Err(expected());
            };
            let Some(def) = item_enum.variants.iter().find(|v| v.ident == variant) else {
                let names: Vec<_> = item_enum
                    .variants
                    .iter()
                    .map(|v| v.ident.as_str())
                    .collect();
                return Err(PyValueError::new_err(format!(
                    "{} has no variant '{variant}', expected one of: {}",
                    item_enum.ident,
                    names.join(", ")
                )));
            };
            let path = format!("{}::{}", item_enum.ident, def.ident);
            let fields = match (&def.fields, payload) {
                (FieldsOwned::Unit, None) => FieldsValueOwned::Unit,
                (_, Some(payload)) => to_fields(&payload, &def.fields, &path, bundle, depth)?,
                (_, None) => {
                    return Err(PyValueError::new_err(format!(
                        "{path} has fields, pass {{\"{variant}\": fields}}"
                    )));
                }
            };
            ValueOwned::Enum { variant, fields }
        }
        TypeOwned::Option { some_ty } => {
            if obj.is_none() {
                ValueOwned::Option(None)
            } else {
                ValueOwned::Option(Some(Box::new(to_value_at(
                    obj,
                    some_ty,
                    bundle,
                    depth + 1,
                )?)))
            }
        }
        TypeOwned::Result { ok_ty, err_ty } => {
            let dict = obj.cast::<PyDict>().map_err(|_| expected())?;
            if dict.len() != 1 {
                return Err(expected());
            }
            if let Some(v) = dict.get_item("Ok")? {
                ValueOwned::Result(Ok(Box::new(to_value_at(&v, ok_ty, bundle, depth + 1)?)))
            } else if let Some(v) = dict.get_item("Err")? {
                ValueOwned::Result(Err(Box::new(to_value_at(&v, err_ty, bundle, depth + 1)?)))
            } else {
                return Err(expected());
            }
        }
        TypeOwned::Box(inner) => to_value_at(obj, inner, bundle, depth + 1)?,
        TypeOwned::Range(base) => {
            let (start, end) = to_bounds(obj, base, true).ok_or_else(expected)??;
            ValueOwned::Range(start..end)
        }
        TypeOwned::RangeInclusive(base) => {
            let (start, end) = to_bounds(obj, base, false).ok_or_else(expected)??;
            ValueOwned::RangeInclusive(start..=end)
        }
        TypeOwned::Series(inner) => {
            ValueOwned::Vec(to_items(obj, inner, bundle, depth).map_err(|e| {
                if e.is_instance_of::<PyTypeError>(obj.py()) && !is_iterable(obj) {
                    expected()
                } else {
                    e
                }
            })?)
        }
        TypeOwned::Flag
        | TypeOwned::OutOfLine { .. }
        | TypeOwned::Instance { .. }
        | TypeOwned::Param(_) => {
            return Err(PyTypeError::new_err(format!("unsupported type {ty:?}")));
        }
    })
}

fn to_items(
    obj: &Bound<'_, PyAny>,
    inner: &TypeOwned,
    bundle: &ApiBundleOwned,
    depth: usize,
) -> PyResult<Vec<ValueOwned>> {
    if is_u8(inner, bundle) {
        if let Ok(b) = obj.cast::<PyBytes>() {
            return Ok(bytes_value(b.as_bytes()));
        }
        if let Ok(b) = obj.cast::<PyByteArray>() {
            return Ok(bytes_value(&b.to_vec()));
        }
    }
    if obj.is_instance_of::<PyString>() {
        return Err(PyTypeError::new_err("expected a list, got str"));
    }
    obj.try_iter()?
        .map(|item| to_value_at(&item?, inner, bundle, depth + 1))
        .collect()
}

/// The bytes of a `RawUnsized` value: `bytes`, `bytearray`, a hex `str` as `ww_json` writes it (parsed by
/// `bytes.fromhex`) or a list of ints.
fn raw_bytes(obj: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
    if let Ok(b) = obj.cast::<PyBytes>() {
        return Ok(b.as_bytes().to_vec());
    }
    if let Ok(b) = obj.cast::<PyByteArray>() {
        return Ok(b.to_vec());
    }
    if let Ok(s) = obj.cast::<PyString>() {
        let parsed = obj
            .py()
            .get_type::<PyBytes>()
            .call_method1("fromhex", (s,))?;
        return Ok(parsed.cast::<PyBytes>()?.as_bytes().to_vec());
    }
    obj.try_iter()?.map(|item| item?.extract::<u8>()).collect()
}

fn bytes_value(bytes: &[u8]) -> Vec<ValueOwned> {
    bytes
        .iter()
        .map(|b| ValueOwned::Numeric(NumericValue::U8(*b)))
        .collect()
}

fn to_fields(
    obj: &Bound<'_, PyAny>,
    defs: &FieldsOwned,
    path: &str,
    bundle: &ApiBundleOwned,
    depth: usize,
) -> PyResult<FieldsValueOwned> {
    Ok(match defs {
        FieldsOwned::Named(defs) => {
            let dict = as_dict(obj).ok_or_else(|| {
                PyTypeError::new_err(format!(
                    "{path}: expected a dict with fields {}",
                    field_names(defs)
                ))
            })?;
            let mut values = vec![];
            for (k, v) in dict.iter() {
                let name = k
                    .cast::<PyString>()
                    .map_err(|_| PyTypeError::new_err(format!("{path}: field names must be str")))?
                    .to_str()?
                    .to_string();
                let Some(def) = defs
                    .iter()
                    .find(|d| d.ident.as_deref() == Some(&name) && !d.is_flag())
                else {
                    return Err(PyValueError::new_err(format!(
                        "{path} has no field '{name}', expected: {}",
                        field_names(defs)
                    )));
                };
                let value = to_value_at(&v, &def.ty, bundle, depth + 1)
                    .map_err(|e| prefix_err(obj.py(), e, &format!("{path}.{name}")))?;
                values.push((name, value));
            }
            // missing Option and default fields are filled in during serialization
            FieldsValueOwned::Named(values)
        }
        FieldsOwned::Unnamed(defs) => {
            let items = match sequence(obj) {
                Some(items) if defs.len() != 1 || obj.is_instance_of::<PyTuple>() => items,
                // single field: the value itself
                _ if defs.len() == 1 => vec![obj.clone()],
                _ => {
                    return Err(PyTypeError::new_err(format!(
                        "{path}: expected a tuple of {} fields",
                        defs.len()
                    )));
                }
            };
            if items.len() != defs.len() {
                return Err(PyValueError::new_err(format!(
                    "{path}: expected {} fields, got {}",
                    defs.len(),
                    items.len()
                )));
            }
            let mut values = vec![];
            for (idx, (item, def)) in items.iter().zip(defs).enumerate() {
                values.push(
                    to_value_at(item, &def.ty, bundle, depth + 1)
                        .map_err(|e| prefix_err(obj.py(), e, &format!("{path}.{idx}")))?,
                );
            }
            FieldsValueOwned::Unnamed(values)
        }
        FieldsOwned::Unit => {
            if !obj.is_none() {
                return Err(PyTypeError::new_err(format!(
                    "{path} has no fields, pass None"
                )));
            }
            FieldsValueOwned::Unit
        }
    })
}

pub(crate) fn prefix_err(py: Python<'_>, e: PyErr, path: &str) -> PyErr {
    let msg = format!("{path}: {}", e.value(py));
    if e.is_instance_of::<PyTypeError>(py) {
        PyTypeError::new_err(msg)
    } else if e.is_instance_of::<PyValueError>(py) {
        PyValueError::new_err(msg)
    } else {
        e
    }
}

/// dict, or dataclass / namedtuple / plain object turned into one.
fn as_dict<'py>(obj: &Bound<'py, PyAny>) -> Option<Bound<'py, PyDict>> {
    if let Ok(dict) = obj.cast::<PyDict>() {
        return Some(dict.clone());
    }
    if let Ok(d) = obj.call_method0("_asdict")
        && let Ok(d) = d.cast_into::<PyDict>()
    {
        return Some(d);
    }
    if obj.hasattr("__dataclass_fields__").unwrap_or(false) {
        let dataclasses = obj.py().import("dataclasses").ok()?;
        return dataclasses
            .call_method1("asdict", (obj,))
            .ok()?
            .cast_into::<PyDict>()
            .ok();
    }
    obj.getattr("__dict__").ok()?.cast_into::<PyDict>().ok()
}

fn sequence<'py>(obj: &Bound<'py, PyAny>) -> Option<Vec<Bound<'py, PyAny>>> {
    if let Ok(t) = obj.cast::<PyTuple>() {
        return Some(t.iter().collect());
    }
    if let Ok(l) = obj.cast::<PyList>() {
        return Some(l.iter().collect());
    }
    None
}

fn is_iterable(obj: &Bound<'_, PyAny>) -> bool {
    obj.try_iter().is_ok()
}

type Bounds = (NumericValue, NumericValue);

fn to_bounds(
    obj: &Bound<'_, PyAny>,
    base: &NumericBaseType,
    allow_range: bool,
) -> Option<PyResult<Bounds>> {
    if allow_range && let Ok(r) = obj.cast::<PyRange>() {
        let step: i64 = r.getattr("step").ok()?.extract().ok()?;
        if step != 1 {
            return Some(Err(PyValueError::new_err(
                "only ranges with step 1 are supported",
            )));
        }
        let start = r.getattr("start").ok()?;
        let stop = r.getattr("stop").ok()?;
        return Some(to_numeric(&start, base).and_then(|s| Ok((s, to_numeric(&stop, base)?))));
    }
    let items = sequence(obj)?;
    if items.len() != 2 {
        return None;
    }
    Some(to_numeric(&items[0], base).and_then(|s| Ok((s, to_numeric(&items[1], base)?))))
}

fn to_numeric(obj: &Bound<'_, PyAny>, base: &NumericBaseType) -> PyResult<NumericValue> {
    use NumericBaseType as B;
    use NumericValue as V;
    if matches!(base, B::F32 | B::F64) {
        if !(obj.is_instance_of::<PyFloat>() || obj.is_instance_of::<PyInt>())
            || obj.is_instance_of::<PyBool>()
        {
            return Err(PyTypeError::new_err(format!(
                "expected float, got {}",
                obj.repr()?
            )));
        }
        let v: f64 = obj.extract()?;
        return Ok(match base {
            B::F32 => V::F32(v as f32),
            _ => V::F64(v),
        });
    }
    if !obj.is_instance_of::<PyInt>() || obj.is_instance_of::<PyBool>() {
        return Err(PyTypeError::new_err(format!(
            "expected int ({}), got {}",
            numeric_name(base),
            obj.repr()?
        )));
    }
    let out_of_range = || {
        PyValueError::new_err(format!(
            "{} is out of range for {}",
            obj.repr().map(|r| r.to_string()).unwrap_or_default(),
            numeric_name(base)
        ))
    };
    if matches!(base, B::U128) {
        return Ok(V::U128(obj.extract().map_err(|_| out_of_range())?));
    }
    let v: i128 = obj.extract().map_err(|_| out_of_range())?;
    macro_rules! int {
        ($t:ty) => {
            <$t>::try_from(v).map_err(|_| out_of_range())?
        };
    }
    Ok(match base {
        B::Nibble => V::Nibble(Nibble::new(int!(u8)).ok_or_else(out_of_range)?),
        B::U8 => V::U8(int!(u8)),
        B::U16 => V::U16(int!(u16)),
        B::U32 => V::U32(int!(u32)),
        B::UNib32 => V::UNib32(UNib32(int!(u32))),
        B::UVlq32 => V::UVlq32(UVlq32(int!(u32))),
        B::UVlq64 => V::UVlq64(UVlq64(int!(u64))),
        B::U64 => V::U64(int!(u64)),
        B::I8 => V::I8(int!(i8)),
        B::I16 => V::I16(int!(i16)),
        B::I32 => V::I32(int!(i32)),
        B::INib32 => V::INib32(INib32(int!(i32))),
        B::I64 => V::I64(int!(i64)),
        B::I128 => V::I128(v),
        B::UB(bits) => {
            let bits = bits.0;
            if v < 0 || (bits < 64 && v >= 1i128 << bits) {
                return Err(out_of_range());
            }
            match bits {
                0..=8 => V::U8(v as u8),
                9..=16 => V::U16(v as u16),
                17..=32 => V::U32(v as u32),
                _ => V::U64(v as u64),
            }
        }
        B::IB(bits) => {
            let bits = bits.0;
            if v < -(1i128 << (bits - 1)) || v >= 1i128 << (bits - 1) {
                return Err(out_of_range());
            }
            match bits {
                0..=8 => V::I8(v as i8),
                9..=16 => V::I16(v as i16),
                17..=32 => V::I32(v as i32),
                _ => V::I64(v as i64),
            }
        }
        other => {
            return Err(PyTypeError::new_err(format!(
                "numeric type {other:?} is not supported yet"
            )));
        }
    })
}

pub(crate) fn to_py<'py>(
    py: Python<'py>,
    value: &ValueOwned,
    ty: &TypeOwned,
    bundle: &ApiBundleOwned,
) -> PyResult<Bound<'py, PyAny>> {
    let ty = resolve(ty, bundle)?;
    if let Some(q) = DynQuantity::from_value(value, ty, bundle) {
        // a codec's code (LVL-6): the one number of the transparent `Coded`
        let coded = coded_of(ty, bundle);
        let code = match (&coded, value) {
            (
                Some(_),
                ValueOwned::Struct {
                    fields: FieldsValueOwned::Named(f),
                },
            ) => match f.first() {
                Some((_, ValueOwned::Numeric(n))) => n.to_i128(),
                _ => None,
            },
            _ => None,
        };
        let light = coded.zip(code).and_then(|(c, raw)| c.light(raw));
        return Ok(Bound::new(py, Quantity { q, code, light })?.into_any());
    }
    Ok(match (value, ty) {
        (_, TypeOwned::MaxLen { ty: inner, .. }) => to_py(py, value, inner, bundle)?,
        (ValueOwned::Bool(b), _) => PyBool::new(py, *b).to_owned().into_any(),
        (ValueOwned::Numeric(n), _) => numeric_to_py(py, n)?,
        (ValueOwned::String(s), _) => PyString::new(py, s).into_any(),
        (ValueOwned::Char(c), _) => PyString::new(py, c.encode_utf8(&mut [0; 4])).into_any(),
        (ValueOwned::EnumSet(mask), TypeOwned::EnumSet(item)) => {
            let variants = enum_set_variants(item, bundle)
                .map_err(|e| PyValueError::new_err(format!("{e:#}")))?;
            let (names, unknown) = enum_set_names(&variants, *mask);
            let names = names
                .into_iter()
                .map(str::to_owned)
                .chain(unknown_bits(unknown).map(unknown_bit_name));
            PySet::new(py, names)?.into_any()
        }
        (ValueOwned::Raw(bytes), _) => PyBytes::new(py, bytes).into_any(),
        (ValueOwned::Vec(items), TypeOwned::Vec(inner))
        | (ValueOwned::Array(items), TypeOwned::Array { ty: inner, .. }) => {
            if is_u8(inner, bundle) {
                let bytes: Vec<u8> = items
                    .iter()
                    .map(|v| match v {
                        ValueOwned::Numeric(NumericValue::U8(b)) => Ok(*b),
                        other => Err(PyTypeError::new_err(format!("expected u8, got {other:?}"))),
                    })
                    .collect::<PyResult<_>>()?;
                PyBytes::new(py, &bytes).into_any()
            } else {
                let items = items
                    .iter()
                    .map(|v| to_py(py, v, inner, bundle))
                    .collect::<PyResult<Vec<_>>>()?;
                PyList::new(py, items)?.into_any()
            }
        }
        (ValueOwned::Vec(items), TypeOwned::Series(inner)) => {
            let items = items
                .iter()
                .map(|v| to_py(py, v, inner, bundle))
                .collect::<PyResult<Vec<_>>>()?;
            PyList::new(py, items)?.into_any()
        }
        (ValueOwned::Tuple(items), TypeOwned::Tuple(types)) => {
            let items = items
                .iter()
                .zip(types)
                .map(|(v, ty)| to_py(py, v, ty, bundle))
                .collect::<PyResult<Vec<_>>>()?;
            PyTuple::new(py, items)?.into_any()
        }
        (ValueOwned::Struct { fields }, TypeOwned::Struct(item_struct)) => {
            fields_to_py(py, fields, &item_struct.fields, bundle)?
        }
        // a variant from a newer version, its fields skipped (SW-16): its name, as the dynamic decoder gives it
        (ValueOwned::Enum { variant, fields }, TypeOwned::Enum(item_enum))
            if matches!(fields, FieldsValueOwned::Unit)
                && variant.starts_with("<unknown ")
                && !item_enum.variants.iter().any(|v| &v.ident == variant) =>
        {
            PyString::new(py, variant).into_any()
        }
        (ValueOwned::Enum { variant, fields }, TypeOwned::Enum(item_enum)) => {
            let def = item_enum
                .variants
                .iter()
                .find(|v| &v.ident == variant)
                .ok_or_else(|| PyValueError::new_err(format!("unknown variant {variant}")))?;
            if matches!(fields, FieldsValueOwned::Unit) {
                PyString::new(py, variant).into_any()
            } else {
                let dict = PyDict::new(py);
                dict.set_item(variant, fields_to_py(py, fields, &def.fields, bundle)?)?;
                dict.into_any()
            }
        }
        (ValueOwned::Option(v), TypeOwned::Option { some_ty }) => match v {
            Some(v) => to_py(py, v, some_ty, bundle)?,
            None => py.None().into_bound(py),
        },
        (ValueOwned::Result(r), TypeOwned::Result { ok_ty, err_ty }) => {
            let dict = PyDict::new(py);
            match r {
                Ok(v) => dict.set_item("Ok", to_py(py, v, ok_ty, bundle)?)?,
                Err(e) => dict.set_item("Err", to_py(py, e, err_ty, bundle)?)?,
            }
            dict.into_any()
        }
        (value, TypeOwned::Box(inner)) => to_py(py, value, inner, bundle)?,
        (ValueOwned::Range(r), _) => PyTuple::new(
            py,
            [numeric_to_py(py, &r.start)?, numeric_to_py(py, &r.end)?],
        )?
        .into_any(),
        (ValueOwned::RangeInclusive(r), _) => PyTuple::new(
            py,
            [numeric_to_py(py, r.start())?, numeric_to_py(py, r.end())?],
        )?
        .into_any(),
        (ValueOwned::Opaque(opaque), _) => Bound::new(py, Opaque::of(opaque))?.into_any(),
        (value, ty) => {
            return Err(PyTypeError::new_err(format!(
                "value {value:?} does not match type {}",
                type_name(ty, bundle)
            )));
        }
    })
}

fn fields_to_py<'py>(
    py: Python<'py>,
    fields: &FieldsValueOwned,
    defs: &FieldsOwned,
    bundle: &ApiBundleOwned,
) -> PyResult<Bound<'py, PyAny>> {
    let def_ty = |defs: &[&FieldOwned], idx: usize| -> PyResult<TypeOwned> {
        defs.get(idx)
            .map(|d| d.ty.clone())
            .ok_or_else(|| PyValueError::new_err("more fields than defined"))
    };
    Ok(match (fields, defs) {
        (FieldsValueOwned::Named(values), FieldsOwned::Named(defs)) => {
            // relocated flags are not in the value
            let defs: Vec<_> = defs.iter().filter(|d| !d.is_flag()).collect();
            let dict = PyDict::new(py);
            for (idx, (name, value)) in values.iter().enumerate() {
                dict.set_item(name, to_py(py, value, &def_ty(&defs, idx)?, bundle)?)?;
            }
            dict.into_any()
        }
        (FieldsValueOwned::Unnamed(values), FieldsOwned::Unnamed(defs)) => {
            let defs: Vec<_> = defs.iter().collect();
            let items = values
                .iter()
                .enumerate()
                .map(|(idx, v)| to_py(py, v, &def_ty(&defs, idx)?, bundle))
                .collect::<PyResult<Vec<_>>>()?;
            if items.len() == 1 {
                items.into_iter().next().expect("one item")
            } else {
                PyTuple::new(py, items)?.into_any()
            }
        }
        (FieldsValueOwned::Unit, _) => py.None().into_bound(py),
        _ => return Err(PyTypeError::new_err("fields do not match their definition")),
    })
}

pub(crate) fn numeric_to_py<'py>(py: Python<'py>, n: &NumericValue) -> PyResult<Bound<'py, PyAny>> {
    use NumericValue as V;
    Ok(match n {
        V::Nibble(v) => v.value().into_pyobject(py)?.into_any(),
        V::U8(v) => v.into_pyobject(py)?.into_any(),
        V::U16(v) => v.into_pyobject(py)?.into_any(),
        V::U32(v) | V::UNib32(UNib32(v)) | V::UVlq32(UVlq32(v)) => v.into_pyobject(py)?.into_any(),
        V::UVlq64(UVlq64(v)) => v.into_pyobject(py)?.into_any(),
        V::U64(v) => v.into_pyobject(py)?.into_any(),
        V::U128(v) => v.into_pyobject(py)?.into_any(),
        V::I8(v) => v.into_pyobject(py)?.into_any(),
        V::I16(v) => v.into_pyobject(py)?.into_any(),
        V::I32(v) | V::INib32(INib32(v)) => v.into_pyobject(py)?.into_any(),
        V::I64(v) => v.into_pyobject(py)?.into_any(),
        V::I128(v) => v.into_pyobject(py)?.into_any(),
        V::F32(v) => (*v as f64).into_pyobject(py)?.into_any(),
        V::F64(v) => v.into_pyobject(py)?.into_any(),
        other => {
            return Err(PyTypeError::new_err(format!(
                "numeric value {other:?} is not supported yet"
            )));
        }
    })
}

fn resolve<'a>(ty: &'a TypeOwned, bundle: &'a ApiBundleOwned) -> PyResult<&'a TypeOwned> {
    ty.get_in_line(bundle)
        .map_err(|e| PyValueError::new_err(format!("{e:#}")))
}

pub(crate) fn is_u8(ty: &TypeOwned, bundle: &ApiBundleOwned) -> bool {
    matches!(
        ty.get_in_line(bundle),
        Ok(TypeOwned::NumericAny(NumericAnyTypeOwned::Base(
            NumericBaseType::U8
        )))
    )
}

pub(crate) fn numeric_base(any: &NumericAnyTypeOwned) -> &NumericBaseType {
    match any {
        NumericAnyTypeOwned::Base(base)
        | NumericAnyTypeOwned::SubType { base, .. }
        | NumericAnyTypeOwned::ShiftScale { base, .. } => base,
    }
}

fn numeric_name(base: &NumericBaseType) -> String {
    match base {
        NumericBaseType::UB(bits) => format!("u{}", bits.0),
        NumericBaseType::IB(bits) => format!("i{}", bits.0),
        other => format!("{other:?}").to_lowercase(),
    }
}

pub(crate) fn type_name(ty: &TypeOwned, bundle: &ApiBundleOwned) -> String {
    ty.human_name(false, bundle)
        .unwrap_or_else(|_| format!("{ty:?}"))
}

fn field_names(defs: &[FieldOwned]) -> String {
    defs.iter()
        .filter(|d| !d.is_flag())
        .filter_map(|d| d.ident.as_deref())
        .collect::<Vec<_>>()
        .join(", ")
}

/// A common error (STD-16) as `RemoteError.common` shows it: a unit variant as its name, one with fields as
/// `{"Name": {"field": value}}`, the shape every enum value has in Python. A text detail is a `str`, a typed one
/// its value of the device's detail type, as every enum value (`"Leds"`, `{"Held": {"by": ..}}`), or the `bytes` of
/// it when the device declares no detail type or its bytes are not of it (CLT-93).
pub(crate) fn common_to_py(
    py: Python<'_>,
    c: &ww_error::RawCommonErrorOwned,
    reply: Option<&wire_weaver_client::CommonReply>,
) -> Py<PyAny> {
    use pyo3::IntoPyObjectExt;
    use ww_error::CommonErrorOwned as C;
    let unit = |name: &str| PyString::new(py, name).into_any().unbind();
    let named = |name: &str, fields: &[(&str, Py<PyAny>)]| -> Py<PyAny> {
        let inner = PyDict::new(py);
        let dict = PyDict::new(py);
        for (k, v) in fields {
            // a fresh dict takes any key
            _ = inner.set_item(*k, v);
        }
        _ = dict.set_item(name, inner);
        dict.into_any().unbind()
    };
    let s = |d: &ww_error::DetailOwned<ww_error::RawDetailOwned>| match d {
        ww_error::DetailOwned::Text(text) => PyString::new(py, text).into_any().unbind(),
        ww_error::DetailOwned::Typed(raw) => reply
            .and_then(|r| r.decode_detail(raw))
            .and_then(|d| to_py(py, &d.value, &d.ty, &d.bundle).ok())
            .map(Bound::unbind)
            .unwrap_or_else(|| PyBytes::new(py, &raw.0).into_any().unbind()),
    };
    match c {
        C::Unsupported => unit("Unsupported"),
        C::InvalidArgument { arg, reason } => named(
            "InvalidArgument",
            &[
                (
                    "arg",
                    arg.get().into_py_any(py).unwrap_or_else(|_| py.None()),
                ),
                ("reason", s(reason)),
            ],
        ),
        C::InUse { by } => named("InUse", &[("by", s(by))]),
        C::Busy => unit("Busy"),
        C::WrongState { reason } => named("WrongState", &[("reason", s(reason))]),
        C::NoPower { rail } => named("NoPower", &[("rail", s(rail))]),
        C::Refused { reason } => named("Refused", &[("reason", s(reason))]),
        C::Timeout => unit("Timeout"),
        C::Fault { code } => named(
            "Fault",
            &[("code", code.into_py_any(py).unwrap_or_else(|_| py.None()))],
        ),
        C::Unknown(n) => unit(&format!("<unknown {n}>")),
    }
}

/// A set of enum variants from any iterable of names (a `str` is refused, not read as its characters): a name the
/// enum doesn't have is a `ValueError`, as for an enum, unless it is `<unknown N>`.
fn enum_set_from_py(
    obj: &Bound<'_, PyAny>,
    item: &TypeOwned,
    bundle: &ApiBundleOwned,
) -> PyResult<ValueOwned> {
    let variants =
        enum_set_variants(item, bundle).map_err(|e| PyValueError::new_err(format!("{e:#}")))?;
    let expected = || {
        PyTypeError::new_err(format!(
            "expected a set of variant names, got {}",
            obj.repr().map(|r| r.to_string()).unwrap_or_default()
        ))
    };
    if obj.is_instance_of::<PyString>() {
        return Err(expected());
    }
    let mut mask = 0u32;
    for name in obj.try_iter().map_err(|_| expected())? {
        let name = name?;
        let name = name.cast::<PyString>().map_err(|_| expected())?;
        let name = name.to_str()?;
        let bit = variants
            .iter()
            .find(|v| v.ident == name)
            .map(|v| v.discriminant)
            .or_else(|| parse_unknown_bit(name))
            .ok_or_else(|| {
                let names: Vec<_> = variants.iter().map(|v| v.ident).collect();
                PyValueError::new_err(format!(
                    "{} has no variant '{name}', expected one of: {}",
                    item.human_name(false, bundle).unwrap_or_default(),
                    names.join(", ")
                ))
            })?;
        mask |= 1 << bit;
    }
    Ok(ValueOwned::EnumSet(mask))
}
