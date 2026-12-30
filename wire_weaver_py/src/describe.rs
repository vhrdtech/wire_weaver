//! The calls and types of an API as plain data (TOOL-47): what a program that writes Python code for an API, such as
//! a generator of `.pyi` stubs, reads. Only `dict`, `list`, `str`, `int`, `float`, `bool` and `None`, so
//! `json.dumps` takes the result.
//!
//! An item (a level's `items`) has `kind`, `name`, `doc`, `effects`, `labels`, `since`, `array`, `index`, `optional`,
//! `omitted` and what its kind adds:
//!
//! | `kind` | Adds |
//! |---|---|
//! | `level` | `trait`, `items`; for an array the items of one element |
//! | `keys` | `trait`, `items`, `of`: the array whose elements it finds, `key`: the key's type |
//! | `mount` | `trait`, `items`, `expects`: the crate of the API expected there, `mounted` |
//! | `method` | `args`, `returns`, `error`, `errors` |
//! | `property` | `type`, `access` (`const`, `ro`, `rw`, `wo`), `observe`, `error`, `errors` of a write |
//! | `stream` | `type` of an item, `delivery` (`plain`, `counted`, `reliable`), `batched`, `args`, `returns`, `error`, `errors` |
//! | `sink` | `type` of an item, `credit` |
//!
//! `mounted`, also of a slot described by itself, is the API mounted there now: its `crate` and `version`, and what
//! `describe()` gives of its root, with `types` of its own. `None` for an empty slot, without a device, and for the
//! elements of an array, which are described one by one: `dev.ext["name"].describe()`.
//!
//! A type has `kind` and `name`, its Rust name, and what its kind adds. How a value of it looks in Python is the
//! table of [`convert`](crate::convert):
//!
//! | `kind` | Adds |
//! |---|---|
//! | `bool`, `int`, `float`, `char` | nothing |
//! | `str`, `bytes` | `len`, `max_len` |
//! | `list` | `item`, `len`, `max_len` |
//! | `tuple` | `items` |
//! | `option` | `item` |
//! | `result` | `ok`, `err` |
//! | `range` | `item`, `inclusive` |
//! | `set` | `item`, the enum of its variants |
//! | `quantity` | `form` (`fixed`, `point`, `coded`, `prefixed`, `any`), `unit`, `unit_name`, `symbol`, `prefix`, `storage`, `min`, `max`, `origin` |
//! | `count` | `form` (`Index`, `IndexFrom1`, `Seq`), `of`, `storage`, `min`, `max`, `ref`: its `dict` form |
//! | `ref` | `ref`: the key of its definition in `types` |
//! | `opaque` | nothing: this host has no definition of it |

use crate::convert::type_name;
use crate::{Conn, client_err, mount};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use std::collections::HashMap;
use std::sync::Arc;
use wire_weaver_client::ww_numeric::NumericBaseType;
use wire_weaver_client::ww_self::units::{Bound as End, NumBounds, Wrapper, wrapper_of};
use wire_weaver_client::ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ArgumentOwned, Batching, Delivery, FieldOwned,
    FieldsOwned, Length, MAX_DECODE_DEPTH, Multiplicity, PropertyAccess, TypeOwned, ValueOwned,
    errors, expr, units,
};
use wire_weaver_client::{DynResource, DynResourceKind};
use ww_quantity::{
    FixedType, coded_of, count_of, expr::to_expr, fixed_of, is_any_quantity, point_of, unit_of,
};

/// `res`, the API root or a level, as data: `trait`, `doc`, `path`, `items` and `types`, the definitions its types
/// refer to by key. What is mounted in its slots is asked for on `conn`.
pub(crate) fn describe<'py>(
    py: Python<'py>,
    res: &DynResource,
    conn: Option<&Arc<Conn>>,
) -> PyResult<Bound<'py, PyDict>> {
    let mut d = Describer {
        py,
        conn,
        bundle: res.bundle(),
        types: PyDict::new(py),
        keys: HashMap::new(),
    };
    let out = PyDict::new(py);
    out.set_item("path", res.path())?;
    d.level(&out, res)?;
    if let DynResourceKind::Level(level) = res.kind().map_err(client_err)? {
        out.set_item("doc", doc(&level.docs))?;
    }
    out.set_item("types", d.types)?;
    Ok(out)
}

/// Doc lines as one text, as `help()` shows them.
fn doc(lines: &[String]) -> String {
    let lines: Vec<_> = lines.iter().map(|l| l.trim()).collect();
    lines.join("\n")
}

