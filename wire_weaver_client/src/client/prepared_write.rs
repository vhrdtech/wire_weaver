use crate::Promise;
use crate::client::multi::WritePath;
use crate::client::pending::PendingWrite;
use crate::client::prepared_call::check_error_list;
use crate::error_list::ErrorList;
use crate::event_loop::commander::TransportCommander;
use crate::{CallError, Error, OutcomeError};
use im_promise::Spec;
use std::fmt::Debug;
use std::marker::PhantomData;
use std::time::Duration;
use ww_client_server::{PathKindOwned, RequestKindOwned, ResourceIndex};
use ww_si::origins::UnixMicros;

/// Self-contained struct containing all necessary information needed to perform a write:
/// * TX ends towards transport and dispatcher event loops
/// * Resource path
/// * Error type as a generic `E` argument: [Error] for properties without a user error type,
///   [CallError](crate::CallError) for properties with one (`property!(rw name: T, UserError)`)
///
/// When obtained, the user can choose how to actually execute the call:
/// * async: `write()`
/// * blocking: `blocking_write()`
/// * turn into a `Promise<(), E>` useful in immediate mode UI
#[must_use = "PreparedWrite does nothing, unless write(), blocking_write() or write_promise() is used"]
pub struct PreparedWrite<E = Error> {
    pub(crate) postpone_err: Result<(), Error>,
    pub(crate) transport_cmd_tx: TransportCommander,
    pub(crate) path_kind: PathKindOwned,
    pub(crate) kind: RequestKindOwned,
    pub(crate) timeout_override: Option<Duration>,
    /// Names the property in [CallError::Unimplemented](crate::CallError::Unimplemented)
    pub(crate) resource: &'static str,
    /// `#[errors(..)]` of the property (API-32), checked on the device's error
    pub(crate) error_list: Option<ErrorList<E>>,
    pub(crate) _phantom_err: PhantomData<E>,
}

impl<D: wire_weaver::prelude::DeserializeShrinkWrapOwned + Debug> PreparedWrite<CallError<D>> {
    /// The property's `#[errors(..)]` list (API-32), used by generated client code: a device error outside it is
    /// logged as a warning (a panic with [set_strict_error_lists](crate::set_strict_error_lists)).
    pub fn with_error_list(mut self, list: ErrorList<CallError<D>>) -> Self {
        self.error_list = Some(list);
        self
    }
}

impl PreparedWrite<Error> {
    /// The `#[errors(CommonError(..))]` list of a property without an error type of its own (API-32, STD-16),
    /// used by generated client code: a common error outside it is logged as a warning (a panic with
    /// [set_strict_error_lists](crate::set_strict_error_lists)).
    pub fn with_common_error_list(mut self, list: ErrorList<Error>) -> Self {
        self.error_list = Some(list);
        self
    }
}

impl<E: OutcomeError> PreparedWrite<E> {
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

    /// Use provided timeout instead of default one propagated from CommandSender
    pub fn with_timeout(self, timeout: Duration) -> Self {
        Self {
            postpone_err: self.postpone_err,
            transport_cmd_tx: self.transport_cmd_tx,
            path_kind: self.path_kind,
            kind: self.kind,
            timeout_override: Some(timeout),
            resource: self.resource,
            error_list: self.error_list,
            _phantom_err: PhantomData,
        }
    }

    /// Send write request, await response (or timeout) and return it.
    pub async fn write(self) -> Result<(), E> {
        let (resource, error_list) = (self.resource, self.error_list);
        let result = self
            .write_inner()
            .await
            .map_err(|e| E::from_client(e, resource));
        check_error_list(result, error_list.as_ref(), resource)
    }

    async fn write_inner(self) -> Result<(), Error> {
        // late error return, to have more ergonomic dev.fn_name().call()?; instead of dev.fn_name()?.call()?;
        self.postpone_err?;

        // a keyed array's element the device refuses is forgotten (CLT-72)
        let keyed = self.transport_cmd_tx.keys.elements(&self.path_kind);
        // send call to a remote device through transport layer
        let done_rx = self
            .transport_cmd_tx
            .send_request(self.path_kind, self.kind, self.timeout_override)
            .await?;

        // await return value from a remote device (routed through rx dispatcher)
        let rx_or_recv_err = done_rx.await.map_err(|_| Error::RxDispatcherNotRunning)?;
        self.transport_cmd_tx.keys.answered(&keyed, &rx_or_recv_err);
        let _empty = rx_or_recv_err?; // timeout is handled by rx dispatcher
        Ok(())
    }

    /// Send write request, block the thread until response is received (or timeout) and return it.
    pub fn blocking_write(self) -> Result<(), E> {
        let (resource, error_list) = (self.resource, self.error_list);
        let result = self
            .blocking_write_inner()
            .map_err(|e| E::from_client(e, resource));
        check_error_list(result, error_list.as_ref(), resource)
    }

