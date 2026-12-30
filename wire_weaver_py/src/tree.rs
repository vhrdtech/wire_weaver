//! Python objects mirroring the API tree: traits are attributes, arrays are indexed with `[]`, methods are callable,
//! properties are read and written with `read()` / `write()`, streams are iterated.

use crate::arming::{self, Armed};
use crate::columns::decode_columns;
use crate::convert::{prefix_err, to_py, to_value, type_name};
use crate::ended::{self, Open, RecvError};
use crate::hold::Hold;
use crate::locked::Locked;
use crate::mount;
use crate::observe::Observer;
use crate::positioned::PositionedStream;
use crate::{Conn, RemoteError, WireWeaverError, client_err, err_msg, stream_err};
use pyo3::exceptions::{PyAttributeError, PyIndexError, PyKeyError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyString, PyTuple};
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wire_weaver_client::ww_self::errors;
use wire_weaver_client::ww_self::{
    ApiItemKindOwned, ApiItemOwned, ArgumentOwned, Delivery, PropertyAccess, TypeOwned, ValueOwned,
};
use wire_weaver_client::{
    DynResource, DynResourceKind, DynSink, DynStream, DynStreamOpen, Error, StreamError,
};

/// Python object for a resource: trait node, array, method, property, stream or sink.
pub(crate) fn wrap(
    py: Python<'_>,
    res: DynResource,
    conn: Option<Arc<Conn>>,
) -> PyResult<Py<PyAny>> {
    let obj = match res.kind().map_err(client_err)? {
        DynResourceKind::Level(_) => Py::new(py, Node { res, conn })?.into_any(),
        DynResourceKind::Array(_) => Py::new(py, Array { res, conn })?.into_any(),
        DynResourceKind::Method { .. } => Py::new(py, Method { res, conn })?.into_any(),
        DynResourceKind::Property { .. } => Py::new(py, Property { res, conn })?.into_any(),
        DynResourceKind::Stream { is_up: true, .. } if res.delivery().is_some() => Py::new(
            py,
            PositionedStream {
                res,
                conn,
                stream: Mutex::new(None),
            },
        )?
        .into_any(),
        DynResourceKind::Stream { is_up: true, .. } => Py::new(
            py,
            Stream {
                res,
                conn,
                stream: Mutex::new(None),
            },
        )?
        .into_any(),
        DynResourceKind::Stream { is_up: false, .. } => Py::new(
            py,
            Sink {
                res,
                conn,
                sink: Mutex::new(None),
            },
        )?
        .into_any(),
    };
    Ok(obj)
}

pub(crate) fn conn<'a>(res: &DynResource, conn: &'a Option<Arc<Conn>>) -> PyResult<&'a Arc<Conn>> {
    let conn = conn.as_ref().ok_or_else(|| {
        WireWeaverError::new_err(format!(
            "'{}' belongs to an API loaded offline, connect to a device to use it",
            res.path()
        ))
    })?;
    conn.mounts.check(res)?;
    Ok(conn)
}

pub(crate) fn timeout(t: Option<f64>) -> Option<Duration> {
    t.map(Duration::from_secs_f64)
}

pub(crate) fn docs(res: &DynResource) -> String {
    let Some(item) = res.item() else {
        return String::new();
    };
    let mut docs = item
        .docs
        .iter()
        .map(|d| d.trim())
        .collect::<Vec<_>>()
        .join("\n");
    docs.push_str(&error_list_docs(res, item));
    docs
}

/// `Errors:` with each entry of the `#[errors(..)]` of a method, stream function or property (its write) (API-32)
/// and its variant's doc line, the variants `RemoteError.value` can have.
fn error_list_docs(res: &DynResource, item: &ApiItemOwned) -> String {
    let Some(errors) = item.kind.error_list() else {
        return String::new();
    };
    let err_ty = item.kind.err_ty(res.bundle());
    let mut out = String::from(if item.docs.is_empty() {
        "Errors:"
    } else {
        "\n\nErrors:"
    });
    for (name, doc) in errors::error_list_docs(errors, err_ty, res.bundle()) {
        match doc {
            Some(doc) => out.push_str(&format!("\n    {name}: {doc}")),
            None => out.push_str(&format!("\n    {name}")),
        }
    }
    out
}

/// One-line signature, e.g. `add(a: u32, b: i16) -> i64`, `rw speed: u16`, `stream samples: Vec<u8>`, with
/// `(optional)` or `(left out by this device)` after an `#[optional]` resource (API-16).
pub(crate) fn signature(res: &DynResource) -> String {
    let Some(item) = res.item() else {
        return "API root".into();
    };
    let mut signature = item_signature(res, item);
    if res.is_omitted() {
        signature.push_str(" (left out by this device)");
    } else if item.optional.is_some() {
        signature.push_str(" (optional)");
    }
    signature
}

