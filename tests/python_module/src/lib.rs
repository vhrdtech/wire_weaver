//! `wire_weaver`, the extension module of [`wire_weaver_py`] as built from this checkout, for the pytest files in
//! `tests/` (TOOL-27, TOOL-46, TOOL-47).

use pyo3::prelude::*;

#[pymodule]
#[pyo3(name = "wire_weaver")]
fn python_module(m: &Bound<'_, PyModule>) -> PyResult<()> {
    wire_weaver_py::init(m)
}
