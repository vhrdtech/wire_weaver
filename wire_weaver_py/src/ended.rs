//! How a stream or observer that gives nothing more says so: `recv()` raises, a `for` loop ends (TOOL-27).

use crate::{Disconnected, WireWeaverError, stream_err};
use pyo3::prelude::*;
use std::time::{Duration, Instant};
use wire_weaver_client::ww_client_server::StreamSideband;
use wire_weaver_client::{Error, RawStreamEvent, StreamError};

/// How long a wait goes on before it looks for Ctrl+C.
const SLICE: Duration = Duration::from_millis(100);

/// Why nothing more comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    /// The connection is gone.
    Disconnected,
    /// The other side closed it, the connection stays.
    ByPeer,
}

/// An open stream, with why it ended once it did.
pub(crate) struct Open<S> {
    pub(crate) stream: S,
    pub(crate) ended: Option<Ended>,
}

impl<S> Open<S> {
    pub(crate) fn new(stream: S) -> Self {
        Open {
            stream,
            ended: None,
        }
    }
}

/// Why a wait gave no item.
pub(crate) enum RecvError {
    /// Nothing more comes.
    Ended(Ended),
    Failed(PyErr),
}

impl RecvError {
    /// The exception of `recv()` on the resource at `path`.
    pub(crate) fn raise(self, path: &str) -> PyErr {
        match self {
            RecvError::Ended(Ended::Disconnected) => {
                Disconnected::new_err(format!("'{path}' ended: the connection is closed"))
            }
            RecvError::Ended(Ended::ByPeer) => {
                WireWeaverError::new_err(format!("'{path}' ended: the other side closed it"))
            }
            RecvError::Failed(e) => e,
        }
    }

    /// The end of a `for` loop: `None` stops it, a failure is raised in it.
    pub(crate) fn stop<T>(self) -> PyResult<Option<T>> {
        match self {
            RecvError::Ended(_) => Ok(None),
            RecvError::Failed(e) => Err(e),
        }
    }
}

impl From<PyErr> for RecvError {
    fn from(e: PyErr) -> Self {
        RecvError::Failed(e)
    }
}

impl From<StreamError> for RecvError {
    fn from(e: StreamError) -> Self {
        match e {
            StreamError::Closed | StreamError::UnexpectedEvent(RawStreamEvent::Disconnected) => {
                RecvError::Ended(Ended::Disconnected)
            }
            StreamError::UnexpectedEvent(RawStreamEvent::Sideband(StreamSideband::Close)) => {
                RecvError::Ended(Ended::ByPeer)
            }
            StreamError::Other(e) if is_link_gone(&e) => RecvError::Ended(Ended::Disconnected),
            e => RecvError::Failed(stream_err(e)),
        }
    }
}

/// Whether `e` says that the connection is gone, whatever part of the client noticed it.
pub(crate) fn is_link_gone(e: &Error) -> bool {
    matches!(
        e,
        Error::Disconnected
            | Error::EventLoopNotRunning
            | Error::RxDispatcherNotRunning
            | Error::CmdTxDropped
            | Error::ExitRequested
            | Error::NoPingFromDevice
            | Error::DeviceOverrun(_)
    )
}

/// `Ok` for a close that failed only because the connection is gone: nothing is left to close.
pub(crate) fn closed(result: Result<(), StreamError>) -> PyResult<()> {
    match result {
        Err(StreamError::Other(e)) if is_link_gone(&e) => Ok(()),
        other => other.map_err(stream_err),
    }
}

/// Calls `slice` with a short time to wait until it gives something, checking for Ctrl+C in between; `None` once
/// `timeout` is over (`None` waits forever).
pub(crate) fn wait<T>(
    py: Python<'_>,
    timeout: Option<Duration>,
    mut slice: impl FnMut(Duration) -> Result<Option<T>, RecvError>,
) -> Result<Option<T>, RecvError> {
    let deadline = timeout.map(|t| Instant::now() + t);
    loop {
        let left = match deadline {
            Some(d) => d.saturating_duration_since(Instant::now()).min(SLICE),
            None => SLICE,
        };
        if left.is_zero() {
            return Ok(None);
        }
        if let Some(got) = slice(left)? {
            return Ok(Some(got));
        }
        py.check_signals()?;
    }
}