fn item_signature(res: &DynResource, item: &ApiItemOwned) -> String {
    let bundle = res.bundle();
    let array = if item.is_array() { "[]" } else { "" };
    let name = &item.ident;
    match &item.kind {
        ApiItemKindOwned::Method {
            args, return_ty, ..
        } => {
            // a `#[flatten]` argument's fields are the arguments (EVO-22)
            let fields = ArgumentOwned::as_fields(args, bundle).unwrap_or_default();
            let args: Vec<_> = fields
                .iter()
                .map(|f| {
                    let name = f.ident.as_deref().unwrap_or("_");
                    let default = match &f.default {
                        Some(ValueOwned::String(default)) => format!(" = {default}"),
                        Some(_) => " = ..".to_string(),
                        None => String::new(),
                    };
                    format!("{name}: {}{default}", type_name(&f.ty, bundle))
                })
                .collect();
            let ret = return_ty
                .as_ref()
                .map(|t| format!(" -> {}", type_name(t, bundle)))
                .unwrap_or_default();
            format!("{name}{array}({}){ret}", args.join(", "))
        }
        ApiItemKindOwned::Property { ty, access, .. } => {
            let access = match access {
                PropertyAccess::Const => "const",
                PropertyAccess::ReadOnly { .. } => "ro",
                PropertyAccess::ReadWrite { .. } => "rw",
                PropertyAccess::WriteOnly => "wo",
            };
            format!("{access} {name}{array}: {}", type_name(ty, bundle))
        }
        ApiItemKindOwned::Stream { ty, is_up } => {
            let kind = if *is_up { "stream" } else { "sink" };
            format!("{kind} {name}{array}: {}", type_name(ty, bundle))
        }
        ApiItemKindOwned::FlowSink { ty, .. } => {
            format!("credit sink {name}{array}: {}", type_name(ty, bundle))
        }
        ApiItemKindOwned::StreamFn { ty, delivery, .. } => {
            let delivery = match delivery {
                Delivery::Plain => "plain",
                Delivery::Counted => "counted",
                Delivery::Reliable => "reliable",
            };
            format!("{delivery} stream {name}{array}: {}", type_name(ty, bundle))
        }
        ApiItemKindOwned::Trait { .. } => {
            let level = item.get_as_level(bundle).map(|l| l.trait_name.clone());
            format!("{name}{array}: {}", level.unwrap_or_default())
        }
        ApiItemKindOwned::Keys { key, .. } => {
            format!("keyed {name}: by {}", type_name(key, bundle))
        }
        ApiItemKindOwned::Mount { expects, .. } => match expects {
            Some(expects) => format!("mount {name}{array}: {expects}"),
            None => format!("mount {name}{array}"),
        },
    }
}

pub(crate) fn repr_with_docs(kind: &str, res: &DynResource) -> String {
    let docs = docs(res);
    let docs = if docs.is_empty() {
        String::new()
    } else {
        format!("\n{docs}")
    };
    format!("<{kind} {}>{docs}", signature(res))
}

// ---------------------------------------------------------------------------------------------------------------------

/// API root or a trait, its resources are attributes: `dev.led_on()`, `dev.channel[0].gain.read()`.
/// Use `node["name"]` for a resource whose name clashes with a Python attribute.
///
/// A mount slot has its `presence`, and the mounted API's resources once something is mounted (CLT-84):
/// `dev.hub.lamp.toggle()`, or `dev.hub.api.lamp` for a name the slot has too. Each look into the slot follows a module
/// that was loaded again; an empty slot raises `SlotEmpty`.
#[pyclass(module = "wire_weaver", frozen)]
pub struct Node {
    pub(crate) res: DynResource,
    pub(crate) conn: Option<Arc<Conn>>,
}

impl Node {
    pub(crate) fn child(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        if let Some(mounted) = mount::child(py, self, name)? {
            return Ok(mounted);
        }
        let child = self
            .res
            .child(name)
            .map_err(|e| PyAttributeError::new_err(err_msg(e)))?;
        wrap(py, child, self.conn.clone())
    }

    pub(crate) fn names(&self) -> Vec<String> {
        self.res
            .children()
            .iter()
            .map(|i| i.ident.clone())
            .collect()
    }

    /// Resource tree, one resource per line with its signature and first doc line, and what is mounted in its slots.
    pub(crate) fn tree(&self, py: Python<'_>) -> String {
        let mut out = String::new();
        let level = match self.res.kind() {
            Ok(DynResourceKind::Level(level)) => level,
            _ => return out,
        };
        let title = if self.res.path().is_empty() {
            level.trait_name.clone()
        } else {
            format!("{}: {}", self.res.path(), level.trait_name)
        };
        out.push_str(&title);
        for item in &level.items {
            let Ok(child) = self.res.child(&item.ident) else {
                continue;
            };
            out.push_str("\n  ");
            out.push_str(&signature(&child));
            out.push_str(&mount::note(py, &child, self.conn.as_ref()));
            if let Some(first) = item.docs.first() {
                out.push_str("  # ");
                out.push_str(first.trim());
            }
        }
        out.push_str(&mount::tree(py, self));
        out
    }
}

#[pymethods]
impl Node {
    fn __getattr__(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        self.child(py, name)
    }

    fn __getitem__(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        self.child(py, name).map_err(|e| {
            if e.is_instance_of::<PyAttributeError>(py) {
                PyKeyError::new_err(e.value(py).to_string())
            } else {
                e
            }
        })
    }

    fn __dir__(&self, py: Python<'_>) -> Vec<String> {
        let mut names = self.names();
        names.extend(mount::names(py, self));
        names
    }

    fn __repr__(&self, py: Python<'_>) -> String {
        self.tree(py)
    }

    /// Doc comment of this trait.
    #[getter]
    fn doc(&self) -> String {
        docs(&self.res)
    }

    /// Path from the API root, e.g. `periph[1].channel[0]`.
    #[getter]
    fn path(&self) -> String {
        self.res.path().to_string()
    }

