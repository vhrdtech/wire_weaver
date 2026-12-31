//! The runtime crate of generated servers and clients: re-exports [`ww_api`]'s prelude (the derive macros, the
//! `shrink_wrap` prelude, [`CommonError`], `FullVersion`), the sans-IO handler [`Context`] (sequence number,
//! medium, [`EventOut`] / [`BlockingEventOut`]), and the per-call results [`RpcResult`] / [`GetResult`] /
//! [`SetResult`]. Generated server code is IO-free; transport lives in `wire_weaver_client`, `ww_device` and the
//! medium crates.
#![cfg_attr(not(feature = "std"), no_std)]

pub mod api_id;
#[cfg(feature = "std")]
pub mod authorize;
#[cfg(feature = "std")]
pub mod by_path;
#[cfg(feature = "std")]
pub mod call;
mod call_context;
mod context;
mod disconnect_reason;
#[doc(hidden)]
pub mod encoded;
#[cfg(feature = "std")]
pub mod forward;
#[cfg(feature = "std")]
pub mod grow;
#[doc(hidden)]
pub mod handler;
pub mod lifecycle;
pub mod lock;
#[cfg(feature = "std")]
pub mod observe;
mod priority;
#[cfg(feature = "promise")]
pub mod promise;
mod rpc;
mod sid;
#[cfg(feature = "std")]
pub mod slot;
pub mod stream;
mod test;
mod valid_indices;
pub mod version_bytes;

pub use call_context::{
    CallContext, ConnectionId, Gid, NodeId, Peer, PeerKey, Pid, Principal, ServerTag, SpanId,
    TraceContext, TraceFlags, TraceId, Uid,
};
pub use context::{
    BlockingEventBuffer, BlockingEventOut, BlockingEventQueue, BlockingMessageSink, Context,
    EventBuffer, EventOut, EventQueue, EventWriter, MessageSink, NoSink, ReplyTo, Route, SendError,
    SerializedEvent, in_band_capacity,
};
pub use disconnect_reason::DisconnectReason;
pub use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex, RawMutex};
pub use encoded::Encoded;
pub use priority::Priority;
pub use rpc::{Failure, GetResult, IntoOutput, RpcResult, SetResult, Unimplemented};
pub use shrink_wrap;
pub use shrink_wrap::derive_shrink_wrap;
use shrink_wrap::prelude::ShrinkWrapError;
pub use sid::{Sid, SidError};
pub use valid_indices::ValidIndices;
#[cfg(feature = "std")]
pub use valid_indices::ValidIndicesOwned;
pub use ww_api;
pub use ww_api::ww_error::CommonError;
pub use ww_api::{Error, api_error, compact_version, full_version, ww_codegen, ww_trait};
/// The API model (`ww_self`), for generated code of the authorization wrapper.
#[cfg(feature = "std")]
#[doc(hidden)]
pub use ww_self;
pub use ww_version;
use ww_version::FullVersion;

/// Everything a server or client crate names: the runtime, and the API prelude of [ww_api] (the macros, the
/// `shrink_wrap` prelude, `CommonError`, `FullVersion`), since handlers speak the API's vocabulary.
pub mod prelude {
    pub use crate::encoded::Encoded;
    pub use crate::rpc::GetResult::{GetError, Value};
    pub use crate::rpc::RpcResult::{Deferred, Ready};
    pub use crate::rpc::SetResult::{Set, SetError};
    pub use crate::rpc::{Failure, GetResult, IntoOutput, RpcResult, SetResult, Unimplemented};
    pub use crate::valid_indices::ValidIndices;
    #[cfg(feature = "std")]
    pub use crate::valid_indices::ValidIndicesOwned;
    pub use crate::ww_unimplemented;
    pub use crate::{
        BlockingEventBuffer, BlockingEventOut, BlockingEventQueue, BlockingMessageSink,
        CallContext, Context, EventBuffer, EventOut, EventQueue, EventWriter, MessageSink,
        Priority, ReplyTo, Route, SendError, SerializedEvent, WireWeaverApiBackend,
        WireWeaverAsyncApiBackend, WireWeaverSharedApiBackend,
    };
    pub use ww_api::prelude::*;
}

