//! Python module talking to any WireWeaver device, without generated code: the API tree (traits, methods,
//! properties, streams) is built at runtime from the device introspection data, or from an API crate.
//!
//! ```python
//! import wire_weaver as ww
//!
//! dev = ww.connect(vid_pid=(0xc0de, 0xcafe))
//! dev                                  # resource tree with signatures
//! dev.led_on()
//! dev.channel[1].gain.write(0.5)
//! with dev.samples as samples:
//!     for s in samples: ...
//! ```
//!
//! See `convert` for how values map to Python objects.
//!
//! The extension module itself is the `wire_weaver_wheel` crate, whose `#[pymodule]` calls [`init`].
//!
//! # In another extension module
//!
//! A module of its own (Rust, pyo3) over a generated client holds these classes too (TOOL-48): [`register`] adds them
//! to it, [`runtime`] is the runtime both connect on, [`device`] shows an open connection as the tree above,
//! [`Quantity`] converts from and to `ww_quantity::DynQuantity`, and [`client_err`] and [`stream_err`] raise its
//! errors. The classes are those of the extension module they are linked into: a `Quantity` of the `wire_weaver`
//! wheel is another class. The two calculate, compare and are written like one, by their numbers and units;
//! [`AnyQuantity`] takes either as an argument.

mod arming;
mod columns;
mod convert;
mod describe;
mod ended;
mod hold;
mod locked;
mod mount;
mod observe;
mod opaque;
mod positioned;
mod quantity;
mod requantize;
mod runtime;
mod tree;

pub use quantity::{AnyQuantity, Quantity};
pub use runtime::runtime;

use pyo3::create_exception;
use pyo3::exceptions::{PyException, PyTimeoutError, PyValueError};
use pyo3::prelude::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tree::{Array, Method, Node, Property, Sink, Stream};
use wire_weaver_client::{
    ClientConfig, Commander, DynClient, DynResource, Error, RawStreamEvent, StreamError,
};

create_exception!(
    wire_weaver,
    WireWeaverError,
    PyException,
    "Connection, protocol or device error."
);
create_exception!(
    wire_weaver,
    RemoteError,
    WireWeaverError,
    "A method returned `Err(e)`: `e` is in the `value` attribute, the `ww_error::CommonError` in it (if any) in `common`. A common error of any item (`Busy`, `InUse`, ..., STD-16) is in `common` with `value` `None`."
);

create_exception!(
    wire_weaver,
    Disconnected,
    WireWeaverError,
    "The connection is gone: the other side closed it or went away, or `disconnect()` was called. Every later call raises it too, connect again to go on."
);

create_exception!(
    wire_weaver,
    SessionLost,
    WireWeaverError,
    "The device lost a credit sink's session (it rebooted): what was sent from `device_at` on is gone, start over."
);

create_exception!(
    wire_weaver,
    HoldLost,
    WireWeaverError,
    "The hold on the level is lost: the message says when and why, `level` names the level, `ago` is the time since in seconds. Calls and writes there raise it until the level is taken again."
);

create_exception!(
    wire_weaver,
    ArmingLost,
    WireWeaverError,
    "The level this program armed is lost: the message says when and why, `level` names the level, `ago` is the time since in seconds, `why` is `closed`, `time_over`, `lost`, `stopped`, `left`, `going_down`, `start`, `unknown_id`, `silent` or `other`, `failed` counts the safe values the device could not write, `None` where it doesn't say. Calls and writes there raise it until the level is armed again."
);

create_exception!(
    wire_weaver,
    SlotEmpty,
    WireWeaverError,
    "Nothing is mounted in the slot, or what was mounted there is gone: nothing ran. The slot's `presence` says when something is there again."
);

create_exception!(
    wire_weaver,
    SlotChanged,
    WireWeaverError,
    "Another API was mounted in the slot since the resource was taken from it: nothing ran. Take the resource from the device again, `dev.hub.lamp`: it is looked up in what is mounted now."
);