    /// The calls and types below this level as plain data (TOOL-47), for a program that writes code for the API, such
    /// as `.pyi` stubs: a `dict` of `trait`, `doc`, `path`, `items` and `types`, only of what `json.dumps` takes.
    /// Works on `load_api()`'s result without a device.
    fn describe<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        crate::describe::describe(py, &self.res, self.conn.as_ref())
    }

    /// This level's `+observe` properties: name -> type name, e.g. `{"speed": "u16"}`.
    fn observable_properties(&self) -> PyResult<BTreeMap<String, String>> {
        let bundle = self.res.bundle();
        Ok(self
            .res
            .observable_properties()
            .map_err(client_err)?
            .into_iter()
            .map(|(_, name, ty)| (name, type_name(&ty, bundle)))
            .collect())
    }

    /// Observe this level's `+observe` properties (TOOL-11): iterate the result, or call `recv()`, for a dict per
    /// update (`{"values": {name: value, ...}, "t": seconds or None, "missed": int, "bytes": int}`). `cfg` is a
    /// dict `{property_name: rate_ms}` (`rate_ms` a number for periodic, `None` for on-change); omitted, every
    /// observable property is requested on-change, same as `ww observe <path>` without `--rate`.
    #[pyo3(signature = (cfg=None))]
    fn observe(&self, py: Python<'_>, cfg: Option<&Bound<'_, PyDict>>) -> PyResult<Observer> {
        let conn = conn(&self.res, &self.conn)?.clone();
        Observer::new(self.res.clone(), conn, cfg, py)
    }

    /// A hold on this level for the program named `who` (SRV-118): `with dev.motor.hold("bench", time=0.5): ...`. While
    /// it is taken, the device brings the level to its safe state when this program is gone for `time` seconds; without
    /// `time`, for as long as the API says. A normal end of the `with` block ends the hold as closed, an exception as
    /// lost.
    ///
    /// The module gives the signs of life in the background, for as long as the process runs. With `auto_feed=False`
    /// the program gives them itself, `feed()` every quarter of the time, so that a script that hangs counts as lost too.
    ///
    /// A level that mounts `ww_arming::Arming` is armed instead, with [arm](Self::arm).
    #[pyo3(signature = (who, *, time=None, auto_feed=true))]
    fn hold(
        &self,
        py: Python<'_>,
        who: String,
        time: Option<f64>,
        auto_feed: bool,
    ) -> PyResult<Hold> {
        let conn = conn(&self.res, &self.conn)?.clone();
        arming::refuse_hold(py, &self.res, &conn)?;
        Hold::new(self.res.clone(), conn, who, time, auto_feed)
    }

    /// Arm this level for the program named `who` (SRV-122): `with dev.motor.arm("bench", time=0.5): ...`. While it is
    /// armed, the device writes the level's safe values when this program is gone for `time` seconds; without `time`,
    /// for as long as the API says. A normal end of the `with` block ends the arming as closed, an exception as lost.
    ///
    /// The module pings in the background, for as long as the process runs. With `auto_ping=False` the program pings
    /// itself, `ping()` every quarter of the time, so that a script that hangs counts as lost too.
    ///
    /// For a level that mounts `ww_arming::Arming`; one that only has holds takes [hold](Self::hold).
    #[pyo3(signature = (who, *, time=None, auto_ping=true))]
    fn arm(
        &self,
        py: Python<'_>,
        who: &str,
        time: Option<f64>,
        auto_ping: bool,
    ) -> PyResult<Armed> {
        let conn = conn(&self.res, &self.conn)?;
        Armed::arm(py, &self.res, conn, who, time, auto_ping)
    }
}

// ---------------------------------------------------------------------------------------------------------------------

/// Array of traits, methods, properties or streams, index it: `dev.channel[0]`.
#[pyclass(module = "wire_weaver", frozen)]
pub struct Array {
    res: DynResource,
    conn: Option<Arc<Conn>>,
}

#[pymethods]
impl Array {
    /// The element at an index (an `int`), or in a keyed array by its key (anything else): `dev.flow[3]`,
    /// `dev.flow[{"proto": "Tcp", ...}]`; `KeyError` when the device has no element with the key.
    fn __getitem__(&self, py: Python<'_>, index: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        if let Ok(index) = index.extract::<i64>() {
            let index = u32::try_from(index)
                .map_err(|_| PyIndexError::new_err(format!("index {index} is out of range")))?;
            let res = self.res.index(index).map_err(client_err)?;
            return wrap(py, res, self.conn.clone());
        }
        match self.by(py, index)? {
            Some(element) => Ok(element),
            None => Err(PyKeyError::new_err(format!(
                "'{}' has no element with the key {}",
                self.res.path(),
                index.repr()?
            ))),
        }
    }

    /// The element of a keyed array with `key` (a value of its key type), `None` when the device has none. The
    /// device is asked once per key, later lookups take the index from the connection's key cache.
    fn by(&self, py: Python<'_>, key: &Bound<'_, PyAny>) -> PyResult<Option<Py<PyAny>>> {
        let Some(key_ty) = self.res.key_ty() else {
            return Err(PyTypeError::new_err(format!(
                "'{}' is not a keyed array: index it with an int",
                self.res.path()
            )));
        };
        let key = to_value(key, key_ty, self.res.bundle())?;
        let conn = conn(&self.res, &self.conn)?;
        let res = &self.res;
        let found = py
            .detach(|| res.by_key_blocking(conn.client.cmd(), &key))
            .map_err(client_err)?;
        found
            .map(|res| wrap(py, res, self.conn.clone()))
            .transpose()
    }

    /// Name of the key type of a keyed array (`keyed!`), `None` for an array without one.
    #[getter]
    fn key_type(&self) -> Option<String> {
        self.res.key_ty().map(|ty| type_name(ty, self.res.bundle()))
    }

    /// Indices a device accepts, as a list.
    fn valid_indices(&self, py: Python<'_>) -> PyResult<Vec<u32>> {
        let conn = conn(&self.res, &self.conn)?;
        let res = &self.res;
        py.detach(|| res.valid_indices_blocking(conn.client.cmd()))
            .map(|v| v.iter().collect())
            .map_err(client_err)
    }

    fn __repr__(&self) -> String {
        repr_with_docs("array", &self.res)
    }

    #[getter]
    fn doc(&self) -> String {
        docs(&self.res)
    }

    #[getter]
    fn path(&self) -> String {
        self.res.path().to_string()
    }
}

// ---------------------------------------------------------------------------------------------------------------------

/// Method, call it with positional or keyword arguments: `dev.add(1, b=2)`.
///
/// A method returning `Result<T, E>` returns `T` or raises `RemoteError` with `E` in its `value` attribute, and the
/// `ww_error::CommonError` in it (if any) in `common`.
#[pyclass(module = "wire_weaver", frozen)]
pub struct Method {
    res: DynResource,
    conn: Option<Arc<Conn>>,
}

impl Method {
    fn args(
        &self,
        args: &Bound<'_, PyTuple>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Vec<ValueOwned>> {
        let Ok(DynResourceKind::Method { args: defs, .. }) = self.res.kind() else {
            unreachable!("Method wraps a method");
        };
        py_args(&self.res, defs, args, kwargs)
    }

    fn return_ty(&self) -> Option<TypeOwned> {
        match self.res.kind() {
            Ok(DynResourceKind::Method { return_ty, .. }) => return_ty.cloned(),
            _ => None,
        }
    }