/// Async server backend, glue between a device event loop (e.g., `ww_device::Server`) and a generated server.
///
/// Forwards to the generated `process_request_bytes`: `.await`ed for a server generated with `use_async = true`,
/// called as it is otherwise.
pub trait WireWeaverAsyncApiBackend {
    /// Medium type passed to handlers in [Context], must match `ww_codegen!(.., medium = "..")`, `()` by default.
    type Medium: Copy;
    /// The lock of the [EventQueue] the server's handlers send to, held for a few instructions per event:
    /// [NoopRawMutex] for a server run in thread mode, [CriticalSectionRawMutex] when its future must be `Send` (an
    /// interrupt executor's `SendSpawner`, a host runtime).
    type Lock: RawMutex;

    /// Deserialize request and process it. `origin` is who asked, as the link knows it (peer, connection; TR-28): the
    /// request's `seq` and `priority` replace its own. Events sent by handlers go through `out`, the reply is
    /// serialized into `scratch` and returned (empty if there is nothing to send back). The caller runs the returned
    /// future in [EventBuffer::serve], which sends the events into the medium while the handlers run, all before the
    /// reply. `out` is the same type for every medium, so the dispatcher is compiled once however many media a
    /// firmware serves (SRV-66). Usually forwards to the generated `process_request_from`.
    fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut EventQueue<'_, Self::Lock>,
        medium: Self::Medium,
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> impl Future<Output = Result<&'a [u8], ShrinkWrapError>>;

    /// Implemented version of an API. Return `<your_ww_api_crate>::DEVICE_API_ROOT_FULL_GID` from this method.
    fn version(&self) -> FullVersion<'_>;
    /// The request `request` with the absolute path into a mount slot in place of its global path, written into
    /// `buf`, when the path names a trait of a module this server serves in process and none of its own (SRV-82,
    /// `ww_device::mount::ModuleTraits`). `ww_device`'s servers ask before dispatch. `None`, the default: the
    /// request goes on as it is.
    ///
    /// # Errors
    ///
    /// When the request with that path doesn't fit `buf`: it is answered so, and no handler runs.
    fn global_into_mount<'b>(
        &self,
        request: &[u8],
        buf: &'b mut [u8],
    ) -> Result<Option<&'b [u8]>, ShrinkWrapError> {
        _ = (request, buf);
        Ok(None)
    }

    /// The generated server, when its API declares a `#[lifecycle(..)]` or `#[safe(..)]` (API-85): `Some(&mut
    /// self.server)`. `None`, the default: nothing can be armed. Only a server with a table of armed levels asks
    /// (`ww_device::arming`).
    fn levels(&mut self) -> Option<&mut dyn lifecycle::Levels> {
        None
    }
}

/// An async server as a host runtime (SRV-12) serves it: every request with the connection's origin, and the shared
/// items (SRV-65, `ww_codegen!(.., receiver_model = "..")`) side by side. The runtime asks
/// [is_shared](Self::is_shared) for each request and serves a shared one through
/// [process_shared_bytes](Self::process_shared_bytes) with `&self`, while other shared ones are in flight; everything
/// else goes through [process_exclusive_bytes](Self::process_exclusive_bytes) and runs alone, but for the ones that
/// [runs_beside](Self::runs_beside) names.
///
/// Usually forwards to the generated `is_shared`, `process_shared_from` and `process_request_from`. A server without a
/// `receiver_model` implements it the same way: its `is_shared` says no to every request, so every request runs
/// alone.
pub trait WireWeaverSharedApiBackend: WireWeaverAsyncApiBackend {
    /// Deserialize a request and process it through the `&mut self` handlers, alone. `origin` is who asked, as the
    /// connection knows it; the request's `seq` and `priority` replace its own. Events go to `out`, the reply is
    /// serialized into `scratch` and returned (empty if there is nothing to send back).
    fn process_exclusive_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut EventWriter<'_, impl MessageSink>,
        medium: Self::Medium,
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> impl Future<Output = Result<&'a [u8], ShrinkWrapError>>;