/// The Python exception for a client's error: `TimeoutError`, `Disconnected`, `HoldLost`, `ArmingLost`, `SlotEmpty`,
/// `SlotChanged`, `RemoteError` for a common error, `WireWeaverError` for the rest.
pub fn client_err(e: Error) -> PyErr {
    match e {
        Error::Timeout => PyTimeoutError::new_err("no response from device"),
        e if ended::is_link_gone(&e) => {
            Disconnected::new_err(format!("the connection is closed ({e})"))
        }
        Error::HoldLost(lost) => Python::attach(|py| hold::lost_error(py, &lost)),
        Error::ArmingLost(lost) => Python::attach(|py| arming::lost_error(py, &lost)),
        e if mount::is_empty(&e) => SlotEmpty::new_err(err_msg(e)),
        e @ Error::MountChanged { .. } => SlotChanged::new_err(err_msg(e)),
        Error::Common(reply) => Python::attach(|py| common_error(py, &reply)),
        e => match e.common() {
            Some(c) => Python::attach(|py| common_error(py, &c.clone().into())),
            None => WireWeaverError::new_err(err_msg(e)),
        },
    }
}

/// `RemoteError` for a common error (STD-16) of an item without an error type of its own: the error in `common`
/// (`"Busy"`, `{"InUse": {"by": "USART2"}}`), `value` is `None`, the message its text.
pub(crate) fn common_error(py: Python<'_>, reply: &wire_weaver_client::CommonReply) -> PyErr {
    let c = reply.common();
    let err = RemoteError::new_err(reply.to_string());
    let value = err.value(py);
    // `setattr` on a freshly made exception can't fail
    _ = value.setattr("value", py.None());
    _ = value.setattr("common", convert::common_to_py(py, c, Some(reply)));
    err
}

/// Error message without the `Other error: '..'` wrapping.
pub(crate) fn err_msg(e: Error) -> String {
    match e {
        Error::Other(msg) => msg,
        e => e.to_string(),
    }
}

/// The Python exception for the error of a stream, an observer or a sink.
pub fn stream_err(e: StreamError) -> PyErr {
    match e {
        StreamError::Other(e) => client_err(e),
        StreamError::Closed | StreamError::UnexpectedEvent(RawStreamEvent::Disconnected) => {
            Disconnected::new_err("the connection is closed")
        }
        e @ StreamError::SinkSessionLost { .. } => SessionLost::new_err(e.to_string()),
        e => WireWeaverError::new_err(e.to_string()),
    }
}

/// Connection shared by all resource objects of a device.
pub(crate) struct Conn {
    pub(crate) client: DynClient,
    pub(crate) runtime: &'static tokio::runtime::Runtime,
    /// Request timeout, None for the client default.
    pub(crate) timeout: Option<Duration>,
    /// The mount slots looked into, and the slot this is the inside of.
    pub(crate) mounts: mount::Mounts,
}

/// Connected device, its API resources are attributes: `dev.led_on()`, `dev.channel[0].gain.read()`.
/// Use `dev["name"]` for a resource whose name clashes with one of the methods below.
#[pyclass(module = "wire_weaver", frozen)]
pub struct Device {
    root: Node,
    conn: Arc<Conn>,
}

impl Device {
    fn new(
        client: DynClient,
        bundle: Arc<wire_weaver_client::ww_self::ApiBundleOwned>,
        runtime: &'static tokio::runtime::Runtime,
        timeout: Option<Duration>,
    ) -> Self {
        let conn = Arc::new(Conn {
            client,
            runtime,
            timeout,
            mounts: mount::Mounts::default(),
        });
        Device {
            root: Node {
                res: DynResource::root(bundle),
                conn: Some(conn.clone()),
            },
            conn,
        }
    }
}

/// An open connection as the tree of its API's resources, for an extension module that holds a generated client:
/// `client` is its `Commander`, `timeout` the default request timeout, `None` for the client's. Both use the one
/// connection: it closes when the last of them is dropped, or when either disconnects. A program with introspection
/// disabled is refused, and so is a call from within a runtime's task, as it may read the introspection data.
pub fn device(py: Python<'_>, client: &Commander, timeout: Option<Duration>) -> PyResult<Device> {
    let client = DynClient::sharing(client);
    let bundle = py.detach(|| introspect(&client, None))?;
    Ok(Device::new(client, bundle, runtime()?, timeout))
}