    fn return_to_py(&self, py: Python<'_>, value: Option<ValueOwned>) -> PyResult<Py<PyAny>> {
        return_to_py(py, &self.res, value, self.return_ty().as_ref())
    }
}

/// Python arguments (positional or by keyword) as values for `defs`: a `#[flatten]` argument's fields take its place,
/// trailing arguments with a default can be left out, nothing is sent for them (EVO-22).
pub(crate) fn py_args(
    res: &DynResource,
    defs: &[ArgumentOwned],
    args: &Bound<'_, PyTuple>,
    kwargs: Option<&Bound<'_, PyDict>>,
) -> PyResult<Vec<ValueOwned>> {
    let bundle = res.bundle();
    let name = res.path();
    let fields = ArgumentOwned::as_fields(defs, bundle)
        .map_err(|e| PyTypeError::new_err(format!("{name}(): {e:#}")))?;
    if args.len() > fields.len() {
        return Err(PyTypeError::new_err(format!(
            "{name}() takes {} arguments, got {}",
            fields.len(),
            args.len()
        )));
    }
    let mut slots: Vec<Option<Bound<'_, PyAny>>> = args.iter().map(Some).collect();
    slots.resize(fields.len(), None);
    if let Some(kwargs) = kwargs {
        for (k, v) in kwargs.iter() {
            let k = k.cast::<PyString>()?.to_str()?.to_string();
            let Some(idx) = fields.iter().position(|f| f.ident.as_deref() == Some(&k)) else {
                return Err(PyTypeError::new_err(format!(
                    "{name}() got an unexpected keyword argument '{k}'"
                )));
            };
            if slots[idx].is_some() {
                return Err(PyTypeError::new_err(format!(
                    "{name}() got multiple values for argument '{k}'"
                )));
            }
            slots[idx] = Some(v);
        }
    }
    // left out from the end: the device reads their defaults
    let given = slots.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
    fields
        .iter()
        .zip(slots)
        .take(given)
        .chain(
            fields[given..]
                .iter()
                .filter(|f| f.default.is_none())
                .map(|f| (f, None)),
        )
        .map(|(field, slot)| {
            let arg = field.ident.as_deref().unwrap_or("_");
            let obj = slot.ok_or_else(|| {
                let default = match field.default {
                    Some(_) => " (it has a default, but an argument after it is given)",
                    None => "",
                };
                PyTypeError::new_err(format!(
                    "{name}() missing argument '{arg}: {}'{default}",
                    type_name(&field.ty, bundle)
                ))
            })?;
            to_value(&obj, &field.ty, bundle)
                .map_err(|e| prefix_err(obj.py(), e, &format!("{name}() argument '{arg}'")))
        })
        .collect()
}

/// A return value of type `ty` for Python: `Result<T, E>` gives `T` or raises `RemoteError` with `E` in `value`.
pub(crate) fn return_to_py(
    py: Python<'_>,
    res: &DynResource,
    value: Option<ValueOwned>,
    ty: Option<&TypeOwned>,
) -> PyResult<Py<PyAny>> {
    let (Some(value), Some(ty)) = (value, ty) else {
        return Ok(py.None());
    };
    let bundle = res.bundle();
    // Result<T, E> return: T or raise RemoteError(E)
    if let (ValueOwned::Result(r), Ok(TypeOwned::Result { ok_ty, err_ty })) =
        (&value, ty.get_in_line(bundle))
    {
        return match r {
            Ok(v) => Ok(to_py(py, v, ok_ty, bundle)?.unbind()),
            Err(e) => Err(remote_error(py, res, e, err_ty)?),
        };
    }
    Ok(to_py(py, &value, ty, bundle)?.unbind())
}

/// How an error names `res`: `arm()`, a property `level`.
fn call_name(res: &DynResource) -> String {
    match res.kind() {
        Ok(DynResourceKind::Property { .. }) => res.path().to_string(),
        _ => format!("{}()", res.path()),
    }
}

/// The result of an open as [return_to_py] takes it, and the stream unless it was refused.
pub(crate) fn open_result<S>(
    res: &DynResource,
    opened: DynStreamOpen<S>,
) -> (Option<ValueOwned>, Option<S>) {
    let is_result = res
        .stream_fn()
        .and_then(|(_, ty)| ty)
        .is_some_and(|ty| matches!(ty.get_in_line(res.bundle()), Ok(TypeOwned::Result { .. })));
    match opened {
        DynStreamOpen::Open { result, stream } => {
            let result = match result {
                Some(v) if is_result => Some(ValueOwned::Result(Ok(Box::new(v)))),
                result => result,
            };
            (result, Some(*stream))
        }
        DynStreamOpen::Rejected(e) => (Some(ValueOwned::Result(Err(Box::new(e)))), None),
    }
}

/// `RemoteError` for the `Err(e)` of a call, an error of the API's own: `e` in `value`, `common` None, and the
/// variant's doc line as the message. A common error comes through the protocol instead (`client_err`, STD-16).
fn remote_error(
    py: Python<'_>,
    res: &DynResource,
    e: &ValueOwned,
    err_ty: &TypeOwned,
) -> PyResult<PyErr> {
    let bundle = res.bundle();
    let value = to_py(py, e, err_ty, bundle)?;
    let text = match e.doc_message(err_ty, bundle) {
        Some(text) => text,
        None => value.repr()?.to_string(),
    };
    let err = RemoteError::new_err(format!("{} returned an error: {text}", call_name(res)));
    err.value(py).setattr("value", value)?;
    err.value(py).setattr("common", py.None())?;
    Ok(err)
}

#[pymethods]
impl Method {
    #[pyo3(signature = (*args, **kwargs))]
    fn __call__(
        &self,
        py: Python<'_>,
        args: &Bound<'_, PyTuple>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let conn = conn(&self.res, &self.conn)?;
        let values = self.args(args, kwargs)?;
        let res = &self.res;
        let timeout = conn.timeout;
        let reply = py
            .detach(|| res.call_blocking(conn.client.cmd(), &values, timeout))
            .map_err(client_err)?;
        self.return_to_py(py, reply)
    }

