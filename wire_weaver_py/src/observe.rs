//! Observing a trait level's `+observe` properties without generated code (TOOL-11): `Node.observe(cfg)` returns
//! an [Observer], iterate it for a dict per update. Every sample of `+batched` properties (API-39) comes item by
//! item in `recv()`'s dicts, or as numpy columns per property from `recv_batch()`.

use crate::columns::batch_dict;
use crate::convert::to_py;
use crate::ended::{self, Ended, RecvError};
use crate::locked::Locked;
use crate::tree::timeout;
use crate::{Conn, WireWeaverError, client_err};
use pyo3::exceptions::{PyKeyError, PyTimeoutError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString, PyTuple};
use shrink_wrap::UNib32;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wire_weaver_client::observe::ObserveMode;
use wire_weaver_client::ww_client_server::ww_si::Micros;
use wire_weaver_client::ww_self::{TypeOwned, ValueOwned};
use wire_weaver_client::{BatchItem, DynObserved, DynObserver, DynResource, StreamError, seconds};

/// A level's `+observe` properties, by resource index.
type Props = Vec<(u32, String, TypeOwned)>;

/// `cfg` (a dict `{property_name: rate_ms}`, `rate_ms` is `None` for on-change instead of periodic, or
/// `{"samples": max_age_ms, "every": ms}` for every sample of a `+batched` property, `every` optional) into a
/// request for every property of `res`'s level named in it, or every observable property on-change when `cfg` is
/// `None`: the same default `ww observe <path>` (no `--rate`) uses.
fn parse_cfg(
    res: &DynResource,
    cfg: Option<&Bound<'_, PyDict>>,
) -> PyResult<(Props, BTreeMap<u32, ObserveMode>)> {
    let props = res.observable_properties().map_err(client_err)?;
    if props.is_empty() {
        return Err(WireWeaverError::new_err(format!(
            "'{}' has no `+observe` properties",
            res.path()
        )));
    }
    let entries = match cfg {
        None => props
            .iter()
            .map(|(index, ..)| {
                (
                    *index,
                    ObserveMode::OnChange {
                        min: Micros::new(UNib32(0)),
                    },
                )
            })
            .collect(),
        Some(cfg) => {
            let mut entries = BTreeMap::new();
            for (k, v) in cfg.iter() {
                let name = k.cast::<PyString>()?.to_str()?.to_string();
                let index = props
                    .iter()
                    .find(|(_, n, _)| n == &name)
                    .map(|(index, ..)| *index)
                    .ok_or_else(|| {
                        PyKeyError::new_err(format!(
                            "'{name}' is not an observable property of '{}'",
                            res.path()
                        ))
                    })?;
                let mode = if v.is_none() {
                    ObserveMode::OnChange {
                        min: Micros::new(UNib32(0)),
                    }
                } else if let Ok(samples) = v.cast::<PyDict>() {
                    let ms = |key: &str| -> PyResult<f64> {
                        Ok(match samples.get_item(key)? {
                            Some(v) if !v.is_none() => v.extract()?,
                            _ => 0.0,
                        })
                    };
                    if samples.get_item("samples")?.is_none() {
                        return Err(PyKeyError::new_err(format!(
                            "'{name}': a dict asks for every sample: {{\"samples\": max_age_ms, \"every\": ms}}"
                        )));
                    }
                    ObserveMode::Samples {
                        every: micros(ms("every")?),
                        max_age: micros(ms("samples")?),
                    }
                } else {
                    ObserveMode::Periodic {
                        every: micros(v.extract()?),
                    }
                };
                entries.insert(index, mode);
            }
            entries
        }
    };
    Ok((props, entries))
}

fn micros(ms: f64) -> Micros<UNib32> {
    Micros::new(UNib32((ms * 1_000.0).clamp(0.0, u32::MAX as f64) as u32))
}

/// Observer of a trait level's `+observe` properties (TOOL-11), from [crate::tree::Node::observe]. Iterate it (or
/// call `recv()`) for a dict per update: `{"values": {name: value, ...}, "samples": {name: [(t, value), ...]},
/// "t": seconds or None, "missed": int, "bytes": int}`; `samples` has every sample of the `+batched` properties
/// in the update (API-39), `values` the newest of each. Also a context manager; `close()` unsubscribes (so does
/// garbage collection).
#[pyclass(module = "wire_weaver", frozen)]
pub struct Observer {
    res: DynResource,
    conn: Arc<Conn>,
    props: Props,
    observer: Mutex<Option<DynObserver>>,
}

