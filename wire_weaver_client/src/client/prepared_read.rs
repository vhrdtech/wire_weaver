use crate::Error;
use crate::Promise;
use crate::client::multi::PropertyPath;
use crate::event_loop::commander::TransportCommander;
use im_promise::Spec;
use std::fmt::Debug;
use std::marker::PhantomData;
use std::time::Duration;
use wire_weaver::prelude::DeserializeShrinkWrapOwned;
use ww_client_server::ResourceIndex;
use ww_client_server::{PathKindOwned, RequestKindOwned};
use ww_si::origins::UnixMicros;

/// Self-contained struct containing all necessary information needed to perform a read:
/// * TX ends towards transport and dispatcher event loops
/// * Resource path
/// * Property type as a generic `T` argument
///
/// When obtained, the user can choose how to actually execute the call:
/// * async: `read()`
/// * blocking: `blocking_read()`
/// * turn into a `Promise<T>` useful in immediate mode UI
#[must_use = "PrepareRead does nothing, unless read(), blocking_read() or read_promise() is used"]
pub struct PreparedRead<T> {
    pub(crate) transport_cmd_tx: TransportCommander,
    pub(crate) version_check: Result<(), Error>,
    pub(crate) path_kind: Result<PathKindOwned, Error>,
    pub(crate) timeout_override: Option<Duration>,
    /// A `const` item: answered from the connection's cache once read, see
    /// [Commander::prepare_const_read](crate::Commander::prepare_const_read)
    pub(crate) cache: bool,
    pub(crate) _phantom: PhantomData<T>,
}

impl<T: DeserializeShrinkWrapOwned + Debug> PreparedRead<T> {
    /// The terms of a call through an API's local trait (SRV-48): `cx.priority` when it isn't
    /// [Priority::NORMAL](crate::Priority::NORMAL) (the Commander's default stays otherwise), `cx.deadline` as the
    /// timeout. A device that reads request contexts gets the timeout as the request's deadline and `cx.trace` with
    /// it (SRV-47).
    pub fn with_call_context(mut self, cx: &wire_weaver::CallContext) -> Self {
        self.transport_cmd_tx.trace = cx.trace;
        crate::local::apply_call_context(self, cx, Self::priority, Self::with_timeout)
    }

    /// Send this request at `priority` instead of the Commander's default
    /// ([Commander::set_default_priority](crate::Commander::set_default_priority)). An urgent one
    /// ([Priority::is_urgent](crate::Priority::is_urgent), [Priority::URGENT](crate::Priority::URGENT) and up) leaves
    /// at once instead of waiting for the link's accumulation window, and the device answers it the same way.
    pub fn priority(mut self, priority: crate::Priority) -> Self {
        self.transport_cmd_tx.priority = priority;
        self
    }

    /// [Self::priority] at [Priority::URGENT](crate::Priority::URGENT): sent and answered at once.
    pub fn urgent(self) -> Self {
        self.priority(crate::Priority::URGENT)
    }

    /// Run the request on the device at the shared time `t` (API-66) instead of when it arrives: a device whose
    /// clock isn't locked to the shared one refuses it with `ClockNotLocked`, a time that passed already runs it at
    /// once. The answer comes when it ran, the timeout runs from then.
    pub fn at(mut self, t: UnixMicros<u64>) -> Self {
        self.transport_cmd_tx.at = Some(t);
        self
    }

    /// Use a provided timeout instead of the default one propagated from CommandSender
    pub fn with_timeout(self, timeout: Duration) -> Self {
        Self {
            transport_cmd_tx: self.transport_cmd_tx,
            version_check: self.version_check,
            path_kind: self.path_kind,
            timeout_override: Some(timeout),
            cache: self.cache,
            _phantom: PhantomData,
        }
    }