    /// Serialize arguments as they are sent to a device, without calling.
    #[pyo3(signature = (*args, **kwargs))]
    fn encode_args<'py>(
        &self,
        py: Python<'py>,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let values = self.args(args, kwargs)?;
        let Ok(DynResourceKind::Method { args: defs, .. }) = self.res.kind() else {
            unreachable!();
        };
        let bytes = ValueOwned::ser_args_dyn(&values, defs, self.res.bundle())
            .map_err(|e| PyTypeError::new_err(format!("{e:#}")))?;
        Ok(PyBytes::new(py, &bytes))
    }

    /// Deserialize a return value as sent by a device, `Result` is returned as `{"Ok": ..}` or `{"Err": ..}`.
    /// With `raise_err=True` it is returned or raised as a call would: `T`, or `RemoteError`.
    #[pyo3(signature = (data, raise_err = false))]
    fn decode_return(&self, py: Python<'_>, data: &[u8], raise_err: bool) -> PyResult<Py<PyAny>> {
        let Some(ty) = self.return_ty() else {
            return Ok(py.None());
        };
        let bundle = self.res.bundle();
        let value = ValueOwned::des_shrink_wrap_dyn(data, &ty, bundle)
            .map_err(|e| WireWeaverError::new_err(format!("{e:#}")))?;
        if raise_err {
            return self.return_to_py(py, Some(value));
        }
        Ok(to_py(py, &value, &ty, bundle)?.unbind())
    }

    /// Deserialize arguments as a device reads them: a `dict` of argument name -> value, a `#[flatten]` argument's
    /// fields in its place, a trailing argument an older client left out as its default (EVO-22).
    fn decode_args<'py>(&self, py: Python<'py>, data: &[u8]) -> PyResult<Bound<'py, PyDict>> {
        let Ok(DynResourceKind::Method { args: defs, .. }) = self.res.kind() else {
            unreachable!();
        };
        let bundle = self.res.bundle();
        let fields = ArgumentOwned::as_fields(defs, bundle)
            .map_err(|e| WireWeaverError::new_err(format!("{e:#}")))?;
        let values = ValueOwned::des_args_dyn(data, defs, bundle)
            .map_err(|e| WireWeaverError::new_err(format!("{e:#}")))?;
        let dict = PyDict::new(py);
        for (field, value) in fields.iter().zip(&values) {
            dict.set_item(
                field.ident.as_deref().unwrap_or("_"),
                to_py(py, value, &field.ty, bundle)?,
            )?;
        }
        Ok(dict)
    }

    /// Deserialize a `Series<T>` return value as sent by a device into numpy columns: a `dict` of field path ->
    /// array over all items (masked where an item doesn't have the field).
    fn decode_columns<'py>(&self, py: Python<'py>, data: &[u8]) -> PyResult<Bound<'py, PyDict>> {
        let ty = self
            .return_ty()
            .ok_or_else(|| PyValueError::new_err("the method returns nothing"))?;
        decode_columns(py, data, &ty, self.res.bundle())
    }

    fn __repr__(&self) -> String {
        repr_with_docs("method", &self.res)
    }

    #[getter]
    fn doc(&self) -> String {
        docs(&self.res)
    }

    #[getter]
    fn path(&self) -> String {
        self.res.path().to_string()
    }

    /// Signature, e.g. `add(a: u32, b: i16) -> i64`.
    #[getter]
    fn signature(&self) -> String {
        signature(&self.res)
    }
}

// ---------------------------------------------------------------------------------------------------------------------

/// Property, `read()` and `write(value)` it.
#[pyclass(module = "wire_weaver", frozen)]
pub struct Property {
    pub(crate) res: DynResource,
    conn: Option<Arc<Conn>>,
}

impl Property {
    pub(crate) fn ty(&self) -> TypeOwned {
        match self.res.kind() {
            Ok(DynResourceKind::Property { ty, .. }) => ty.clone(),
            _ => unreachable!("Property wraps a property"),
        }
    }

    /// `RemoteError` for an error of the API's own, as a method raises it.
    fn raise(&self, py: Python<'_>, e: Error) -> PyErr {
        match self.res.property_error(&e) {
            Some((value, ty)) => {
                remote_error(py, &self.res, &value, ty).unwrap_or_else(|failed| failed)
            }
            None => client_err(e),
        }
    }
}

#[pymethods]
impl Property {
    /// Read the value from a device, `timeout` in seconds overrides the default one.
    #[pyo3(signature = (timeout=None))]
    fn read(&self, py: Python<'_>, timeout: Option<f64>) -> PyResult<Py<PyAny>> {
        let conn = conn(&self.res, &self.conn)?;
        let res = &self.res;
        let t = self::timeout(timeout).or(conn.timeout);
        let value = py
            .detach(|| res.read_blocking(conn.client.cmd(), t))
            .map_err(|e| self.raise(py, e))?;
        Ok(to_py(py, &value, &self.ty(), self.res.bundle())?.unbind())
    }

    /// Write the value to a device, `timeout` in seconds overrides the default one.
    #[pyo3(signature = (value, timeout=None))]
    fn write(
        &self,
        py: Python<'_>,
        value: &Bound<'_, PyAny>,
        timeout: Option<f64>,
    ) -> PyResult<()> {
        let conn = conn(&self.res, &self.conn)?;
        let value = to_value(value, &self.ty(), self.res.bundle())?;
        let res = &self.res;
        let t = self::timeout(timeout).or(conn.timeout);
        py.detach(|| res.write_blocking(conn.client.cmd(), &value, t))
            .map_err(|e| self.raise(py, e))
    }