#[pymethods]
impl Device {
    fn __getattr__(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        self.root.child(py, name)
    }

    fn __getitem__(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        self.root
            .child(py, name)
            .map_err(|e| pyo3::exceptions::PyKeyError::new_err(e.value(py).to_string()))
    }

    fn __dir__(&self) -> Vec<String> {
        let mut names = self.root.names();
        names.extend(["api", "describe", "info", "disconnect"].map(String::from));
        names
    }

    fn __repr__(&self, py: Python<'_>) -> String {
        self.root.tree(py)
    }

    /// API root, same resources as the device itself.
    #[getter]
    fn api(&self) -> Node {
        Node {
            res: self.root.res.clone(),
            conn: self.root.conn.clone(),
        }
    }

    /// The calls and types of the API as plain data, see [Node.describe](Node::describe).
    fn describe<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
        describe::describe(py, &self.root.res, Some(&self.conn))
    }

    /// API, link and protocol versions reported by the device, its wire version (EVO-24) and the hello generations
    /// this connection agreed on (EVO-23); crate versions are for display, the wire version is what link setup and
    /// `#[since]` decide on.
    #[getter]
    fn info(&self) -> String {
        let info = self.conn.client.device_api_info();
        let wire = info
            .user_api_wire
            .map(|w| w.to_string())
            .unwrap_or_else(|| "none".to_string());
        format!(
            "API: {:?}\nAPI wire version: {wire}\nAPI model: {:?}\nLink: {:?}\nHello generations: {}\nMax message size: {}",
            info.user_api_version,
            info.api_model_version,
            info.link_version,
            info.generations,
            info.max_message_size
        )
    }

    /// The device's wire version as `(line, revision)`, `(1, 2)` for w1.2, `None` when it reports none: what a script
    /// talking to several wire lines of one API compares (`dev.wire >= (2, 1)`), see [info](Self::info).
    #[getter]
    fn wire(&self) -> Option<(u32, u32)> {
        self.conn
            .client
            .device_api_info()
            .user_api_wire
            .map(|w| (w.line.0, w.revision.0))
    }

    /// Disconnect from the device; nothing happens when the connection is gone already. Also done when the last object
    /// referring to it is garbage collected.
    fn disconnect(&self, py: Python<'_>) -> PyResult<()> {
        let conn = &self.conn;
        match py.detach(|| conn.client.disconnect().blocking()) {
            // the other side was first
            Err(e) if ended::is_link_gone(&e) => Ok(()),
            result => result.map_err(client_err),
        }
    }

    fn __enter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    #[pyo3(signature = (*_args))]
    fn __exit__(&self, py: Python<'_>, _args: &Bound<'_, pyo3::types::PyTuple>) -> PyResult<bool> {
        self.disconnect(py)?;
        Ok(false)
    }
}

/// The connected client's introspection data, or `bundle` when given (`connect(api=...)`), fetched fresh otherwise
/// (`hub()` has no `api` of its own: the hub always introspects).
fn introspect(
    client: &DynClient,
    bundle: Option<Arc<wire_weaver_client::ww_self::ApiBundleOwned>>,
) -> PyResult<Arc<wire_weaver_client::ww_self::ApiBundleOwned>> {
    if let Some(bundle) = bundle {
        return Ok(bundle);
    }
    match client.device_introspect() {
        Some(introspect) => Ok(introspect.api_bundle.clone()),
        None => Ok(Arc::new(
            client
                .cmd()
                .introspect()
                .get_blocking()
                .map_err(|e| WireWeaverError::new_err(format!("{e:#}")))?
                .ok_or_else(|| {
                    WireWeaverError::new_err(
                        "device has introspection disabled, pass its API: \
                         connect(api=wire_weaver.load_api(\"path/to/api_crate\"))",
                    )
                })?,
        )),
    }
}