    /// Send read request, await a response (or timeout) and return it.
    pub async fn read(self) -> Result<T, Error> {
        // late error return, to have more ergonomic dev.fn_name().call()?; instead of dev.fn_name()?.call()?;
        self.version_check?;
        let path_kind = self.path_kind?;
        if self.cache
            && let Some(response) = self.transport_cmd_tx.cached_const(&path_kind)
        {
            return Ok(T::from_ww_bytes_owned(&response)?);
        }

        // a keyed array's element the device refuses is forgotten (CLT-72)
        let keyed = self.transport_cmd_tx.keys.elements(&path_kind);
        // send call to a remote device through transport layer
        let done_rx = self
            .transport_cmd_tx
            .send_request(
                path_kind.clone(),
                RequestKindOwned::Read,
                self.timeout_override,
            )
            .await?;

        // await return value from a remote device (routed through rx dispatcher)
        let rx_or_recv_err = done_rx.await.map_err(|_| Error::RxDispatcherNotRunning)?;
        self.transport_cmd_tx.keys.answered(&keyed, &rx_or_recv_err);
        let response = rx_or_recv_err?; // timeout is handled by rx dispatcher
        let reply: T = T::from_ww_bytes_owned(&response)?;
        if self.cache {
            self.transport_cmd_tx.cache_const(&path_kind, &response);
        }
        Ok(reply)
    }

    /// Send read request, block the thread until the response is received (or timeout) and return it.
    pub fn blocking_read(self) -> Result<T, Error> {
        self.version_check?;
        let path_kind = self.path_kind?;
        if self.cache
            && let Some(response) = self.transport_cmd_tx.cached_const(&path_kind)
        {
            return Ok(T::from_ww_bytes_owned(&response)?);
        }

        // a keyed array's element the device refuses is forgotten (CLT-72)
        let keyed = self.transport_cmd_tx.keys.elements(&path_kind);
        // send call to a remote device through transport layer
        let done_rx = self.transport_cmd_tx.send_request_blocking(
            path_kind.clone(),
            RequestKindOwned::Read,
            self.timeout_override,
        )?;

        // await return value from a remote device (routed through rx dispatcher)
        let rx_or_recv_err = done_rx
            .blocking_recv()
            .map_err(|_| Error::RxDispatcherNotRunning)?;
        self.transport_cmd_tx.keys.answered(&keyed, &rx_or_recv_err);
        let response = rx_or_recv_err?; // timeout is handled by rx dispatcher
        let reply: T = T::from_ww_bytes_owned(&response)?;
        if self.cache {
            self.transport_cmd_tx.cache_const(&path_kind, &response);
        }
        Ok(reply)
    }

    /// The read as a [Promise] for an immediate mode UI: it runs on the connection's promise runtime
    /// ([Commander::set_promise_runtime](crate::Commander::set_promise_runtime)), its answer wakes a frame, dropping
    /// it cancels. A read is tried again after a transient error (a timeout, a busy device); a cached constant is
    /// done at once.
    #[must_use = "dropping a Promise cancels its read"]
    pub fn read_promise(self, name: &'static str) -> Promise<T>
    where
        T: Send + 'static,
    {
        self.read_promise_as(Spec::read(name))
    }

    /// [Self::read_promise] with the retry, timeout and backoff of `spec`.
    #[must_use = "dropping a Promise cancels its read"]
    pub fn read_promise_as(self, spec: Spec<Error>) -> Promise<T>
    where
        T: Send + 'static,
    {
        let name = spec.name();
        let path_kind = match self.version_check.and(self.path_kind) {
            Ok(path_kind) => path_kind,
            Err(e) => return Promise::error(e, name),
        };
        if self.cache
            && let Some(response) = self.transport_cmd_tx.cached_const(&path_kind)
        {
            return match T::from_ww_bytes_owned(&response) {
                Ok(value) => Promise::done(value, name),
                Err(e) => Promise::error(e.into(), name),
            };
        }
        let runtime = match self.transport_cmd_tx.promises.get() {
            Ok(runtime) => runtime,
            Err(e) => return Promise::error(e, name),
        };
        let (tx, timeout_override, cache) =
            (self.transport_cmd_tx, self.timeout_override, self.cache);
        Promise::call(&runtime, spec, move || {
            Self {
                transport_cmd_tx: tx.clone(),
                version_check: Ok(()),
                path_kind: Ok(path_kind.clone()),
                timeout_override,
                cache,
                _phantom: PhantomData,
            }
            .read()
        })
    }
}

impl<T: DeserializeShrinkWrapOwned> PropertyPath for PreparedRead<T> {
    type Output = T;

    fn absolute_path(&self) -> Option<Vec<ResourceIndex>> {
        let Ok(path_kind) = &self.path_kind else {
            return None;
        };
        let PathKindOwned::Absolute { path } = path_kind else {
            return None;
        };
        Some(path.clone())
    }

    fn commander(&self) -> TransportCommander {
        self.transport_cmd_tx.clone()
    }
}
