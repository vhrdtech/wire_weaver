//! The tokio runtime every connection of the module runs on.

use pyo3::prelude::*;
use std::sync::{Mutex, PoisonError};
use tokio::runtime::{Builder, Runtime};

/// The runtime, and the process it was started in.
// spirit-level: allow(static-interior-mutability) one runtime serves the process, and a fork must replace it, so it is
// not set once; a pyo3 module has no owner of its own to keep it in
static RUNTIME: Mutex<Option<(u32, &'static Runtime)>> = Mutex::new(None);

/// The runtime of this process, started at the first call: `connect()` uses it, and so does an extension module that
/// connects a generated client of its own. It is never stopped. A forked process (`multiprocessing`) starts another
/// one, as the threads of the first are not in it.
pub fn runtime() -> PyResult<&'static Runtime> {
    // held only while a runtime starts, which leaves nothing half done
    let mut slot = RUNTIME.lock().unwrap_or_else(PoisonError::into_inner);
    let process = std::process::id();
    if let Some((started_in, runtime)) = *slot
        && started_in == process
    {
        return Ok(runtime);
    }
    let runtime = Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let runtime: &'static Runtime = Box::leak(Box::new(runtime));
    *slot = Some((process, runtime));
    Ok(runtime)
}
