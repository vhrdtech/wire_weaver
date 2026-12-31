//! What a server generated with `ww_codegen!(.., serve_trait = "..")` forwards to (SRV-49).

use crate::PumpHandle;
use crate::batch::BatchLimits;
use crate::sink::SinkLimits;

/// A server whose handlers forward to the API's local trait: `ww_codegen!(api :: Api for Server, server = true,
/// serve_trait = "api::Name")` generates them, each calling `Name` on [service](Self::service).
///
/// The service is usually one `Arc` that every connection's server shares, the same value in-process callers use;
/// the pumps are the connection's ([Connection::pumps](crate::Connection::pumps)), where stream opens add the
/// trait's item streams: [Pumps](crate::Pumps), or [LocalPumps](crate::LocalPumps) for a trait made with
/// `local_trait_send = false` (SRV-73), whose service is usually an `Rc`.
///
/// ```ignore
/// pub struct CounterServer {
///     service: Arc<LocalCounter>,
///     pumps: Pumps,
/// }
///
/// impl Serves for CounterServer {
///     type Service = LocalCounter;
///     type Pumps = Pumps;
///
///     fn service(&self) -> &LocalCounter {
///         &self.service
///     }
///
///     fn pumps(&self) -> &Pumps {
///         &self.pumps
///     }
/// }
///
/// impl Backend for CounterServer {}
/// ```
pub trait Serves {
    /// What the handlers call: implements the API's local trait.
    type Service: ?Sized;

    /// The connection's pump handle, the same as its [MakeBackend](crate::MakeBackend)'s.
    type Pumps: PumpHandle;

    /// The service of this connection's server.
    fn service(&self) -> &Self::Service;

    /// The connection's pumps.
    fn pumps(&self) -> &Self::Pumps;

    /// How the batched streams' items are batched (CLT-89), [BatchLimits::DEFAULT] if not overridden.
    fn batch_limits(&self) -> BatchLimits {
        BatchLimits::DEFAULT
    }
}

/// A [Serves] server of an API with sinks (CLT-76): a sink's session runs the trait's function while requests come
/// and go, so it holds the service itself, an owned [handle](Self::service_handle) such as a clone of the `Arc`.
///
/// ```ignore
/// impl ServesSinks for CounterServer {
///     type Handle = Arc<LocalCounter>;
///
///     fn service_handle(&self) -> Arc<LocalCounter> {
///         self.service.clone()
///     }
/// }
/// ```
pub trait ServesSinks: Serves {
    /// An owned handle of the service: `Arc<Service>`, or `Rc<Service>` with [LocalPumps](crate::LocalPumps).
    type Handle: core::ops::Deref<Target = Self::Service> + 'static;

    /// The service, for a sink session to keep.
    fn service_handle(&self) -> Self::Handle;

    /// How much each sink session buffers, [SinkLimits::DEFAULT] if not overridden.
    fn sink_limits(&self) -> SinkLimits {
        SinkLimits::DEFAULT
    }
}