impl Observer {
    pub(crate) fn new(
        res: DynResource,
        conn: Arc<Conn>,
        cfg: Option<&Bound<'_, PyDict>>,
        py: Python<'_>,
    ) -> PyResult<Self> {
        let (props, entries) = parse_cfg(&res, cfg)?;
        let observer = {
            let res = &res;
            py.detach(|| res.observe_blocking(conn.client.cmd(), entries))
                .map_err(client_err)?
        };
        Ok(Observer {
            res,
            conn,
            props,
            observer: Mutex::new(Some(observer)),
        })
    }

    fn ty(&self, name: &str) -> Option<&TypeOwned> {
        self.props
            .iter()
            .find(|(_, n, _)| n == name)
            .map(|(_, _, ty)| ty)
    }

    /// `recv()`'s dict, or `recv_batch()`'s with `batches` in place of `samples`.
    fn observed_to_py(
        &self,
        py: Python<'_>,
        observed: DynObserved,
        columns: bool,
    ) -> PyResult<Py<PyAny>> {
        let bundle = self.res.bundle();
        let values = PyDict::new(py);
        for (name, value) in &observed.values {
            let Some(ty) = self.ty(name) else {
                continue;
            };
            values.set_item(name, to_py(py, value, ty, bundle)?)?;
        }
        let d = PyDict::new(py);
        d.set_item("values", values)?;
        if columns {
            d.set_item("batches", self.batches_to_py(py, &observed)?)?;
        } else {
            let samples = PyDict::new(py);
            for s in &observed.samples {
                let Some(ty) = self.ty(&s.name) else {
                    continue;
                };
                let items = s
                    .items
                    .iter()
                    .map(|(value, t)| Ok((t.as_ref().map(seconds), to_py(py, value, ty, bundle)?)))
                    .collect::<PyResult<Vec<_>>>()?;
                samples.set_item(&s.name, items)?;
            }
            d.set_item("samples", samples)?;
        }
        d.set_item("t", observed.t.as_ref().map(seconds))?;
        d.set_item("missed", observed.missed)?;
        d.set_item("bytes", observed.data_len)?;
        Ok(d.into_any().unbind())
    }

    /// `{name: {"t": array of seconds, <field>: array, ...}}`: the samples of each `+batched` property in the update
    /// as numpy columns, the same dict as a batched stream's `recv_batch()` (without `pos`).
    fn batches_to_py<'py>(
        &self,
        py: Python<'py>,
        observed: &DynObserved,
    ) -> PyResult<Bound<'py, PyDict>> {
        let batches = PyDict::new(py);
        for s in &observed.samples {
            let Some(ty) = self.ty(&s.name) else {
                continue;
            };
            let items: Vec<BatchItem<ValueOwned>> = s
                .items
                .iter()
                .map(|(value, t)| BatchItem {
                    t: *t,
                    value: value.clone(),
                })
                .collect();
            batches.set_item(
                &s.name,
                batch_dict(py, None, &items, ty, self.res.bundle())?,
            )?;
        }
        Ok(batches)
    }

    fn not_open(&self) -> PyErr {
        WireWeaverError::new_err(format!("'{}' is not open", self.res.path()))
    }

    fn raise(&self, e: RecvError) -> PyErr {
        e.raise(self.res.path())
    }

    /// One look at the observer: what `f` gives.
    fn look<T>(
        &self,
        py: Python<'_>,
        f: impl FnOnce(&mut DynObserver) -> Result<Option<T>, StreamError>,
    ) -> Result<Option<T>, RecvError> {
        let mut guard = self.observer.locked(py);
        let observer = guard.as_mut().ok_or_else(|| self.not_open())?;
        f(observer).map_err(|e| match RecvError::from(e) {
            // its element of a resource array was removed, the connection stays
            RecvError::Ended(_) if observer.is_ended() => RecvError::Ended(Ended::ByPeer),
            e => e,
        })
    }

    /// Wait for one update, None on timeout.
    fn next_inner(
        &self,
        py: Python<'_>,
        timeout: Option<f64>,
    ) -> Result<Option<DynObserved>, RecvError> {
        ended::wait(py, self::timeout(timeout), |slice| {
            self.look(py, |observer| {
                py.detach(|| {
                    self.conn
                        .runtime
                        .block_on(async { tokio::time::timeout(slice, observer.recv()).await })
                })
                .ok()
                .transpose()
            })
        })
    }
}

