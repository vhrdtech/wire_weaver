//! `scope_native`, an extension module of its own over a generated client (TOOL-48): it holds the classes of
//! [`wire_weaver_py`], takes and gives their `Quantity`, and shows its connection as the dynamic tree.

use local_socket::client::Client;
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use std::path::PathBuf;
use wire_weaver_py::Quantity;
use ww_quantity::{DynQuantity, DynUnit, Prefix, whole_number};
use ww_si::units::Volt;
use ww_si::{Fixed, prefix::Milli};

/// The test program's oscilloscope, through its generated client.
#[pyclass(frozen)]
struct Scope {
    client: Client,
}

#[pymethods]
impl Scope {
    /// Connects to the program that serves `path`.
    #[new]
    fn new(py: Python<'_>, path: PathBuf) -> PyResult<Self> {
        let runtime = wire_weaver_py::runtime()?;
        let client = py
            .detach(|| {
                let _guard = runtime.enter();
                Client::config(|c| c.ipc_path(path.display().to_string())).connect_blocking()
            })
            .map_err(|e| PyRuntimeError::new_err(format!("{e:#}")))?;
        Ok(Self { client })
    }

    /// Volts at the probe.
    #[getter]
    fn level(&self, py: Python<'_>) -> PyResult<Quantity> {
        let level = py
            .detach(|| self.client.read_level().blocking_read())
            .map_err(wire_weaver_py::client_err)?;
        Ok(DynQuantity::new(Prefix::Milli, whole_number(level.get().into()), volt()?).into())
    }

    #[setter]
    fn set_level(&self, py: Python<'_>, level: Bound<'_, Quantity>) -> PyResult<()> {
        // another unit than volts is refused
        let volts = level
            .get()
            .quantity()
            .convert(&volt()?)
            .map_err(PyValueError::new_err)?;
        let level = Fixed::<Volt, Milli, i32>::new((volts.to_f64() * 1000.0).round() as i32);
        py.detach(|| self.client.write_level(level).blocking_write())
            .map_err(wire_weaver_py::client_err)
    }

    // --8<-- [start:tree]
    /// The same connection as a tree built from introspection data.
    fn tree(&self, py: Python<'_>) -> PyResult<wire_weaver_py::Device> {
        wire_weaver_py::device(py, &self.client.cmd, None)
    }
    // --8<-- [end:tree]
}

fn volt() -> PyResult<DynUnit> {
    DynUnit::from_name("Volt").map_err(PyValueError::new_err)
}

#[pymodule]
fn scope_native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    wire_weaver_py::register(m)?;
    m.add_class::<Scope>()
}
