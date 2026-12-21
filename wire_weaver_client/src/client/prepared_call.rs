use crate::Promise;
use crate::client::multi::CallPath;
use crate::client::pending::QueuedAnswer;
use crate::error_list::{self, ErrorList};
use crate::event_loop::commander::TransportCommander;
use crate::{CallError, DecodeReply, Error, OutcomeError};
use im_promise::Spec;
use std::fmt::Debug;
use std::marker::PhantomData;
use std::time::Duration;
use wire_weaver::prelude::DeserializeShrinkWrapOwned;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use ww_client_server::{PathKindOwned, RequestKindOwned, ResourceIndex};
use ww_si::origins::UnixMicros;

/// Self-contained struct containing all necessary information needed to perform a call:
/// * TX ends towards transport and dispatcher event loops
/// * Serialized method arguments
/// * Resource path
/// * Return type as a generic `T` argument
/// * Error type as a generic `E` argument: [Error] for methods without `Result`, [CallError](crate::CallError) for
///   methods returning `Result<T, E>`
///
/// When obtained, the user can choose how to actually execute the call:
/// * async: `call()`
/// * blocking: `blocking_call()`
/// * call-ignoring-return value: `call_forget()`
/// * turn into a `Promise<T, E>` useful in immediate mode UI
#[must_use = "PreparedCall does nothing, unless call(), blocking_call(), call_forget() or call_promise() is used"]
pub struct PreparedCall<T, E = Error> {
    pub(crate) postpone_err: Result<(), Error>,
    pub(crate) transport_cmd_tx: TransportCommander,
    pub(crate) path_kind: PathKindOwned,
    pub(crate) args: Vec<u8>,
    pub(crate) timeout_override: Option<Duration>,
    /// Names the method in [CallError::Unimplemented](crate::CallError::Unimplemented)
    pub(crate) resource: &'static str,
    /// `#[errors(..)]` of the method (API-32), checked on the device's error
    pub(crate) error_list: Option<ErrorList<E>>,
    pub(crate) _phantom: PhantomData<(T, E)>,
}

impl<T, D: DeserializeShrinkWrapOwned + Debug> PreparedCall<T, CallError<D>> {
    /// The method's `#[errors(..)]` list (API-32), used by generated client code: a device error outside it is
    /// logged as a warning (a panic with [set_strict_error_lists](crate::set_strict_error_lists)).
    pub fn with_error_list(mut self, list: ErrorList<CallError<D>>) -> Self {
        self.error_list = Some(list);
        self
    }
}

impl<T> PreparedCall<T, Error> {
    /// The `#[errors(CommonError(..))]` list of a method without a `Result` (API-32, STD-16), used by generated
    /// client code: a common error outside it is logged as a warning (a panic with
    /// [set_strict_error_lists](crate::set_strict_error_lists)).
    pub fn with_common_error_list(mut self, list: ErrorList<Error>) -> Self {
        self.error_list = Some(list);
        self
    }
}

impl<T: DeserializeShrinkWrapOwned, E: DecodeReply<T>> PreparedCall<T, E> {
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

    /// Use a provided timeout instead of the default one propagated from CommandSender.
    ///
    /// Note that this timeout does not take into account possible command queue slot waiting.
    pub fn with_timeout(self, timeout: Duration) -> Self {
        Self {
            postpone_err: self.postpone_err,
            transport_cmd_tx: self.transport_cmd_tx,
            path_kind: self.path_kind,
            args: self.args,
            timeout_override: Some(timeout),
            resource: self.resource,
            error_list: self.error_list,
            _phantom: PhantomData,
        }
    }

    /// Send a call request, await a response (or timeout) and return it.
    ///
    /// Note that this method might have to await for command queue slot.
    /// This can happen if too many requests are sent or if client device is slow to respond.
    pub async fn call(self) -> Result<T, E> {
        let (resource, error_list) = (self.resource, self.error_list);
        // a common error is the protocol's answer (STD-16), checked against the list like the device's own
        let result = match self.call_inner().await {
            Ok(result) => result,
            Err(e) => Err(E::from_client(e, resource)),
        };
        check_error_list(result, error_list.as_ref(), resource)
    }