#[pymethods]
impl Observer {
    /// Wait for the next update, `timeout` in seconds (None waits forever), raises TimeoutError, and `Disconnected`
    /// once the connection is gone. A `for` loop over the observer ends there.
    #[pyo3(signature = (timeout=None))]
    fn recv(&self, py: Python<'_>, timeout: Option<f64>) -> PyResult<Py<PyAny>> {
        match self.next_inner(py, timeout).map_err(|e| self.raise(e))? {
            Some(observed) => self.observed_to_py(py, observed, false),
            None => Err(PyTimeoutError::new_err(format!(
                "no update from '{}'",
                self.res.path()
            ))),
        }
    }

    /// As `recv()`, with the samples of each `+batched` property (API-39) as numpy columns instead of a list:
    /// `"batches": {name: {"t": array of seconds, <field>: array, ...}}`, one array per leaf of the item, keyed as
    /// `decode_columns` and a batched stream's `recv_batch()`.
    #[pyo3(signature = (timeout=None))]
    fn recv_batch(&self, py: Python<'_>, timeout: Option<f64>) -> PyResult<Py<PyAny>> {
        match self.next_inner(py, timeout).map_err(|e| self.raise(e))? {
            Some(observed) => self.observed_to_py(py, observed, true),
            None => Err(PyTimeoutError::new_err(format!(
                "no update from '{}'",
                self.res.path()
            ))),
        }
    }

    /// Next update if one is already received, None otherwise.
    fn try_recv(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let observed = self.look(py, |o| o.try_recv()).map_err(|e| self.raise(e))?;
        observed
            .map(|o| self.observed_to_py(py, o, false))
            .transpose()
    }

    /// Change what this observer asks for (same shape as `observe()`'s `cfg`), its budget stays; returns the new
    /// budget in bytes/s.
    fn configure(&self, py: Python<'_>, cfg: Option<&Bound<'_, PyDict>>) -> PyResult<u32> {
        let (_, entries) = parse_cfg(&self.res, cfg)?;
        let granted = {
            let guard = self.observer.locked(py);
            let observer = guard.as_ref().ok_or_else(|| self.not_open())?;
            py.detach(|| observer.configure_blocking(entries))
                .map_err(client_err)?
        };
        Ok(granted.budget)
    }

    /// Bytes per second the level's updates may take on the link, None before the device answered or after `close()`.
    #[getter]
    fn budget(&self, py: Python<'_>) -> Option<u32> {
        self.observer
            .locked(py)
            .as_ref()?
            .granted()
            .map(|g| g.budget)
    }

    /// Properties the device did not apply, `{name: reason}`, e.g. `{"reading": "ModeNotSupported"}` from a firmware
    /// that takes no samples; empty before the device answered or after `close()`.
    #[getter]
    fn refused(&self, py: Python<'_>) -> std::collections::BTreeMap<String, String> {
        let observer = self.observer.locked(py);
        let Some(granted) = observer.as_ref().and_then(|o| o.granted()) else {
            return Default::default();
        };
        let props = self.res.observable_properties().unwrap_or_default();
        granted
            .refused
            .iter()
            .map(|r| {
                let name = props.iter().find(|(index, ..)| *index == r.index.get().0);
                let name =
                    name.map_or_else(|| format!("#{}", r.index.get().0), |(_, n, _)| n.clone());
                (name, format!("{:?}", r.reason))
            })
            .collect()
    }

    /// Updates dropped because this observer's queue on the host was full.
    #[getter]
    fn dropped(&self, py: Python<'_>) -> u64 {
        self.observer
            .locked(py)
            .as_ref()
            .map(DynObserver::dropped)
            .unwrap_or_default()
    }

    /// Unsubscribe from the device; also done when the last reference is garbage collected.
    fn close(&self, py: Python<'_>) {
        self.observer.locked(py).take();
    }

    fn __enter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    #[pyo3(signature = (*_args))]
    fn __exit__(&self, py: Python<'_>, _args: &Bound<'_, PyTuple>) -> bool {
        self.close(py);
        false
    }

    fn __iter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __next__(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        match self.next_inner(py, None) {
            Ok(observed) => observed
                .map(|o| self.observed_to_py(py, o, false))
                .transpose(),
            Err(e) => e.stop(),
        }
    }

    fn __repr__(&self) -> String {
        format!(
            "<observer {}: {}>",
            self.res.path(),
            self.props
                .iter()
                .map(|(_, name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}
