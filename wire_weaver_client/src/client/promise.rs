//! A connection's promises: [im_promise::Promise]s of calls, reads, writes and introspection, run on the runtime the
//! connection keeps ([Commander::set_promise_runtime](crate::Commander::set_promise_runtime)).

use crate::Error;
use im_promise::{Runtime, Settings, Wake};
use std::sync::{Arc, RwLock};

/// The runtime a connection's promises run on, shared by a [Commander](crate::Commander) and all its clones, so a
/// runtime set once reaches every prepared call made from them.
#[derive(Clone, Default)]
pub(crate) struct Promises(Arc<RwLock<Option<Runtime>>>);

impl Promises {
    /// Promises on the tokio runtime this runs on (the one the connection's event loop is spawned on), waking
    /// nobody: they finish, but an immediate mode UI only sees the answer on its next frame. None outside a runtime.
    pub(crate) fn here() -> Self {
        let runtime = tokio::runtime::Handle::try_current()
            .ok()
            .map(|handle| Runtime::tokio(handle, Wake::None, Settings::default()));
        Self(Arc::new(RwLock::new(runtime)))
    }

    pub(crate) fn set(&self, runtime: Runtime) {
        *self
            .0
            .write()
            .expect("no code panics holding the promise runtime's lock") = Some(runtime);
    }

    /// The runtime, or [Error::NoPromiseRuntime] for a connection made outside a tokio runtime that was given none.
    pub(crate) fn get(&self) -> Result<Runtime, Error> {
        self.0
            .read()
            .expect("no code panics holding the promise runtime's lock")
            .clone()
            .ok_or(Error::NoPromiseRuntime)
    }

    pub(crate) fn current(&self) -> Option<Runtime> {
        self.0
            .read()
            .expect("no code panics holding the promise runtime's lock")
            .clone()
    }
}

impl im_promise::Transient for Error {
    /// A timeout, a lost or busy link, an overloaded or unavailable device: what another try can get past.
    fn is_transient(&self) -> bool {
        use wire_weaver::call::ErrorKind;
        !matches!(self, Error::ExitRequested | Error::NoPromiseRuntime)
            && matches!(
                self.call_kind(),
                ErrorKind::DeadlineExceeded | ErrorKind::Overloaded | ErrorKind::Unavailable
            )
    }
}

impl<E> im_promise::Transient for crate::CallError<E> {
    /// The client's errors as [Error] decides, a common `Busy` or `Overloaded` answer; never the device's own error.
    fn is_transient(&self) -> bool {
        use wire_weaver::call::ErrorKind;
        match self {
            crate::CallError::Client(e) => im_promise::Transient::is_transient(e),
            crate::CallError::Common(c) => {
                matches!(
                    ErrorKind::of_common(c.common()),
                    ErrorKind::Overloaded | ErrorKind::Unavailable
                )
            }
            crate::CallError::Device(_) | crate::CallError::Unimplemented { .. } => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CallError;
    use im_promise::Transient;

    #[test]
    fn what_another_try_can_get_past_is_transient() {
        assert!(Error::Timeout.is_transient());
        assert!(Error::Disconnected.is_transient());
        assert!(Error::Transport("link reset".into()).is_transient());
        assert!(!Error::ExitRequested.is_transient());
        assert!(!Error::NoPromiseRuntime.is_transient());
        assert!(!Error::Other("decode".into()).is_transient());

        assert!(CallError::<u8>::Client(Error::Timeout).is_transient());
        assert!(!CallError::<u8>::Client(Error::Other("decode".into())).is_transient());
        assert!(!CallError::Device(7_u8).is_transient());
        assert!(
            !CallError::<u8>::Unimplemented {
                resource: "f".into()
            }
            .is_transient()
        );
    }

    #[test]
    fn promises_run_where_the_connection_was_made_or_where_they_are_told() {
        let outside = Promises::here();
        assert!(matches!(outside.get(), Err(Error::NoPromiseRuntime)));

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let inside = {
            let _guard = rt.enter();
            Promises::here()
        };
        assert!(inside.get().is_ok());

        let shared = outside.clone();
        outside.set(Runtime::tokio(
            rt.handle().clone(),
            Wake::None,
            Settings::default(),
        ));
        assert!(shared.get().is_ok(), "clones share the runtime");
    }
}