    async fn call_inner(self) -> Result<Result<T, E>, Error> {
        // late error return, to have more ergonomic dev.fn_name().call()?; instead of dev.fn_name()?.call()?;
        self.postpone_err?;

        // a keyed array's element the device refuses is forgotten (CLT-72)
        let keyed = self.transport_cmd_tx.keys.elements(&self.path_kind);
        // send call to a remote device through transport layer
        let done_rx = self
            .transport_cmd_tx
            .send_request(
                self.path_kind,
                RequestKindOwned::Call {
                    args: TailBytesOwned(self.args),
                },
                self.timeout_override,
            )
            .await?;

        // await return value from a remote device (routed through rx dispatcher); dropped before it, the call is
        // cancelled on a device that reads `Cancel` (SRV-47)
        let rx_or_recv_err = self.transport_cmd_tx.answer(done_rx).await?;
        self.transport_cmd_tx.keys.answered(&keyed, &rx_or_recv_err);
        let response = rx_or_recv_err?; // timeout is handled by rx dispatcher
        Ok(E::decode_reply(&response))
    }

    /// Send a call request, block the thread until a response is received (or timeout) and return it.
    ///
    /// Note that this method might block waiting for command queue slot.
    /// This can happen if too many requests are sent or if client device is slow to respond.
    pub fn blocking_call(self) -> Result<T, E> {
        let (resource, error_list) = (self.resource, self.error_list);
        let result = match self.blocking_call_inner() {
            Ok(result) => result,
            Err(e) => Err(E::from_client(e, resource)),
        };
        check_error_list(result, error_list.as_ref(), resource)
    }

    fn blocking_call_inner(self) -> Result<Result<T, E>, Error> {
        self.postpone_err?;

        // a keyed array's element the device refuses is forgotten (CLT-72)
        let keyed = self.transport_cmd_tx.keys.elements(&self.path_kind);
        // send call to a remote device through transport layer
        let done_rx = self.transport_cmd_tx.send_request_blocking(
            self.path_kind,
            RequestKindOwned::Call {
                args: TailBytesOwned(self.args),
            },
            self.timeout_override,
        )?;

        // await return value from a remote device (routed through rx dispatcher)
        let rx_or_recv_err = done_rx
            .blocking_recv()
            .map_err(|_| Error::RxDispatcherNotRunning)?;
        self.transport_cmd_tx.keys.answered(&keyed, &rx_or_recv_err);
        let response = rx_or_recv_err?; // timeout is handled by rx dispatcher
        Ok(E::decode_reply(&response))
    }

    /// Send the call request now and return its reply to await later (CLT-33).
    ///
    /// Requests sent one after another leave in that order, whatever order their replies are awaited in, so a host
    /// can keep several calls in flight and still have them reach the device in order (pipelined `ww_dfu::Stage`
    /// steps). The timeout runs from the send.
    pub async fn send(self) -> Result<PendingCall<T, E>, E> {
        let (resource, error_list) = (self.resource, self.error_list);
        let sent = async {
            self.postpone_err?;
            self.transport_cmd_tx
                .send_request_pending(
                    self.path_kind,
                    RequestKindOwned::Call {
                        args: TailBytesOwned(self.args),
                    },
                    self.timeout_override,
                )
                .await
        };
        let (done_rx, queued) = sent.await.map_err(|e| E::from_client(e, resource))?;
        Ok(PendingCall {
            done_rx,
            queued,
            resource,
            error_list,
            _phantom: PhantomData,
        })
    }

    /// Send a call request with seq = 0 and immediately return without response (the remote end won't send it either).
    ///
    /// Note that this method might have to await for command queue slot.
    /// This can happen if too many requests are sent or if client device is slow to respond.
    pub async fn call_forget(self) -> Result<(), Error> {
        self.postpone_err?;
        self.transport_cmd_tx
            .send_request_forget(
                self.path_kind,
                RequestKindOwned::Call {
                    args: TailBytesOwned(self.args),
                },
            )
            .await?;
        Ok(())
    }

    /// Send a call request with seq = 0 and immediately return without response (the remote end won't send it either).
    ///
    /// Note that this method might block waiting for command queue slot.
    /// This can happen if too many requests are sent or if client device is slow to respond.
    pub fn blocking_call_forget(self) -> Result<(), Error> {
        self.postpone_err?;
        self.transport_cmd_tx.send_request_forget_blocking(
            self.path_kind,
            RequestKindOwned::Call {
                args: TailBytesOwned(self.args),
            },
        )?;
        Ok(())
    }