    /// Serialize a value as it is sent to a device.
    fn encode<'py>(
        &self,
        py: Python<'py>,
        value: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let ty = self.ty();
        let value = to_value(value, &ty, self.res.bundle())?;
        let bytes = value
            .ser_shrink_wrap_dyn(&ty, self.res.bundle())
            .map_err(|e| PyTypeError::new_err(format!("{e:#}")))?;
        Ok(PyBytes::new(py, &bytes))
    }

    /// Deserialize a value as sent by a device.
    fn decode(&self, py: Python<'_>, data: &[u8]) -> PyResult<Py<PyAny>> {
        let ty = self.ty();
        let value = ValueOwned::des_shrink_wrap_dyn(data, &ty, self.res.bundle())
            .map_err(|e| WireWeaverError::new_err(format!("{e:#}")))?;
        Ok(to_py(py, &value, &ty, self.res.bundle())?.unbind())
    }

    /// Deserialize a `Series<T>` value as sent by a device into numpy columns: a `dict` of field path -> array
    /// over all items (masked where an item doesn't have the field).
    fn decode_columns<'py>(&self, py: Python<'py>, data: &[u8]) -> PyResult<Bound<'py, PyDict>> {
        decode_columns(py, data, &self.ty(), self.res.bundle())
    }

    fn __repr__(&self) -> String {
        repr_with_docs("property", &self.res)
    }

    #[getter]
    fn doc(&self) -> String {
        docs(&self.res)
    }

    #[getter]
    fn path(&self) -> String {
        self.res.path().to_string()
    }

    #[getter]
    fn signature(&self) -> String {
        signature(&self.res)
    }
}

// ---------------------------------------------------------------------------------------------------------------------

/// Stream from a device: `open()`, then `recv()` or iterate over it, `close()`. Also a context manager:
/// `with dev.samples as s: for x in s: ...`.
#[pyclass(module = "wire_weaver", frozen)]
pub struct Stream {
    res: DynResource,
    conn: Option<Arc<Conn>>,
    stream: Mutex<Option<Open<DynStream>>>,
}

impl Stream {
    /// One look at the open stream: what `f` gives, an end kept, so that the next look doesn't wait for more.
    fn look<T>(
        &self,
        py: Python<'_>,
        f: impl FnOnce(&mut DynStream) -> Result<Option<T>, StreamError>,
    ) -> Result<Option<T>, RecvError> {
        let mut guard = self.stream.locked(py);
        let open = guard.as_mut().ok_or_else(|| {
            WireWeaverError::new_err(format!("'{}' is not open", self.res.path()))
        })?;
        if let Some(ended) = open.ended {
            return Err(RecvError::Ended(ended));
        }
        f(&mut open.stream).map_err(|e| {
            let e = RecvError::from(e);
            if let RecvError::Ended(ended) = e {
                open.ended = Some(ended);
            }
            e
        })
    }

    fn raise(&self, e: RecvError) -> PyErr {
        e.raise(self.res.path())
    }

    fn item_to_py(&self, py: Python<'_>, value: ValueOwned) -> PyResult<Py<PyAny>> {
        let ty = match self.res.kind() {
            Ok(DynResourceKind::Stream { ty, .. }) => ty.clone(),
            _ => unreachable!("Stream wraps a stream"),
        };
        Ok(to_py(py, &value, &ty, self.res.bundle())?.unbind())
    }

    /// Wait for one item, None on timeout.
    fn recv_inner(
        &self,
        py: Python<'_>,
        timeout: Option<f64>,
    ) -> Result<Option<ValueOwned>, RecvError> {
        let conn = conn(&self.res, &self.conn)?;
        ended::wait(py, self::timeout(timeout), |slice| {
            self.look(py, |stream| {
                py.detach(|| {
                    conn.runtime
                        .block_on(async { tokio::time::timeout(slice, stream.recv()).await })
                })
                .ok()
                .transpose()
            })
        })
    }

    /// Wait for the rest of the next batch, or the next one whole (API-41), None on timeout.
    fn recv_batch_inner(
        &self,
        py: Python<'_>,
        timeout: Option<f64>,
    ) -> Result<Option<Vec<wire_weaver_client::BatchItem<ValueOwned>>>, RecvError> {
        let conn = conn(&self.res, &self.conn)?;
        ended::wait(py, self::timeout(timeout), |slice| {
            self.look(py, |stream| {
                py.detach(|| {
                    conn.runtime
                        .block_on(async { tokio::time::timeout(slice, stream.recv_batch()).await })
                })
                .ok()
                .transpose()
            })
        })
    }
}

#[pymethods]
impl Stream {
    /// Subscribe and ask a device to start the stream, again when it ended, by calling its stream function with
    /// `args` (positional or by keyword). Returns the function's result (its `Ok` value, None without one), raises
    /// `RemoteError` for an `Err`. Does nothing on an open stream, unless it takes arguments.
    #[pyo3(signature = (*args, **kwargs))]
    fn open(
        &self,
        py: Python<'_>,
        args: &Bound<'_, PyTuple>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let conn = conn(&self.res, &self.conn)?;
        let (defs, return_ty) = self.res.stream_fn().unwrap_or_default();
        let values = py_args(&self.res, defs, args, kwargs)?;
        let mut guard = self.stream.locked(py);
        if guard.as_ref().is_some_and(|open| open.ended.is_none()) {
            if defs.is_empty() && return_ty.is_none() {
                return Ok(py.None());
            }
            return Err(WireWeaverError::new_err(format!(
                "'{}' is open already",
                self.res.path()
            )));
        }
        // the ended one unsubscribes before the new one subscribes
        *guard = None;
        let res = &self.res;
        let opened = py
            .detach(|| res.stream_with_blocking(conn.client.cmd(), &values))
            .map_err(client_err)?;
        let (value, stream) = open_result(res, opened);
        *guard = stream.map(Open::new);
        drop(guard);
        return_to_py(py, res, value, return_ty)
    }