/// Connect to a device and build its API from introspection data (or from `api`, see `load_api`).
///
/// Filters select which device to connect to, a USB device is used unless `rtt`, `websocket_url`, `local_socket` or
/// `hub_device` is given. `websocket_url` connects to the device at that `ws://` address, such as a device simulated
/// on this PC (`ws://127.0.0.1:8080/ww`); the USB filters don't apply to it.
/// `local_socket` connects to the program on this PC that serves its API at that path: a Unix socket, on Windows a
/// named pipe (TOOL-27). The connection stays until `disconnect()`; once the program is gone calls raise
/// `Disconnected`. The USB filters don't apply to it.
/// `hub_device` goes straight to the ww hub by this device key (`usb:<vid>:<pid>:<serial>`, `inproc:<path>`,
/// `ww hub status` lists them), skipping enumeration and the other filters. `timeout` is the default request
/// timeout in seconds.
#[pyfunction]
#[pyo3(signature = (
    *,
    vid_pid=None,
    serial=None,
    serial_contains=None,
    user_label=None,
    product_contains=None,
    manufacturer_contains=None,
    implements_api=None,
    rtt=None,
    rtt_speed_hz=None,
    rtt_elf=None,
    websocket_url=None,
    local_socket=None,
    hub_device=None,
    timeout=None,
    api=None,
))]
#[allow(
    clippy::too_many_arguments,
    reason = "the arguments are independent inputs, a parameter struct would only rename them"
)]
fn connect(
    py: Python<'_>,
    vid_pid: Option<(u16, u16)>,
    serial: Option<String>,
    serial_contains: Option<String>,
    user_label: Option<String>,
    product_contains: Option<String>,
    manufacturer_contains: Option<String>,
    implements_api: Option<(String, String)>,
    rtt: Option<String>,
    rtt_speed_hz: Option<u32>,
    rtt_elf: Option<PathBuf>,
    websocket_url: Option<String>,
    local_socket: Option<PathBuf>,
    hub_device: Option<String>,
    timeout: Option<f64>,
    api: Option<PyRef<'_, Node>>,
) -> PyResult<Device> {
    // notebooks and scripts say so in the client meta (CLT-41), everything else is detected
    let mut config = ClientConfig::new().client_meta(
        wire_weaver_client::ClientMeta::new().kind(wire_weaver_client::ClientKind::Notebook),
    );
    let without_usb = hub_device.is_some() || websocket_url.is_some() || local_socket.is_some();
    if let Some(key) = hub_device {
        config = config.hub_device(key);
    } else if let Some(url) = websocket_url {
        config = config.websocket_url(url).no_ww_usb();
    } else if let Some(path) = local_socket {
        let path = path.into_os_string().into_string().map_err(|path| {
            PyValueError::new_err(format!("local_socket: {path:?} is not valid Unicode"))
        })?;
        config = config.ipc_path(path);
    } else if let Some(target) = rtt {
        config = config.rtt(target, rtt_speed_hz);
        if let Some(elf) = rtt_elf {
            config = config.rtt_elf(elf);
        }
    } else {
        config = config.usb();
    }
    if !without_usb {
        if let Some((vid, pid)) = vid_pid {
            config = config.usb_id(wire_weaver_client::UsbId::new(vid, pid));
        }
        if let Some(s) = serial {
            config = config.serial_eq(s);
        }
        if let Some(s) = serial_contains {
            config = config.serial_contains(s);
        }
        if let Some(s) = user_label {
            config = config.user_label_eq(s);
        }
        if let Some(s) = product_contains {
            config = config.product_contains(s);
        }
        if let Some(s) = manufacturer_contains {
            config = config.manufacturer_contains(s);
        }
        if let Some((name, req)) = implements_api {
            let req = semver_req(&req)?;
            config = config.implements_api(name, req);
        }
    }
    let timeout = timeout.map(Duration::from_secs_f64);
    if let Some(t) = timeout {
        config = config.default_timeout(t);
    }
    let api_bundle = api.map(|node| node.res.bundle().clone());

    let runtime = runtime()?;
    let (client, bundle) = py.detach(|| -> PyResult<_> {
        let _guard = runtime.enter();
        let client = DynClient::from_config(config)
            .connect_blocking()
            .map_err(|e| WireWeaverError::new_err(format!("{e:#}")))?;
        let bundle = introspect(&client, api_bundle)?;
        Ok((client, bundle))
    })?;
    Ok(Device::new(client, bundle, runtime, timeout))
}