    /// The call as a [Promise] for an immediate mode UI: it runs on the connection's promise runtime
    /// ([Commander::set_promise_runtime](crate::Commander::set_promise_runtime)), its answer wakes a frame, dropping
    /// it cancels. A call is a command: never tried again unless [Self::call_promise_as] says it may be.
    #[must_use = "dropping a Promise cancels its call"]
    pub fn call_promise(self, name: &'static str) -> Promise<T, E>
    where
        T: Send + 'static,
        E: im_promise::Transient + Send + 'static,
    {
        self.call_promise_as(Spec::command(name))
    }

    /// [Self::call_promise] with the retry, timeout and backoff of `spec`: `Spec::command(name).idempotent()` for a
    /// method that may run twice.
    #[must_use = "dropping a Promise cancels its call"]
    pub fn call_promise_as(self, spec: Spec<E>) -> Promise<T, E>
    where
        T: Send + 'static,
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
        let (tx, path_kind, args) = (self.transport_cmd_tx, self.path_kind, self.args);
        let (timeout_override, resource, error_list) =
            (self.timeout_override, self.resource, self.error_list);
        Promise::call(&runtime, spec, move || {
            Self {
                postpone_err: Ok(()),
                transport_cmd_tx: tx.clone(),
                path_kind: path_kind.clone(),
                args: args.clone(),
                timeout_override,
                resource,
                error_list,
                _phantom: PhantomData,
            }
            .call()
        })
    }
}

impl<T, E> PreparedCall<T, E> {
    fn multi_absolute_path(&self) -> Option<Vec<ResourceIndex>> {
        if self.postpone_err.is_err() {
            return None;
        }
        match &self.path_kind {
            PathKindOwned::Absolute { path } => Some(path.clone()),
            _ => None,
        }
    }
}

/// A method without `Result`: each index of a multi call answers `Result<T, Error>`, as its single call does.
impl<T: DeserializeShrinkWrapOwned> CallPath for PreparedCall<T, Error> {
    type Item = T;
    type Output = Result<T, Error>;

    fn absolute_path(&self) -> Option<Vec<ResourceIndex>> {
        self.multi_absolute_path()
    }

    fn args_bytes(&self) -> Vec<u8> {
        self.args.clone()
    }

    fn commander(&self) -> TransportCommander {
        self.transport_cmd_tx.clone()
    }

    fn output(&self, item: Result<T, Error>) -> Self::Output {
        item
    }
}

/// A method returning `Result<T, D>` (CLT-48): each index of a multi call answers what [PreparedCall::call] would,
/// `Result<T, CallError<D>>`: [CallError::Device] for the method's own error (checked against its `#[errors(..)]`
/// list), [CallError::Unimplemented], or [CallError::Client] with the index's [Error::RemoteError] (`BadIndex`, ..).
impl<T, D> CallPath for PreparedCall<T, CallError<D>>
where
    T: DeserializeShrinkWrapOwned,
    D: DeserializeShrinkWrapOwned + Debug,
{
    type Item = Result<T, D>;
    type Output = Result<T, CallError<D>>;

    fn absolute_path(&self) -> Option<Vec<ResourceIndex>> {
        self.multi_absolute_path()
    }

    fn args_bytes(&self) -> Vec<u8> {
        self.args.clone()
    }

    fn commander(&self) -> TransportCommander {
        self.transport_cmd_tx.clone()
    }

    fn output(&self, item: Result<Result<T, D>, Error>) -> Self::Output {
        let result = match item {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(e)) => Err(CallError::Device(e)),
            Err(e) => Err(CallError::from_client(e, self.resource)),
        };
        check_error_list(result, self.error_list.as_ref(), self.resource)
    }
}

/// Checks the device's error of a call against the method's `#[errors(..)]` list.
pub(crate) fn check_error_list<T, E: OutcomeError>(
    result: Result<T, E>,
    list: Option<&ErrorList<E>>,
    resource: &str,
) -> Result<T, E> {
    if let Err(e) = &result {
        error_list::check(e, list, resource);
    }
    result
}

/// A call whose request is sent, its reply not awaited yet: see [PreparedCall::send].
#[must_use = "the reply is lost unless awaited with reply()"]
pub struct PendingCall<T, E = Error> {
    done_rx: crate::event_loop::rx_dispatcher::ResponseReceiver,
    queued: QueuedAnswer,
    resource: &'static str,
    error_list: Option<ErrorList<E>>,
    _phantom: PhantomData<T>,
}

impl<T: DeserializeShrinkWrapOwned, E: DecodeReply<T>> PendingCall<T, E> {
    /// Wait until the device keeps a call sent with [PreparedCall::at] until its time. `false`: it has its reply
    /// already, refused or run at once.
    pub async fn queued(&mut self) -> bool {
        self.queued.wait().await
    }

    /// Await the reply (or the timeout given when the call was prepared).
    pub async fn reply(self) -> Result<T, E> {
        let resource = self.resource;
        let response = match self.done_rx.await {
            Ok(Ok(response)) => response,
            Ok(Err(e)) => return Err(E::from_client(e, resource)),
            Err(_) => return Err(E::from_client(Error::RxDispatcherNotRunning, resource)),
        };
        check_error_list(
            E::decode_reply(&response),
            self.error_list.as_ref(),
            resource,
        )
    }
}