    /// Ask a device to stop the stream and unsubscribe; nothing is asked of one that ended.
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        let open = self.stream.locked(py).take();
        match open {
            Some(Open {
                stream,
                ended: None,
            }) => ended::closed(py.detach(|| stream.close_blocking())),
            _ => Ok(()),
        }
    }

    /// Wait for the next item, `timeout` in seconds (None waits forever), raises TimeoutError, and `Disconnected`
    /// once the connection is gone. A `for` loop over the stream ends there.
    #[pyo3(signature = (timeout=None))]
    fn recv(&self, py: Python<'_>, timeout: Option<f64>) -> PyResult<Py<PyAny>> {
        match self.recv_inner(py, timeout).map_err(|e| self.raise(e))? {
            Some(value) => self.item_to_py(py, value),
            None => Err(pyo3::exceptions::PyTimeoutError::new_err(format!(
                "no item from '{}'",
                self.res.path()
            ))),
        }
    }

    /// Next item if one is already received, None otherwise.
    fn try_recv(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let item = self
            .look(py, |stream| stream.try_recv())
            .map_err(|e| self.raise(e))?;
        item.map(|v| self.item_to_py(py, v)).transpose()
    }

    /// Wait for the rest of the next batch, or the next one whole (API-41): a `dict` with `t` (seconds of device
    /// time, an array, `None` for an untimed stream) and the item type's own fields, each a numpy array over the
    /// batch's items. An item of a stream that isn't batched is a batch of one. `timeout` in seconds, raises
    /// TimeoutError.
    #[pyo3(signature = (timeout=None))]
    fn recv_batch<'py>(
        &self,
        py: Python<'py>,
        timeout: Option<f64>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let items = self
            .recv_batch_inner(py, timeout)
            .map_err(|e| self.raise(e))?
            .ok_or_else(|| {
                pyo3::exceptions::PyTimeoutError::new_err(format!(
                    "no batch from '{}'",
                    self.res.path()
                ))
            })?;
        let ty = match self.res.kind() {
            Ok(DynResourceKind::Stream { ty, .. }) => ty.clone(),
            _ => unreachable!(),
        };
        crate::columns::batch_dict(py, None, &items, &ty, self.res.bundle())
    }

    fn __iter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __next__(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        match self.recv_inner(py, None) {
            Ok(value) => value.map(|v| self.item_to_py(py, v)).transpose(),
            Err(e) => e.stop(),
        }
    }

    fn __enter__(slf: Py<Self>, py: Python<'_>) -> PyResult<Py<Self>> {
        slf.get().open(py, &PyTuple::empty(py), None)?;
        Ok(slf)
    }

    #[pyo3(signature = (*_args))]
    fn __exit__(&self, py: Python<'_>, _args: &Bound<'_, PyTuple>) -> PyResult<bool> {
        self.close(py)?;
        Ok(false)
    }

    /// Deserialize an item as sent by a device.
    fn decode(&self, py: Python<'_>, data: &[u8]) -> PyResult<Py<PyAny>> {
        let ty = match self.res.kind() {
            Ok(DynResourceKind::Stream { ty, .. }) => ty.clone(),
            _ => unreachable!(),
        };
        if ty.is_byte_slice(self.res.bundle()).unwrap_or(false) {
            return Ok(PyBytes::new(py, data).into_any().unbind());
        }
        let value = ValueOwned::des_shrink_wrap_dyn(data, &ty, self.res.bundle())
            .map_err(|e| WireWeaverError::new_err(format!("{e:#}")))?;
        self.item_to_py(py, value)
    }

    /// Deserialize a `Series<T>` item as sent by a device into numpy columns: a `dict` of field path -> array
    /// over all items of it (masked where an item doesn't have the field).
    fn decode_columns<'py>(&self, py: Python<'py>, data: &[u8]) -> PyResult<Bound<'py, PyDict>> {
        let ty = match self.res.kind() {
            Ok(DynResourceKind::Stream { ty, .. }) => ty.clone(),
            _ => unreachable!(),
        };
        decode_columns(py, data, &ty, self.res.bundle())
    }

    fn __repr__(&self) -> String {
        repr_with_docs("stream", &self.res)
    }

    #[getter]
    fn doc(&self) -> String {
        docs(&self.res)
    }

    #[getter]
    fn path(&self) -> String {
        self.res.path().to_string()
    }

    #[getter]
    fn signature(&self) -> String {
        signature(&self.res)
    }
}

// ---------------------------------------------------------------------------------------------------------------------

/// Sink on a device: `open()`, `send(value)`, `close()`. Also a context manager.
#[pyclass(module = "wire_weaver", frozen)]
pub struct Sink {
    res: DynResource,
    conn: Option<Arc<Conn>>,
    sink: Mutex<Option<DynSink>>,
}

impl Sink {
    fn ty(&self) -> TypeOwned {
        match self.res.kind() {
            Ok(DynResourceKind::Stream { ty, .. }) => ty.clone(),
            _ => unreachable!("Sink wraps a sink"),
        }
    }
}

impl Sink {
    /// The sink, prepared on first use.
    fn prepared<'a>(
        &self,
        py: Python<'_>,
        guard: &'a mut std::sync::MutexGuard<'_, Option<DynSink>>,
    ) -> PyResult<&'a mut DynSink> {
        let conn = conn(&self.res, &self.conn)?;
        if guard.is_none() {
            let res = &self.res;
            **guard = Some(
                py.detach(|| res.sink_blocking(conn.client.cmd()))
                    .map_err(client_err)?,
            );
        }
        Ok(guard.as_mut().expect("just set"))
    }
}

#[pymethods]
impl Sink {
    /// Open the sink. A credit sink starts a new session, a random one or `session` (an int, not 0) when given: the
    /// device continues where it is in a session it has.
    #[pyo3(signature = (session = None))]
    fn open(&self, py: Python<'_>, session: Option<u32>) -> PyResult<()> {
        let mut guard = self.sink.locked(py);
        let sink = self.prepared(py, &mut guard)?;
        match session {
            Some(session) => {
                let session = NonZeroU32::new(session)
                    .ok_or_else(|| PyValueError::new_err("session: 0 is not a session"))?;
                py.detach(|| sink.open_session_blocking(session))
            }
            None => py.detach(|| sink.open_blocking()),
        }
        .map_err(stream_err)
    }