/// A client of the running ww hub's own API (`ww_hub_api`), starting the hub if none runs (CLT-39): `hub().info`,
/// `hub().registry.devices()`, `hub().registry.clients()`, `for e in hub().registry.events: ...` (a `Stream`, see
/// `connect()`'s example). `timeout` is the default request timeout in seconds.
#[pyfunction]
#[pyo3(signature = (*, timeout=None))]
fn hub(py: Python<'_>, timeout: Option<f64>) -> PyResult<Device> {
    let timeout = timeout.map(Duration::from_secs_f64);
    let runtime = runtime()?;
    let (client, bundle) = py.detach(|| -> PyResult<_> {
        let _guard = runtime.enter();
        let socket = runtime
            .block_on(wire_weaver_client::hub::ensure_running(true))
            .map_err(|e| WireWeaverError::new_err(e.to_string()))?;
        let mut config = ClientConfig::new()
            .hub_api_at(socket.display().to_string())
            .client_meta(
                wire_weaver_client::ClientMeta::new()
                    .kind(wire_weaver_client::ClientKind::Notebook),
            );
        if let Some(t) = timeout {
            config = config.default_timeout(t);
        }
        let client = DynClient::from_config(config)
            .connect_blocking()
            .map_err(|e| WireWeaverError::new_err(format!("{e:#}")))?;
        let bundle = introspect(&client, None)?;
        Ok((client, bundle))
    })?;
    Ok(Device::new(client, bundle, runtime, timeout))
}

/// What the hub `run_hub` serves gets, [set_hub_host].
static HUB_HOST: std::sync::OnceLock<ww_hub::HubHost> = std::sync::OnceLock::new();

/// Gives the hub this module serves (`run_hub`) what `host` holds: the wheel crate (vhrdtech/ww_tools, layer 7) passes
/// eventfull's capture host, so the hub records (SRV-64). Call it before the module is initialised; the first call
/// wins. Without it the hub records nothing.
pub fn set_hub_host(host: ww_hub::HubHost) {
    let _ = HUB_HOST.set(host);
}

/// Runs the ww hub (CLT-39) until it is idle, shut down, or finds another hub running; exit code for
/// `sys.exit(...)`. `python -m wire_weaver.hub` calls this when started with `WW_HUB_SERVE` set, the same as
/// `ww_hub::main_if_hub_with()` for a Rust program, with what [set_hub_host] gave.
#[pyfunction]
fn run_hub(py: Python<'_>) -> PyResult<i32> {
    let captures = HUB_HOST.get().and_then(|h| h.captures);
    py.detach(|| {
        ww_hub::run_blocking_with(ww_hub::HubConfig {
            captures: captures.map(|make| make()),
            ..ww_hub::HubConfig::from_env()?
        })
    })
    .map(|exit| match exit {
        ww_hub::Exit::Idle
        | ww_hub::Exit::Shutdown
        | ww_hub::Exit::AlreadyRunning
        | ww_hub::Exit::Handover => 0,
    })
    .map_err(|e| WireWeaverError::new_err(format!("ww hub: {e}")))
}

fn semver_req(req: &str) -> PyResult<wire_weaver_client::ww_version::semver::VersionReq> {
    req.parse()
        .map_err(|e| PyValueError::new_err(format!("version requirement '{req}': {e}")))
}

/// Load an API from its crate source (`path` to the directory with Cargo.toml), without a device.
/// `trait_name` selects the trait when there are several. Pass the result to `connect(api=...)` for a device with
/// introspection disabled, or use it offline to browse the API and `encode` / `decode` values.
#[pyfunction]
#[pyo3(signature = (path, trait_name=None))]
fn load_api(py: Python<'_>, path: PathBuf, trait_name: Option<String>) -> PyResult<Node> {
    let bundle = py
        .detach(|| {
            let mut bundle = wire_weaver_core::load(&path, trait_name, false)?;
            // generic types used with their arguments, concrete for encode / decode (API-43)
            wire_weaver_client::ww_self::generics::prepare(&mut bundle).map(|()| bundle)
        })
        .map_err(|e| WireWeaverError::new_err(format!("{e:#}")))?;
    Ok(Node {
        res: DynResource::root(Arc::new(bundle)),
        conn: None,
    })
}

