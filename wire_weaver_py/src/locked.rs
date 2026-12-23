//! The one place this crate takes a lock and decides what poison means: a poisoned lock panics, as the thread that
//! poisoned it did, and the unit restarts clean.

use pyo3::Python;
use pyo3::sync::MutexExt;
use std::sync::{Mutex, MutexGuard};

/// Takes a [Mutex] with the interpreter attached, panicking when it is poisoned.
pub(crate) trait Locked<T> {
    /// The guard. Waits for it detached from the interpreter: the thread that holds the lock may need to attach
    /// again before it gives the lock back. Panics when another thread panicked while holding the lock.
    fn locked(&self, py: Python<'_>) -> MutexGuard<'_, T>;
}

impl<T> Locked<T> for Mutex<T> {
    fn locked(&self, py: Python<'_>) -> MutexGuard<'_, T> {
        self.lock_py_attached(py)
            .expect("lock poisoned: a thread panicked while holding it")
    }
}