struct Describer<'a, 'py> {
    py: Python<'py>,
    /// To look into mount slots, `None` offline and inside an array, whose elements share one description.
    conn: Option<&'a Arc<Conn>>,
    bundle: &'a ApiBundleOwned,
    /// Key -> definition.
    types: Bound<'py, PyDict>,
    /// `type_idx` -> its key in `types`.
    keys: HashMap<u32, String>,
}

impl<'py> Describer<'_, 'py> {
    /// The trait's name and items of `res` into `out`.
    fn level(&mut self, out: &Bound<'py, PyDict>, res: &DynResource) -> PyResult<()> {
        let DynResourceKind::Level(level) = res.kind().map_err(client_err)? else {
            return Ok(());
        };
        out.set_item("trait", &level.trait_name)?;
        let items = PyList::empty(self.py);
        for item in &level.items {
            items.append(self.item(res, item)?)?;
        }
        out.set_item("items", items)?;
        if mount::is_slot(res) {
            out.set_item("mounted", self.mounted(res)?)?;
        }
        Ok(())
    }

    /// The API mounted in `slot` now, `None` when nothing is, or this can't be asked.
    fn mounted(&mut self, slot: &DynResource) -> PyResult<Option<Bound<'py, PyDict>>> {
        let Some(conn) = self.conn else {
            return Ok(None);
        };
        let Some(mounted) = mount::enter(self.py, slot, conn)? else {
            return Ok(None);
        };
        let out = match &mounted.root {
            Ok(root) => describe(self.py, root, Some(&mounted.conn))?,
            Err(_) => {
                // a backend that sends no introspection data: only its presence is known
                let out = PyDict::new(self.py);
                out.set_item("path", slot.path())?;
                out.set_item("doc", "")?;
                out.set_item("types", PyDict::new(self.py))?;
                self.nested(&out, None)?;
                out
            }
        };
        out.set_item("crate", &mounted.api.crate_id)?;
        out.set_item("version", format!("{:?}", mounted.api.version))?;
        Ok(Some(out))
    }

    /// `item` of the level `parent`.
    fn item(&mut self, parent: &DynResource, item: &ApiItemOwned) -> PyResult<Bound<'py, PyDict>> {
        let out = PyDict::new(self.py);
        out.set_item("kind", kind(&item.kind))?;
        out.set_item("name", &item.ident)?;
        out.set_item("doc", doc(&item.docs))?;
        out.set_item("effects", item.effects().names().collect::<Vec<_>>())?;
        let labels = item.meta.as_ref().map(|m| m.labels.clone());
        out.set_item("labels", labels.unwrap_or_default())?;
        out.set_item("since", item.since.map(|v| v.to_string()))?;
        out.set_item("array", item.is_array())?;
        let index = match item.multiplicity {
            Multiplicity::Array {
                index_type_idx: Some(type_idx),
            } => Some(self.ty(&TypeOwned::OutOfLine { type_idx }, 0)?),
            _ => None,
        };
        out.set_item("index", index)?;
        out.set_item("optional", item.optional.is_some())?;
        // the mounted API's root is known only at run time, it has no resource here
        let child = parent.child(&item.ident).ok();
        out.set_item(
            "omitted",
            child.as_ref().is_some_and(DynResource::is_omitted),
        )?;
        match &item.kind {
            ApiItemKindOwned::Trait { .. } => self.nested(&out, child)?,
            ApiItemKindOwned::Keys { of, key, .. } => {
                let of = parent.children().iter().find(|i| i.id == *of);
                out.set_item("of", of.map(|i| &i.ident))?;
                out.set_item("key", self.ty(key, 0)?)?;
                self.nested(&out, child)?;
            }
            ApiItemKindOwned::Mount { expects, .. } => {
                out.set_item("expects", expects)?;
                self.nested(&out, child)?;
            }
            ApiItemKindOwned::Method {
                args, return_ty, ..
            } => self.call(&out, item, args, return_ty.as_ref())?,
            ApiItemKindOwned::Property { ty, access, .. } => {
                let (access, observe) = match access {
                    PropertyAccess::Const => ("const", false),
                    PropertyAccess::ReadOnly { observe } => ("ro", *observe),
                    PropertyAccess::ReadWrite { observe } => ("rw", *observe),
                    PropertyAccess::WriteOnly => ("wo", false),
                };
                out.set_item("type", self.ty(ty, 0)?)?;
                out.set_item("access", access)?;
                out.set_item("observe", observe)?;
                self.errors(&out, item)?;
            }
            ApiItemKindOwned::Stream { ty, is_up } => {
                out.set_item("type", self.ty(ty, 0)?)?;
                if *is_up {
                    out.set_item("delivery", "plain")?;
                    out.set_item("batched", self.py.None())?;
                    self.call(&out, item, &[], None)?;
                } else {
                    out.set_item("credit", false)?;
                }
            }
            ApiItemKindOwned::FlowSink { ty, .. } => {
                out.set_item("type", self.ty(ty, 0)?)?;
                out.set_item("credit", true)?;
            }
            ApiItemKindOwned::StreamFn {
                ty,
                delivery,
                args,
                return_ty,
                batched,
                ..
            } => {
                out.set_item("type", self.ty(ty, 0)?)?;
                let delivery = match delivery {
                    Delivery::Plain => "plain",
                    Delivery::Counted => "counted",
                    Delivery::Reliable => "reliable",
                };
                out.set_item("delivery", delivery)?;
                let batched = batched.map(|b| match b {
                    Batching::Timed => "timed",
                    Batching::Untimed => "untimed",
                    Batching::SharedClock => "shared_clock",
                    Batching::Unknown(_) => "unknown",
                });
                out.set_item("batched", batched)?;
                self.call(&out, item, args, return_ty.as_ref())?;
            }
        }
        Ok(out)
    }

    /// The level `child`, or one element of an array of levels, into `out`.
    fn nested(&mut self, out: &Bound<'py, PyDict>, child: Option<DynResource>) -> PyResult<()> {
        let Some(child) = child else {
            // a trait whose definition this host doesn't have
            out.set_item("trait", self.py.None())?;
            return out.set_item("items", PyList::empty(self.py));
        };
        match child.kind().map_err(client_err)? {
            DynResourceKind::Array(_) => {
                let conn = self.conn.take();
                let element = self.level(out, &child.index(0).map_err(client_err)?);
                self.conn = conn;
                element
            }
            _ => self.level(out, &child),
        }
    }

    /// Arguments and result of the method or stream `item`: `returns` is what the Python call returns, `error` what
    /// it raises with.
    fn call(
        &mut self,
        out: &Bound<'py, PyDict>,
        item: &ApiItemOwned,
        args: &[ArgumentOwned],
        return_ty: Option<&TypeOwned>,
    ) -> PyResult<()> {
        // a `#[flatten]` argument's fields are the arguments (EVO-22), their defaults are values
        let flattened = args.iter().any(ArgumentOwned::is_flatten);
        let fields = ArgumentOwned::as_fields(args, self.bundle)
            .map_err(|e| crate::WireWeaverError::new_err(format!("{}: {e:#}", item.ident)))?;
        let list = PyList::empty(self.py);
        for field in fields.iter().filter(|f| !f.is_flag()) {
            let arg = self.field(field, 0)?;
            if let (false, Some(ValueOwned::String(default))) = (flattened, &field.default) {
                arg.set_item("default", default)?;
            }
            list.append(arg)?;
        }
        out.set_item("args", list)?;
        let ok_ty = match return_ty.map(|ty| (ty, ty.get_in_line(self.bundle))) {
            Some((_, Ok(TypeOwned::Result { ok_ty, .. }))) => Some(&**ok_ty),
            Some((ty, _)) => Some(ty),
            None => None,
        };
        out.set_item("returns", ok_ty.map(|ty| self.ty(ty, 0)).transpose()?)?;
        self.errors(out, item)
    }

    /// `error`, the type of `RemoteError.value`, and `errors`, the variants `#[errors(..)]` lists (`None`: any).
    fn errors(&mut self, out: &Bound<'py, PyDict>, item: &ApiItemOwned) -> PyResult<()> {
        let err_ty = item.kind.err_ty(self.bundle);
        out.set_item("error", err_ty.map(|ty| self.ty(ty, 0)).transpose()?)?;
        let Some(list) = item.kind.error_list() else {
            return out.set_item("errors", self.py.None());
        };
        let errors = PyList::empty(self.py);
        for (name, doc) in errors::error_list_docs(list, err_ty, self.bundle) {
            let error = PyDict::new(self.py);
            error.set_item("name", name)?;
            error.set_item("doc", doc.unwrap_or_default())?;
            errors.append(error)?;
        }
        out.set_item("errors", errors)
    }

    /// `name`, `doc`, `type`, `since` and `default` (a Rust expression) of a field or an argument.
    fn field(&mut self, field: &FieldOwned, depth: usize) -> PyResult<Bound<'py, PyDict>> {
        let out = PyDict::new(self.py);
        out.set_item("name", &field.ident)?;
        out.set_item("doc", doc(&field.docs))?;
        out.set_item("type", self.ty(&field.ty, depth)?)?;
        out.set_item("since", field.since.map(|v| v.to_string()))?;
        let default = field.default.as_ref().map(|value| {
            to_expr(value, &field.ty, self.bundle).unwrap_or_else(|_| "Default::default()".into())
        });
        out.set_item("default", default)?;
        Ok(out)
    }

    fn ty(&mut self, ty: &TypeOwned, depth: usize) -> PyResult<Bound<'py, PyDict>> {
        let out = PyDict::new(self.py);
        out.set_item("name", type_name(ty, self.bundle))?;
        let Ok(resolved) = ty.get_in_line(self.bundle) else {
            out.set_item("kind", "opaque")?;
            return Ok(out);
        };
        if depth >= MAX_DECODE_DEPTH {
            return Err(crate::WireWeaverError::new_err(format!(
                "{}: nested deeper than {MAX_DECODE_DEPTH} levels",
                type_name(ty, self.bundle)
            )));
        }
        if self.quantity(&out, resolved)? {
            return Ok(out);
        }
        if let TypeOwned::OutOfLine { type_idx } | TypeOwned::Instance { type_idx, .. } = ty
            && matches!(resolved, TypeOwned::Struct(_) | TypeOwned::Enum(_))
        {
            let counted = self.count(&out, resolved)?;
            if !counted {
                out.set_item("kind", "ref")?;
            }
            out.set_item("ref", self.reference(type_idx.0, resolved, depth)?)?;
            return Ok(out);
        }
        self.plain(&out, resolved, depth)?;
        Ok(out)
    }

    /// A type that is no struct, enum or quantity.
    fn plain(&mut self, out: &Bound<'py, PyDict>, ty: &TypeOwned, depth: usize) -> PyResult<()> {
        let depth = depth + 1;
        let kind = match ty {
            TypeOwned::Bool | TypeOwned::Flag => "bool",
            TypeOwned::NumericAny(_) => numeric_kind(ty),
            TypeOwned::String => "str",
            TypeOwned::Char => "char",
            TypeOwned::RawUnsized => "bytes",
            TypeOwned::Vec(item) | TypeOwned::Series(item) => {
                return self.list(out, ty, item, depth);
            }
            TypeOwned::Array { len, ty: item } => {
                self.list(out, ty, item, depth)?;
                return out.set_item("len", fixed_len(len));
            }
            TypeOwned::MaxLen { max_len, ty } => {
                let inner = self.ty(ty, depth)?;
                inner.set_item("name", out.get_item("name")?)?;
                out.update(inner.as_mapping())?;
                return out.set_item("max_len", fixed_len(max_len));
            }
            TypeOwned::Tuple(types) => {
                let items = PyList::empty(self.py);
                for ty in types {
                    items.append(self.ty(ty, depth)?)?;
                }
                out.set_item("items", items)?;
                "tuple"
            }
            TypeOwned::Option { some_ty } => {
                out.set_item("item", self.ty(some_ty, depth)?)?;
                "option"
            }
            TypeOwned::Result { ok_ty, err_ty } => {
                out.set_item("ok", self.ty(ok_ty, depth)?)?;
                out.set_item("err", self.ty(err_ty, depth)?)?;
                "result"
            }
            TypeOwned::Box(ty) => {
                let inner = self.ty(ty, depth)?;
                return out.update(inner.as_mapping());
            }
            TypeOwned::Range(base) | TypeOwned::RangeInclusive(base) => {
                let item = PyDict::new(self.py);
                item.set_item("name", expr::base_name(base))?;
                item.set_item("kind", base_kind(base))?;
                out.set_item("item", item)?;
                out.set_item("inclusive", matches!(ty, TypeOwned::RangeInclusive(_)))?;
                "range"
            }
            TypeOwned::EnumSet(item) => {
                out.set_item("item", self.ty(item, depth)?)?;
                "set"
            }
            // a definition written in place, without an index to refer to
            TypeOwned::Struct(_) | TypeOwned::Enum(_) => {
                self.definition(out, ty, depth)?;
                return Ok(());
            }
            TypeOwned::OutOfLine { .. } | TypeOwned::Instance { .. } | TypeOwned::Param(_) => {
                "opaque"
            }
        };
        out.set_item("kind", kind)
    }

    /// The list `ty` of `item`s, `bytes` for `u8`s in a `Vec` or an array.
    fn list(
        &mut self,
        out: &Bound<'py, PyDict>,
        ty: &TypeOwned,
        item: &TypeOwned,
        depth: usize,
    ) -> PyResult<()> {
        if !matches!(ty, TypeOwned::Series(_)) && crate::convert::is_u8(item, self.bundle) {
            return out.set_item("kind", "bytes");
        }
        out.set_item("item", self.ty(item, depth)?)?;
        out.set_item("kind", "list")
    }

    /// `ty` as a quantity into `out`, false for any other type.
    fn quantity(&self, out: &Bound<'py, PyDict>, ty: &TypeOwned) -> PyResult<bool> {
        let bundle = self.bundle;
        if let Some((origin, coord)) = point_of(ty, bundle) {
            if let Some(coord) = fixed_of(&coord, bundle) {
                self.fixed(out, &coord)?;
            }
            out.set_item("form", "point")?;
            out.set_item("origin", origin.id.name)?;
            out.set_item("symbol", origin.symbol)?;
        } else if let Some(coded) = coded_of(ty, bundle) {
            self.fixed(out, &coded.linear)?;
            out.set_item("form", "coded")?;
            out.set_item("storage", expr::base_name(&coded.storage))?;
        } else if let Some(fixed) = fixed_of(ty, bundle) {
            self.fixed(out, &fixed)?;
            out.set_item("form", "fixed")?;
        } else if let Some(unit) = unit_of(ty, bundle) {
            out.set_item("form", "prefixed")?;
            out.set_item("unit", unit.symbol())?;
            out.set_item("unit_name", unit.name())?;
        } else if is_any_quantity(ty, bundle) {
            out.set_item("form", "any")?;
        } else {
            return Ok(false);
        }
        out.set_item("kind", "quantity")?;
        Ok(true)
    }

    /// Unit, scale, storage and bounds of a `Fixed`; the bounds are numbers of `symbol`.
    fn fixed(&self, out: &Bound<'py, PyDict>, fixed: &FixedType) -> PyResult<()> {
        out.set_item("unit", fixed.unit.symbol())?;
        out.set_item("unit_name", fixed.unit.name())?;
        out.set_item("symbol", fixed.symbol())?;
        out.set_item("prefix", fixed.prefix.name())?;
        out.set_item("storage", fixed.storage.name())?;
        self.bounds(out, &fixed.storage.bounds)
    }

    fn bounds(&self, out: &Bound<'py, PyDict>, bounds: &NumBounds) -> PyResult<()> {
        for (key, bound) in [("min", &bounds.min), ("max", &bounds.max)] {
            match bound {
                Some(End::Int(i)) => out.set_item(key, i)?,
                Some(End::Float(f)) => out.set_item(key, f)?,
                None => out.set_item(key, self.py.None())?,
            }
        }
        Ok(())
    }

    /// `ty` as an `Index`, `IndexFrom1` or `Seq` into `out`, false for any other type.
    fn count(&self, out: &Bound<'py, PyDict>, ty: &TypeOwned) -> PyResult<bool> {
        let Some(wrapper) = wrapper_of(ty, self.bundle) else {
            return Ok(false);
        };
        let (Wrapper::Index { storage, .. }
        | Wrapper::IndexFrom1 { storage, .. }
        | Wrapper::Seq { storage, .. }) = &wrapper
        else {
            return Ok(false);
        };
        out.set_item("kind", "count")?;
        out.set_item("form", wrapper.name())?;
        out.set_item("of", count_of(ty, self.bundle).map(|unit| unit.name()))?;
        let storage = units::storage_of(storage, self.bundle).ok();
        out.set_item("storage", storage.map(|base| expr::base_name(&base)))?;
        let bounds = wrapper
            .bounds_ty()
            .and_then(|ty| units::bounds_of(ty, self.bundle).ok());
        match bounds {
            Some(bounds) => self.bounds(out, &bounds)?,
            None => {
                out.set_item("min", self.py.None())?;
                out.set_item("max", self.py.None())?;
            }
        }
        Ok(true)
    }

    /// The key of the definition of the struct or enum `ty` at `type_idx`, described the first time.
    fn reference(&mut self, type_idx: u32, ty: &TypeOwned, depth: usize) -> PyResult<String> {
        if let Some(key) = self.keys.get(&type_idx) {
            return Ok(key.clone());
        }
        let name = match ty {
            TypeOwned::Struct(s) => &s.ident,
            TypeOwned::Enum(e) => &e.ident,
            _ => "Type",
        };
        // a second definition of the same name (another crate's, another instance) gets its index
        let key = if self.keys.values().any(|k| k == name) {
            format!("{name}_{type_idx}")
        } else {
            name.to_string()
        };
        // before its fields: a recursive type refers to itself
        self.keys.insert(type_idx, key.clone());
        let out = PyDict::new(self.py);
        self.types.set_item(&key, &out)?;
        self.definition(&out, ty, depth + 1)?;
        Ok(key)
    }

    /// `kind` (`struct`, `enum`), `name`, `crate`, `doc` and the fields or variants of a definition.
    fn definition(
        &mut self,
        out: &Bound<'py, PyDict>,
        ty: &TypeOwned,
        depth: usize,
    ) -> PyResult<()> {
        let (kind, name, crate_idx, docs) = match ty {
            TypeOwned::Struct(s) => ("struct", s.qualified_name(), s.crate_idx, &s.docs),
            TypeOwned::Enum(e) => ("enum", e.qualified_name(), e.crate_idx, &e.docs),
            _ => return Ok(()),
        };
        out.set_item("kind", kind)?;
        out.set_item("name", name)?;
        out.set_item("crate", self.bundle.crate_name(crate_idx.0).ok())?;
        out.set_item("doc", doc(docs))?;
        match ty {
            TypeOwned::Struct(s) => self.fields(out, &s.fields, depth)?,
            TypeOwned::Enum(e) => {
                let variants = PyList::empty(self.py);
                for variant in &e.variants {
                    let v = PyDict::new(self.py);
                    v.set_item("name", &variant.ident)?;
                    v.set_item("doc", doc(&variant.docs))?;
                    v.set_item("since", variant.since.map(|v| v.to_string()))?;
                    self.fields(&v, &variant.fields, depth)?;
                    variants.append(v)?;
                }
                out.set_item("variants", variants)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// `form` (`named`, `tuple`, `unit`) and `fields` of a struct or variant.
    fn fields(
        &mut self,
        out: &Bound<'py, PyDict>,
        fields: &FieldsOwned,
        depth: usize,
    ) -> PyResult<()> {
        let (form, fields) = match fields {
            FieldsOwned::Named(fields) => ("named", fields.as_slice()),
            FieldsOwned::Unnamed(fields) => ("tuple", fields.as_slice()),
            FieldsOwned::Unit => ("unit", &[][..]),
        };
        out.set_item("form", form)?;
        let list = PyList::empty(self.py);
        for field in fields.iter().filter(|f| !f.is_flag()) {
            list.append(self.field(field, depth)?)?;
        }
        out.set_item("fields", list)
    }
}

fn kind(kind: &ApiItemKindOwned) -> &'static str {
    match kind {
        ApiItemKindOwned::Trait { .. } => "level",
        ApiItemKindOwned::Keys { .. } => "keys",
        ApiItemKindOwned::Mount { .. } => "mount",
        ApiItemKindOwned::Method { .. } => "method",
        ApiItemKindOwned::Property { .. } => "property",
        ApiItemKindOwned::Stream { is_up: true, .. } | ApiItemKindOwned::StreamFn { .. } => {
            "stream"
        }
        ApiItemKindOwned::Stream { is_up: false, .. } | ApiItemKindOwned::FlowSink { .. } => "sink",
    }
}

fn numeric_kind(ty: &TypeOwned) -> &'static str {
    match ty {
        TypeOwned::NumericAny(numeric) => base_kind(crate::convert::numeric_base(numeric)),
        _ => "int",
    }
}

fn base_kind(base: &NumericBaseType) -> &'static str {
    match base {
        NumericBaseType::F16 | NumericBaseType::F32 | NumericBaseType::F64 => "float",
        _ => "int",
    }
}

/// The length as a number, `None` for a generic definition's parameter.
fn fixed_len(len: &Length) -> Option<u32> {
    len.fixed().ok()
}