    fn blocking_write_inner(self) -> Result<(), Error> {
        self.postpone_err?;

        // a keyed array's element the device refuses is forgotten (CLT-72)
        let keyed = self.transport_cmd_tx.keys.elements(&self.path_kind);
        // send call to a remote device through transport layer
        let done_rx = self.transport_cmd_tx.send_request_blocking(
            self.path_kind,
            self.kind,
            self.timeout_override,
        )?;

        // await return value from a remote device (routed through rx dispatcher)
        let rx_or_recv_err = done_rx
            .blocking_recv()
            .map_err(|_| Error::RxDispatcherNotRunning)?;
        self.transport_cmd_tx.keys.answered(&keyed, &rx_or_recv_err);
        let _empty = rx_or_recv_err?; // timeout is handled by rx dispatcher
        Ok(())
    }

    /// Send the write now and return its answer to await later, as [PreparedCall::send](crate::PreparedCall::send)
    /// does: writes sent one after another reach the device in that order.
    pub async fn send(self) -> Result<PendingWrite<E>, E> {
        let (resource, error_list) = (self.resource, self.error_list);
        let keys = self.transport_cmd_tx.keys.clone();
        let keyed = keys.elements(&self.path_kind);
        let sent = async {
            self.postpone_err?;
            self.transport_cmd_tx
                .send_request_pending(self.path_kind, self.kind, self.timeout_override)
                .await
        };
        let (done_rx, queued) = sent.await.map_err(|e| E::from_client(e, resource))?;
        Ok(PendingWrite {
            done_rx,
            queued,
            keys,
            keyed,
            resource,
            error_list,
        })
    }

    /// Send write request with seq = 0 and immediately return without response (remote end won't send it either).
    pub async fn write_forget(self) -> Result<(), Error> {
        self.postpone_err?;
        self.transport_cmd_tx
            .send_request_forget(self.path_kind, self.kind)
            .await?;
        Ok(())
    }

    /// Send write request with seq = 0 and immediately return without response (remote end won't send it either).
    pub fn blocking_write_forget(self) -> Result<(), Error> {
        self.postpone_err?;
        self.transport_cmd_tx
            .send_request_forget_blocking(self.path_kind, self.kind)?;
        Ok(())
    }

    /// The write as a [Promise] for an immediate mode UI: it runs on the connection's promise runtime
    /// ([Commander::set_promise_runtime](crate::Commander::set_promise_runtime)), its answer wakes a frame, dropping
    /// it cancels. A property write sets a value, so it is tried again after a transient error like a read.
    #[must_use = "dropping a Promise cancels its write"]
    pub fn write_promise(self, name: &'static str) -> Promise<(), E>
    where
        E: im_promise::Transient + Send + 'static,
    {
        self.write_promise_as(Spec::command(name).idempotent())
    }

    /// [Self::write_promise] with the retry, timeout and backoff of `spec`.
    #[must_use = "dropping a Promise cancels its write"]
    pub fn write_promise_as(self, spec: Spec<E>) -> Promise<(), E>
    where
        E: im_promise::Transient + Send + 'static,
    {
        let name = spec.name();
        let runtime = match self
            .postpone_err
            .and_then(|()| self.transport_cmd_tx.promises.get())
        {
            Ok(runtime) => runtime,
            Err(e) => return Promise::error(E::from_client(e, self.resource), name),
        };
        let (tx, path_kind, kind) = (self.transport_cmd_tx, self.path_kind, self.kind);
        let (timeout_override, resource, error_list) =
            (self.timeout_override, self.resource, self.error_list);
        Promise::call(&runtime, spec, move || {
            Self {
                postpone_err: Ok(()),
                transport_cmd_tx: tx.clone(),
                path_kind: path_kind.clone(),
                kind: kind.clone(),
                timeout_override,
                resource,
                error_list,
                _phantom_err: PhantomData,
            }
            .write()
        })
    }
}

impl WritePath for PreparedWrite<Error> {
    fn absolute_path(&self) -> Option<Vec<ResourceIndex>> {
        if self.postpone_err.is_err() {
            return None;
        }
        match &self.path_kind {
            PathKindOwned::Absolute { path } => Some(path.clone()),
            _ => None,
        }
    }

    fn value_bytes(&self) -> Vec<u8> {
        match &self.kind {
            RequestKindOwned::Write { data } => data.0.clone(),
            _ => {
                unreachable!("only a commit is another kind, and a PreparedCommit has no WritePath")
            }
        }
    }

    fn commander(&self) -> TransportCommander {
        self.transport_cmd_tx.clone()
    }
}