/// Connected USB WireWeaver devices, one line each.
#[pyfunction]
fn list_devices(py: Python<'_>) -> PyResult<Vec<String>> {
    py.detach(|| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let devices = runtime
            .block_on(wire_weaver_client::list_usb_devices())
            .map_err(|e| WireWeaverError::new_err(format!("{e:#}")))?;
        Ok(devices.iter().map(|d| d.to_string()).collect())
    })
}

/// `sys.executable -m wire_weaver.hub` is how CLT-39 starts the hub from Python: the interpreter run with no
/// arguments doesn't serve it, so a plain `current_exe()` self-host (what `ww_hub::main_if_hub()` registers for a
/// Rust program) doesn't apply. Logged, never fatal: without it, Python just can't self-host (a `ww` on PATH still
/// can).
fn register_python_self_hosting(py: Python<'_>) {
    let exe = PyModule::import(py, "sys")
        .and_then(|sys| sys.getattr("executable"))
        .and_then(|exe| exe.extract::<String>());
    match exe {
        Ok(exe) if !exe.is_empty() => wire_weaver_client::hub::register_self_hosting_with(
            ww_hub::HUB_VERSION,
            PathBuf::from(exe),
            vec!["-m".to_string(), "wire_weaver.hub".to_string()],
        ),
        _ => {}
    }
}

/// Fills `m`, the `wire_weaver._wire_weaver` module, with the classes, functions and exceptions of this crate; the
/// `#[pymodule]` of the wheel crate (`wire_weaver_wheel` in vhrdtech/ww_tools) calls it.
pub fn init(m: &Bound<'_, PyModule>) -> PyResult<()> {
    register_python_self_hosting(m.py());
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add("HUB_VERSION", ww_hub::HUB_VERSION)?;
    m.add("VERSION_ARG", wire_weaver_client::hub::VERSION_ARG)?;
    m.add("SERVE_ENV", wire_weaver_client::hub::SERVE_ENV)?;
    m.add_function(wrap_pyfunction!(connect, m)?)?;
    m.add_function(wrap_pyfunction!(hub, m)?)?;
    m.add_function(wrap_pyfunction!(run_hub, m)?)?;
    m.add_function(wrap_pyfunction!(load_api, m)?)?;
    m.add_function(wrap_pyfunction!(list_devices, m)?)?;
    m.add_function(wrap_pyfunction!(requantize::requantize, m)?)?;
    register(m)
}

/// Adds the classes and exceptions of this crate to `m`, a module of the caller's, without the functions of the
/// `wire_weaver` module: its own `connect` and the like are up to it (TOOL-48).
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Device>()?;
    m.add_class::<quantity::Quantity>()?;
    m.add_class::<opaque::Opaque>()?;
    m.add_class::<requantize::Requantizer>()?;
    m.add_class::<Node>()?;
    m.add_class::<Array>()?;
    m.add_class::<Method>()?;
    m.add_class::<Property>()?;
    m.add_class::<Stream>()?;
    m.add_class::<positioned::PositionedStream>()?;
    m.add_class::<Sink>()?;
    m.add_class::<observe::Observer>()?;
    m.add_class::<hold::Hold>()?;
    m.add_class::<arming::Armed>()?;
    m.add("WireWeaverError", m.py().get_type::<WireWeaverError>())?;
    m.add("RemoteError", m.py().get_type::<RemoteError>())?;
    m.add("Disconnected", m.py().get_type::<Disconnected>())?;
    m.add("SessionLost", m.py().get_type::<SessionLost>())?;
    m.add("HoldLost", m.py().get_type::<HoldLost>())?;
    m.add("ArmingLost", m.py().get_type::<ArmingLost>())?;
    m.add("SlotEmpty", m.py().get_type::<SlotEmpty>())?;
    m.add("SlotChanged", m.py().get_type::<SlotChanged>())?;
    Ok(())
}