    /// Credit sinks: `(session, pos)`, where the device is in the session, every unit before `pos` is on the device.
    /// Save it with what the program sent, `resume(cursor)` continues from it after a restart. None outside a
    /// session and for other sinks.
    #[getter]
    fn cursor(&self, py: Python<'_>) -> Option<(u32, u64)> {
        let guard = self.sink.locked(py);
        guard
            .as_ref()
            .and_then(|sink| sink.cursor())
            .map(|c| (c.session.0, c.pos.0))
    }

    /// Credit sinks: continue the session of `cursor` (a `(session, pos)` saved from `cursor`) after a restart of the
    /// program, instead of `open()`. Returns the position where the device is, at or after `pos`: continue the
    /// program's own data from there. Raises `SessionLost` when the device no longer has the session (it rebooted).
    fn resume(&self, py: Python<'_>, cursor: (u32, u64)) -> PyResult<u64> {
        let mut guard = self.sink.locked(py);
        let sink = self.prepared(py, &mut guard)?;
        let cursor = wire_weaver_client::StreamCursor {
            session: shrink_wrap::UVlq32(cursor.0),
            pos: shrink_wrap::UVlq64(cursor.1),
        };
        py.detach(|| sink.resume_blocking(cursor))
            .map_err(stream_err)
    }

    /// Close the sink. On a credit sink it waits until the device accepted everything first, and raises `Disconnected`
    /// when the connection went before that.
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        let sink = self.sink.locked(py).take();
        if let Some(mut sink) = sink {
            py.detach(|| sink.close_blocking()).map_err(stream_err)?;
        }
        Ok(())
    }

    /// Send one item, `bytes` for a byte slice sink. On a credit sink it takes `units` positions (at least 1): by
    /// default one per value, the bytes of a byte sink's payload.
    #[pyo3(signature = (value, units = None))]
    fn send(&self, py: Python<'_>, value: &Bound<'_, PyAny>, units: Option<u64>) -> PyResult<()> {
        let value = to_value(value, &self.ty(), self.res.bundle())?;
        let mut guard = self.sink.locked(py);
        let sink = guard.as_mut().ok_or_else(|| {
            WireWeaverError::new_err(format!("'{}' is not open", self.res.path()))
        })?;
        match units {
            Some(units) => py.detach(|| sink.send_units_blocking(&value, units)),
            None => py.detach(|| sink.send_blocking(&value)),
        }
        .map_err(stream_err)
    }

    /// Credit sinks (`#[credit]`): wait until the device accepted everything sent so far, resending what was lost.
    /// Does nothing for other sinks. `close()` flushes too.
    fn flush(&self, py: Python<'_>) -> PyResult<()> {
        let mut guard = self.sink.locked(py);
        let sink = guard.as_mut().ok_or_else(|| {
            WireWeaverError::new_err(format!("'{}' is not open", self.res.path()))
        })?;
        py.detach(|| sink.flush_blocking()).map_err(stream_err)
    }

    /// True for a sink with credit-based flow control: `send()` waits until the device has room.
    #[getter]
    fn credit(&self) -> bool {
        matches!(
            self.res.kind(),
            Ok(DynResourceKind::Stream { flow: Some(_), .. })
        )
    }

    /// Credit sinks: `(accepted, sent)` units in this session (one per value, the bytes of a byte sink's payloads),
    /// None for other sinks or before `open()`.
    #[getter]
    fn progress(&self, py: Python<'_>) -> Option<(u64, u64)> {
        let guard = self.sink.locked(py);
        guard.as_ref().and_then(|sink| sink.credit_progress())
    }

    /// Credit sinks: send `Query` after `query_interval` s without credit, fail after `stall_timeout` s
    /// without progress (None waits forever). Call it after `open()`.
    #[pyo3(signature = (query_interval = 1.0, stall_timeout = Some(30.0)))]
    fn set_credit_config(
        &self,
        py: Python<'_>,
        query_interval: f64,
        stall_timeout: Option<f64>,
    ) -> PyResult<()> {
        let config = wire_weaver_client::CreditConfig {
            query_interval: Duration::try_from_secs_f64(query_interval)
                .map_err(|e| PyValueError::new_err(format!("query_interval: {e}")))?,
            stall_timeout: stall_timeout
                .map(Duration::try_from_secs_f64)
                .transpose()
                .map_err(|e| PyValueError::new_err(format!("stall_timeout: {e}")))?,
        };
        let mut guard = self.sink.locked(py);
        let sink = guard.as_mut().ok_or_else(|| {
            WireWeaverError::new_err(format!("'{}' is not open", self.res.path()))
        })?;
        sink.set_credit_config(config);
        Ok(())
    }

    fn __enter__(slf: Py<Self>, py: Python<'_>) -> PyResult<Py<Self>> {
        slf.get().open(py, None)?;
        Ok(slf)
    }

    #[pyo3(signature = (*args))]
    fn __exit__(&self, py: Python<'_>, args: &Bound<'_, PyTuple>) -> PyResult<bool> {
        let raised = args.get_item(0).is_ok_and(|ty| !ty.is_none());
        match self.close(py) {
            // the body's exception says why
            Err(e) if raised && e.is_instance_of::<crate::Disconnected>(py) => Ok(false),
            result => result.map(|()| false),
        }
    }

    /// Serialize an item as it is sent to a device.
    fn encode<'py>(
        &self,
        py: Python<'py>,
        value: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let ty = self.ty();
        if ty.is_byte_slice(self.res.bundle()).unwrap_or(false) {
            let bytes: Vec<u8> = value.extract()?;
            return Ok(PyBytes::new(py, &bytes));
        }
        let value = to_value(value, &ty, self.res.bundle())?;
        let bytes = value
            .ser_shrink_wrap_dyn(&ty, self.res.bundle())
            .map_err(|e| PyTypeError::new_err(format!("{e:#}")))?;
        Ok(PyBytes::new(py, &bytes))
    }

    fn __repr__(&self) -> String {
        repr_with_docs("sink", &self.res)
    }

    #[getter]
    fn doc(&self) -> String {
        docs(&self.res)
    }

    #[getter]
    fn path(&self) -> String {
        self.res.path().to_string()
    }

    #[getter]
    fn signature(&self) -> String {
        signature(&self.res)
    }
}