    /// Whether the request in `data` goes to [process_shared_bytes](Self::process_shared_bytes). Takes no `self`, so
    /// the runtime can ask while an exclusive request holds the server.
    fn is_shared(data: &[u8]) -> bool;

    /// Whether the request in `data` goes to [process_shared_bytes](Self::process_shared_bytes) though it is no call
    /// or read (SRV-116): what the client says about an open stream or credit sink (an item, `Ack`, `Query`,
    /// `Resend`), which waits for nothing. The runtime serves it beside the calls that run, one at a time and in the
    /// order these requests came. Forwards to the generated `runs_beside`; none, the default: they run alone.
    fn runs_beside(data: &[u8]) -> bool {
        _ = data;
        false
    }

    /// How long a `scratch` the request in `data` needs, at most `limit`, the longest message the connection takes.
    /// Forwards to the generated `reply_room`: a `no_alloc = false` server sends a reply longer than its scratch
    /// from a buffer of its own, so a few KiB do for nearly every request. A server that can't returns `limit`, and
    /// its connections then hold a buffer of that length.
    fn reply_room(data: &[u8], limit: usize) -> usize;

    /// Deserialize a shared request and process it through `&self` handlers. `origin` is who asked, as the
    /// connection knows it; the request's `seq` and `priority` replace its own. Events go to `out`, the reply is
    /// serialized into `scratch` and returned (empty if there is nothing to send back).
    fn process_shared_bytes<'a>(
        &self,
        origin: &CallContext,
        out: &mut EventWriter<'_, impl MessageSink>,
        medium: Self::Medium,
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> impl Future<Output = Result<&'a [u8], ShrinkWrapError>>;
}

/// Same as [WireWeaverAsyncApiBackend], for blocking event loops (e.g., `ww_device::blocking::Server`) and servers
/// generated with `use_async = false`.
pub trait WireWeaverApiBackend {
    /// Medium type passed to handlers in [Context], must match `ww_codegen!(.., medium = "..")`, `()` by default.
    type Medium: Copy;

    /// Deserialize request and process it. Events sent by handlers go through `out`, the reply is serialized
    /// into `scratch` and returned (empty if there is nothing to send back). With `out` from
    /// [EventBuffer::with_blocking_sink] each event reaches the medium as it is written, before the reply; see
    /// [WireWeaverAsyncApiBackend::process_bytes].
    fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut BlockingEventQueue<'_>,
        medium: Self::Medium,
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError>;

    /// Implemented version of an API. Return `<your_ww_api_crate>::DEVICE_API_ROOT_FULL_GID` from this method.
    fn version(&self) -> FullVersion<'_>;
    /// The request `request` with the absolute path into a mount slot in place of its global path, written into
    /// `buf`, when the path names a trait of a module this server serves in process and none of its own (SRV-82,
    /// `ww_device::mount::ModuleTraits`). `ww_device`'s servers ask before dispatch. `None`, the default: the
    /// request goes on as it is.
    ///
    /// # Errors
    ///
    /// When the request with that path doesn't fit `buf`: it is answered so, and no handler runs.
    fn global_into_mount<'b>(
        &self,
        request: &[u8],
        buf: &'b mut [u8],
    ) -> Result<Option<&'b [u8]>, ShrinkWrapError> {
        _ = (request, buf);
        Ok(None)
    }

    /// The generated server, when its API declares a `#[lifecycle(..)]` or `#[safe(..)]` (API-85): `Some(&mut
    /// self.server)`. `None`, the default: nothing can be armed. Only a server with a table of armed levels asks
    /// (`ww_device::arming`).
    fn levels(&mut self) -> Option<&mut dyn lifecycle::Levels> {
        None
    }
}
