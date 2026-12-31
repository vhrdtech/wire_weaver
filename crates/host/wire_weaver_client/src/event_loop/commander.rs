use crate::Error;
use crate::Introspect;
use crate::PreparedArm;
use crate::PreparedCall;
use crate::PreparedCommit;
use crate::PreparedDisconnect;
use crate::Stream;
use crate::client::arming::is_arming;
#[cfg(feature = "hub")]
use crate::client::arming::tell::{HubLink, TellTarget};
#[cfg(feature = "hub")]
use crate::client::hold::claim::ClaimTarget;
use crate::client::hold::kept::{Ask, Asking};
use crate::client::hold::state::{HoldRegistry, Shared as Arming};
use crate::client::inner_views::InnerViews;
use crate::client::introspect::Downloads;
use crate::client::kept::Kept;
use crate::client::keyed::KeyCaches;
use crate::client::mount_tags::{MountBinding, MountFacts, MountTags, ThroughHub, ViewState};
use crate::client::observe::{
    LevelRoute, LevelUpdate, MountedObserves, ObserveConfig, ObserveRegistry, Pending,
    PreparedObserve, send_pending,
};
use crate::client::pending::QueuedAnswer;
use crate::client::positioned::Shared;
use crate::client::prepared_connection::{Reconnect, learn_again};
use crate::client::prepared_stream_open::{raw_reopen, stream_open_request};
use crate::client::sink::{Resumed, SinkLink};
use crate::compat::{ApiCompat, ApiMatch, Since, Verdict, has_since};
use crate::config::IntrospectBundle;
use crate::detail::DetailRenderers;
use crate::device_info::DeviceApiInfo;
use crate::event_loop::command::{Command, StreamOpenHook};
use crate::event_loop::event_queue::{bulk_queue, event_queue};
use crate::event_loop::rx_dispatcher::ResponseReceiver;
use crate::event_loop::rx_dispatcher::ResponseSender;
use crate::event_loop::rx_dispatcher::StreamUpdateReceiver;
use crate::global_paths::GlobalPaths;
use crate::locked::{Locked, RwLocked};
use crate::{
    AckMode, DEFAULT_REQUEST_TIMEOUT, PositionedStream, PreparedRead, PreparedStreamOpen,
    PreparedWrite, Sink, StreamHandle,
};
use std::borrow::Cow;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, warn};
use wire_weaver::prelude::{DeserializeShrinkWrapOwned, UVlq32Backfill};
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::shrink_wrap::{SerializeShrinkWrapOwned, UNib32};
use ww_client_server::ResourceIndex;
use ww_client_server::{PathKind, PathKindOwned, Priority, RequestKindOwned, StreamSideband};
use ww_self::{ApiBundleOwned, ApiItemOwned};
use ww_si::origins::UnixMicros;
use ww_snapshots::Resolver;
use ww_stream::StreamCursor;
use ww_version::{CompactVersion, VersionOwned};

// In tests a dispatcher command can arrive later than the event with its answer, even though the commands are sent first.
/// Entry point for an API root or API trait implementation. Inside - wrapper over a channel sender half (currently tokio::mpsc::UnboundedSender).
///
/// Commands sent through this channel are received by a worker thread (e.g., USB or WebSocket clients) and forwarded to a connected device.
/// Replies are received through one-shot channels created on the fly when requests are sent.
#[derive(Clone)]
pub struct Commander {
    transport_cmd_tx: mpsc::Sender<Command>,
    /// * None: trait addressing is sent as is, the device finds the trait in its API tree (API-20), wherever it is.
    /// * Some (empty path) for a trait implemented as the API root, trait addressing is substituted with an absolute path.
    /// * Some (non-empty path) for trait implemented at some particular path, trait addressing will be substituted with an actual path.
    ///
    /// "Some" cases are only for trait clients (`client = "trait_client"`). API root client (`client = "std_client"`) uses absolute addressing.
    base_path: Option<Vec<ResourceIndex>>,
    /// Path of a mount slot's `api` this Commander is a view of (CLT-84), put in front of every request path after it
    /// was resolved and checked in the mounted API; empty for the connected device's own API.
    prefix: Arc<[ResourceIndex]>,
    /// What a view and its clones know of its slot (SRV-129); `None` for the connected device's own API.
    view: Option<Arc<ViewState>>,

    default_timeout: Duration,
    /// Priority of requests that don't set their own, see [Commander::set_default_priority]
    default_priority: Priority,
    /// When the calls, reads, writes and commits run, see [Commander::at]
    at: Option<UnixMicros<u64>>,
    /// Client API and types, client signature. None if DynClient.
    client_introspect: Option<IntrospectBundle>,
    /// What is known of the connected device, shared by every clone: replaced when a reconnect learns the device
    /// again (CLT-75's first connect, a new revision of the device's API, CLT-81).
    facts: FactsCell,
    /// Connected with [ClientConfig::traits_only](crate::ClientConfig::traits_only): device API unknown, absolute
    /// paths are refused.
    pub(crate) traits_only: bool,
    /// Requests come from the device's own introspection data, not from the client's API, see [Commander::any_api].
    any_api: bool,
    /// Global trait paths resolved to absolute ones from the device's introspection data (SRV-53), shared with the
    /// event loop and the Commander's clones.
    pub(crate) global_paths: Arc<GlobalPaths>,
    /// Renderers of the connection's typed common-error details by API path (API-80), shared with the event loop,
    /// the Commander's clones and its mount views.
    pub(crate) detail_renderers: Arc<DetailRenderers>,
    /// The runtime this connection's promises run on, shared by every clone (see [Commander::set_promise_runtime]).
    pub(crate) promises: crate::client::promise::Promises,
    /// [ClientConfig::resolver](crate::ClientConfig::resolver): finds the snapshots of what the device leaves out of
    /// its introspection data, and its cache root keeps that data.
    pub(crate) resolver: &'static Resolver,
    /// Bytes of items queued per stream on the host
    stream_queue_bytes: usize,
    stream_compression: bool,
    streams: StreamRegistry,
    sinks: SinkRegistry,
    consts: ConstCache,
    /// Keys of keyed arrays the client learned (CLT-72), see [Commander::keyed].
    pub(crate) keys: KeyCaches,
    observes: ObserveRegistry,
    pub(crate) holds: HoldRegistry,
    /// The ww hub the link goes through, for the mount views (SRV-129)
    pub(crate) through_hub: ThroughHub,
    /// Introspection downloads take turns, those of the mount views too
    downloads: Downloads,
    /// The registries of the mount views by their prefix, for the views of one slot share theirs
    mounted_observes: MountedObserves,
    /// What waits for a resume, and until when
    kept: Kept,
    /// The configuration and the stopped event loop's command channel, for [Commander::reconnect]; None for a
    /// Commander made by hand or connected with `connect_blocking`.
    reconnect: Option<Arc<Reconnect>>,
    /// The way to the ww hub, for what it has to know of an armed level (SRV-122); `None` where no hub is on the way,
    /// and for a Commander made by hand.
    #[cfg(feature = "hub")]
    hub_link: Option<HubLink>,
    /// Shared by all clones: the one that drops last disconnects, see the `Drop` impl, unless this is true: the event
    /// loop was stopped by [Commander::disconnect] (`asynch` or `blocking`) and has not run again since.
    clones: Arc<AtomicBool>,
    /// The thread of the current-thread tokio runtime the connect ran on, which runs its event loop: a drop
    /// there can't wait for the loop, see the `Drop` impl.
    loop_thread: Option<std::thread::ThreadId>,
    /// The connection's own clock steering (CLT-46), see [Commander::clock_sync]
    #[cfg(feature = "clock_sync")]
    clock_sync: Option<Arc<crate::clock_sync::auto::Shared>>,
    /// Views of the slots in this API that requests by path went through. The last field: a view holds clones of a
    /// Commander, which disconnect once this one's `clones` is gone.
    inner_views: InnerViews,
}

#[derive(Clone)]
// `pub` (not `pub(crate)`): `client::multi`'s `PropertyPath`/`CallPath`/`WritePath` traits are `pub` (their
// `Output` associated type leaks into `MultiRead`/`MultiCall`'s public return type) and have a method returning
// this type, which the `private_interfaces` lint requires to be at least as visible; the `event_loop` module
// itself stays `pub(crate)`, so this is still unreachable from outside the crate.
pub struct TransportCommander {
    cmd_tx: mpsc::Sender<Command>,
    default_timeout: Duration,
    /// Priority of the requests this sends, the Commander's default unless a `.priority(..)` builder set it.
    pub(crate) priority: Priority,
    /// When the device runs the requests this sends, `None`: as they come.
    pub(crate) at: Option<UnixMicros<u64>>,
    /// Open counted and reliable streams, see [Commander::resume_streams]
    pub(crate) streams: StreamRegistry,
    /// Values of `const` items read on this connection, see [Commander::prepare_const_read]
    pub(crate) consts: ConstCache,
    /// Keys of keyed arrays, forgotten when a request under an element is answered `BadIndex`
    pub(crate) keys: KeyCaches,
    /// Observed trait levels, see [Commander::prepare_observe]
    pub(crate) observes: ObserveRegistry,
    /// The holds taken on this connection, which refuse calls and writes once they are lost (SRV-118).
    pub(crate) holds: HoldRegistry,
    /// Introspection downloads take turns, those of the mount views too
    pub(crate) downloads: Downloads,
    /// The caller's trace, sent with the requests' deadline to a device that reads request contexts (SRV-47); set
    /// by `with_call_context`.
    pub(crate) trace: Option<wire_weaver::TraceContext>,
    /// Path of the API root: a mount view's prefix (CLT-84), empty for the device's own API. Introspection data is
    /// asked for there.
    pub(crate) root: Arc<[ResourceIndex]>,
    /// What its requests are built for in a mount view: the tags they carry (SRV-129), shared by its clones.
    pub(crate) mount: MountBinding,
    /// The Commander's [DetailRenderers], for the items of multi requests (CLT-93).
    detail_renderers: Arc<DetailRenderers>,
    /// The runtime this connection's promises run on, shared by every clone (see [Commander::set_promise_runtime]).
    pub(crate) promises: crate::client::promise::Promises,
}

/// A blocking call on a thread that runs async tasks would stop them all, and may wait for one of them.
///
/// # Panics
///
/// In an async context, as every blocking call of tokio's channels does.
fn refuse_async_context() {
    let (tx, rx) = oneshot::channel();
    _ = tx.send(());
    _ = rx.blocking_recv();
}

/// A place in the command queue, for a request of a [TransportCommander].
pub(crate) struct Place<'a> {
    permit: mpsc::Permit<'a, Command>,
    mount: &'a MountBinding,
}

impl Place<'_> {
    /// Queues `command`, see [ApiGate::send](crate::api_gate::ApiGate::send).
    pub(crate) fn send(self, command: Command) -> Result<(), Error> {
        self.mount.send(self.permit, command)
    }
}

/// Places in the command queue that follow one another, see [Place].
pub(crate) struct Places<'a> {
    permits: mpsc::PermitIterator<'a, Command>,
    mount: &'a MountBinding,
}

impl<'a> Iterator for Places<'a> {
    type Item = Place<'a>;

    fn next(&mut self) -> Option<Place<'a>> {
        let permit = self.permits.next()?;
        Some(Place {
            permit,
            mount: self.mount,
        })
    }
}

/// A [TransportCommander] that doesn't keep the event loop's command channel open: the connection's
/// [GlobalPaths](crate::global_paths::GlobalPaths) holds one, and the event loop holds those (SRV-53).
#[derive(Clone)]
pub(crate) struct WeakTransport {
    cmd_tx: mpsc::WeakSender<Command>,
    default_timeout: Duration,
    priority: Priority,
    streams: StreamRegistry,
    consts: ConstCache,
    keys: KeyCaches,
    observes: ObserveRegistry,
    holds: HoldRegistry,
    /// Introspection downloads take turns, those of the mount views too
    downloads: Downloads,
    root: Arc<[ResourceIndex]>,
    mount: MountBinding,
    detail_renderers: Arc<DetailRenderers>,
    /// The runtime this connection's promises run on, shared by every clone (see [Commander::set_promise_runtime]).
    pub(crate) promises: crate::client::promise::Promises,
}

impl WeakTransport {
    pub(crate) fn upgrade(&self) -> Option<TransportCommander> {
        Some(TransportCommander {
            cmd_tx: self.cmd_tx.upgrade()?,
            default_timeout: self.default_timeout,
            priority: self.priority,
            at: None,
            streams: self.streams.clone(),
            consts: self.consts.clone(),
            keys: self.keys.clone(),
            observes: self.observes.clone(),
            holds: self.holds.clone(),
            downloads: self.downloads.clone(),
            trace: None,
            root: self.root.clone(),
            mount: self.mount.clone(),
            detail_renderers: self.detail_renderers.clone(),
            promises: self.promises.clone(),
        })
    }
}

/// A [Commander] that doesn't keep the connection or the Commander's clones alive, see [Commander::downgrade].
#[derive(Clone)]
pub(crate) struct WeakCommander {
    cmd_tx: mpsc::WeakSender<Command>,
    clones: Weak<AtomicBool>,
    loop_thread: Option<std::thread::ThreadId>,
    base_path: Option<Vec<ResourceIndex>>,
    prefix: Arc<[ResourceIndex]>,
    view: Option<Arc<ViewState>>,
    default_timeout: Duration,
    default_priority: Priority,
    /// When the calls, reads, writes and commits run, see [Commander::at]
    at: Option<UnixMicros<u64>>,
    client_introspect: Option<IntrospectBundle>,
    facts: FactsCell,
    traits_only: bool,
    any_api: bool,
    global_paths: Arc<GlobalPaths>,
    detail_renderers: Arc<DetailRenderers>,
    /// The runtime this connection's promises run on, shared by every clone (see [Commander::set_promise_runtime]).
    pub(crate) promises: crate::client::promise::Promises,
    resolver: &'static Resolver,
    stream_queue_bytes: usize,
    stream_compression: bool,
    streams: StreamRegistry,
    sinks: SinkRegistry,
    consts: ConstCache,
    keys: KeyCaches,
    observes: ObserveRegistry,
    holds: HoldRegistry,
    through_hub: ThroughHub,
    /// Introspection downloads take turns, those of the mount views too
    downloads: Downloads,
    mounted_observes: MountedObserves,
    /// What waits for a resume, and until when
    kept: Kept,
    #[cfg(feature = "hub")]
    hub_link: Option<HubLink>,
    #[cfg(feature = "clock_sync")]
    clock_sync: Option<Weak<crate::clock_sync::auto::Shared>>,
}

impl WeakCommander {
    /// The Commander again, while one of its clones lives.
    pub(crate) fn upgrade(&self) -> Option<Commander> {
        Some(Commander {
            transport_cmd_tx: self.cmd_tx.upgrade()?,
            clones: self.clones.upgrade()?,
            loop_thread: self.loop_thread,
            base_path: self.base_path.clone(),
            prefix: self.prefix.clone(),
            view: self.view.clone(),
            default_timeout: self.default_timeout,
            default_priority: self.default_priority,
            at: self.at,
            client_introspect: self.client_introspect.clone(),
            facts: self.facts.clone(),
            traits_only: self.traits_only,
            any_api: self.any_api,
            global_paths: self.global_paths.clone(),
            detail_renderers: self.detail_renderers.clone(),
            promises: self.promises.clone(),
            resolver: self.resolver,
            stream_queue_bytes: self.stream_queue_bytes,
            stream_compression: self.stream_compression,
            streams: self.streams.clone(),
            sinks: self.sinks.clone(),
            consts: self.consts.clone(),
            keys: self.keys.clone(),
            observes: self.observes.clone(),
            holds: self.holds.clone(),
            through_hub: self.through_hub.clone(),
            downloads: self.downloads.clone(),
            mounted_observes: self.mounted_observes.clone(),
            kept: self.kept.clone(),
            // the keeper holds the Reconnect itself
            reconnect: None,
            #[cfg(feature = "hub")]
            hub_link: self.hub_link.clone(),
            #[cfg(feature = "clock_sync")]
            clock_sync: match &self.clock_sync {
                Some(weak) => Some(weak.upgrade()?),
                None => None,
            },
            // for as long as this handle lives: a task's
            inner_views: InnerViews::default(),
        })
    }
}

/// What a [Commander] knows of the device it talks to, see [Commander::publish].
#[derive(Clone)]
pub(crate) struct DeviceFacts {
    pub(crate) connected_device: DeviceApiInfo,
    /// Device API and types, client signature. None if device has introspect disabled and there is no cache for it.
    pub(crate) device_introspect: Option<IntrospectBundle>,
    /// Whether client resources can be used with the connected device, see [DeviceFacts::resolve_api_match].
    pub(crate) api_match: ApiMatch,
    /// Learned from the device: false only for what a keep-trying connection expects before its first connect
    /// (CLT-75).
    pub(crate) learned: bool,
    /// The device was asked for its introspection data and has none.
    pub(crate) no_introspection: bool,
    /// Of a mount view: the tags of the requests built from these facts, and the slot's load (SRV-129).
    pub(crate) mount: MountFacts,
}

impl DeviceFacts {
    /// Decides how client resources relate to the connected device's, once both introspection bundles are known:
    /// * no client API (DynClient) - nothing to check,
    /// * same API hash - all resources are the same by definition,
    /// * different hash - every method, property, stream and trait is compared with the device's one,
    /// * different hash and device API unknown - only `#[since]` is checked against the device's wire version,
    /// * the same on w0, the design line (EVO-41) - every resource of the client's API is refused, as `#[since]`
    ///   means nothing there. Equal hashes need no download on w0 either: the hash is over the device's own
    ///   introspection bytes.
    ///
    /// Refuses first when the device's own introspection bundle (`ApiBundle::wire`) names a wire version that
    /// differs from the one its hello already claimed (`DeviceInfo::user_api_wire`, EVO-25): the two always agree
    /// on a correctly built device, so a mismatch is a build bug on the device and is refused before any
    /// `#[since]` check or resource comparison trusts either claim (CLT-61). Runs on every path that makes a
    /// device bundle known, including the `ApiMatch::Identical` shortcut that skips downloading it.
    pub(crate) fn resolve_api_match(
        &mut self,
        client: Option<&IntrospectBundle>,
        resolver: &Resolver,
    ) -> Result<(), Error> {
        self.resolve_api_match_with(client, None, resolver)
    }

    /// [Self::resolve_api_match] that takes `checked`, the comparison of the same two APIs a learned record kept
    /// ([crate::learned]), in place of comparing them again.
    pub(crate) fn resolve_api_match_with(
        &mut self,
        client: Option<&IntrospectBundle>,
        checked: Option<ApiCompat>,
        resolver: &Resolver,
    ) -> Result<(), Error> {
        if let Some(device) = &self.device_introspect {
            match (self.connected_device.user_api_wire, device.api_bundle.wire) {
                (Some(hello_wire), Some(bundle_wire)) if hello_wire != bundle_wire => {
                    return Err(Error::HelloWireMismatch {
                        device: Box::new(self.connected_device.user_api_version.clone()),
                        hello_wire,
                        bundle_wire,
                    });
                }
                (None, bundle_wire) => self.connected_device.user_api_wire = bundle_wire,
                _ => {}
            }
        }
        let Some(client) = client else {
            self.api_match = ApiMatch::NoClientApi;
            return Ok(());
        };
        self.api_match = if client.api_hash.no_docs == self.connected_device.user_api_hash.no_docs {
            ApiMatch::Identical
        } else if let Some(device) = &self.device_introspect {
            let compat = checked.unwrap_or_else(|| {
                ApiCompat::new(&client.api_bundle, &device.api_bundle, resolver)
            });
            let mismatches = compat.mismatches();
            if mismatches.is_empty() {
                debug!(
                    "device API differs from the client's, but all client resources are compatible"
                );
            } else {
                let list = mismatches
                    .iter()
                    .map(|(name, verdict)| match verdict {
                        Verdict::Incompatible(reason) => format!("\n  {name}: {reason}"),
                        _ => format!("\n  {name}: not implemented"),
                    })
                    .collect::<String>();
                warn!(
                    "device API {:?} differs from the client's, these resources can't be used:{list}",
                    self.connected_device.user_api_version
                );
            }
            ApiMatch::Checked(Arc::new(compat))
        } else if let Some(wire) = client.api_bundle.wire.filter(|w| w.is_design_line()) {
            warn!(
                "device API {:?} differs from the client's and is unknown, and {wire} is the design line: no resource \
                 of the client's API can be used, enable introspection on the device",
                self.connected_device.user_api_version
            );
            ApiMatch::DesignLineUnknown(Arc::new(ApiCompat::client_only(&client.api_bundle)), wire)
        } else {
            debug!(
                "device API differs from the client's and is unknown, only #[since] will be checked"
            );
            ApiMatch::DeviceApiUnknown(Arc::new(ApiCompat::client_only(&client.api_bundle)))
        };
        Ok(())
    }
}

/// The device facts of a connection, shared by a [Commander]'s clones: read as a whole, replaced as a whole.
pub(crate) type FactsCell = Arc<RwLock<Arc<DeviceFacts>>>;

/// Values of `const` items read on a connection (API-36), by request path (serialized [PathKindOwned]): response
/// bytes, decoded again on each read. Shared by a [Commander] and its clones, a new connection starts empty.
pub(crate) type ConstCache = Arc<Mutex<HashMap<Vec<u8>, Vec<u8>>>>;

/// Counted and reliable streams opened through a [Commander] (and its clones), to resume them after a reconnect.
pub(crate) type StreamRegistry = Arc<Mutex<Vec<Weak<Shared>>>>;

/// Sinks prepared through a [Commander] (and its clones), to resume them after a reconnect.
pub(crate) type SinkRegistry = Arc<Mutex<Vec<Weak<SinkLink>>>>;

impl Commander {
    pub fn new(transport_cmd_tx: mpsc::Sender<Command>) -> Self {
        Self {
            transport_cmd_tx,
            base_path: None,
            prefix: Arc::new([]),
            view: None,
            default_timeout: DEFAULT_REQUEST_TIMEOUT,
            default_priority: Priority::NORMAL,
            at: None,
            client_introspect: None,
            facts: Arc::new(RwLock::new(Arc::new(DeviceFacts {
                connected_device: DeviceApiInfo::empty(),
                device_introspect: None,
                api_match: ApiMatch::NoClientApi,
                learned: true,
                no_introspection: false,
                mount: MountFacts::default(),
            }))),
            traits_only: false,
            any_api: false,
            global_paths: GlobalPaths::new(Resolver::global()),
            detail_renderers: Arc::default(),
            promises: crate::client::promise::Promises::here(),
            resolver: Resolver::global(),
            stream_queue_bytes: crate::DEFAULT_STREAM_QUEUE_BYTES,
            stream_compression: true,
            streams: StreamRegistry::default(),
            sinks: SinkRegistry::default(),
            consts: ConstCache::default(),
            keys: KeyCaches::default(),
            observes: ObserveRegistry::default(),
            holds: HoldRegistry::default(),
            through_hub: ThroughHub::default(),
            downloads: Downloads::default(),
            mounted_observes: MountedObserves::default(),
            kept: Kept::default(),
            reconnect: None,
            #[cfg(feature = "hub")]
            hub_link: None,
            clones: Arc::new(AtomicBool::new(false)),
            loop_thread: current_thread_runtime(),
            #[cfg(feature = "clock_sync")]
            clock_sync: None,
            inner_views: InnerViews::default(),
        }
    }

    /// Makes `thread` the one that runs the event loop, for a Commander made on another thread (the blocking pool),
    /// see [current_thread_runtime].
    pub(crate) fn set_loop_thread(&mut self, thread: Option<std::thread::ThreadId>) {
        self.loop_thread = thread;
    }

    /// Set the timeout used by default by this CommandSender.
    /// Default is None, in which case the transport layer will use its own default timeout.
    /// Individual timeouts for each action are also supported, for example, see [PreparedCall::with_timeout].
    pub fn set_local_timeout(&mut self, timeout: Duration) {
        self.default_timeout = timeout;
    }

    /// The runtime the promises of this connection run on (`call_promise`, `read_promise`, `write_promise`,
    /// [Introspect::get_promise](crate::Introspect::get_promise)), for every clone of this Commander. The default is
    /// the tokio runtime the Commander was made on, waking nobody; an egui app sets one that wakes its frames
    /// (`im_promise::Wake::egui`).
    pub fn set_promise_runtime(&self, runtime: im_promise::Runtime) {
        self.promises.set(runtime);
    }

    /// The runtime this connection's promises run on: None for a Commander made outside a tokio runtime and given
    /// none ([Self::set_promise_runtime]).
    pub fn promise_runtime(&self) -> Option<im_promise::Runtime> {
        self.promises.current()
    }

    /// Priority of requests that don't set their own (`.priority(..)` / `.urgent()` on a prepared call, read,
    /// write or stream open), [Priority::NORMAL] by default; see
    /// [ClientConfig::default_priority](crate::ClientConfig::default_priority).
    pub fn set_default_priority(&mut self, priority: Priority) {
        self.default_priority = priority;
    }

    /// Priority of requests that don't set their own, see [Self::set_default_priority].
    pub fn default_priority(&self) -> Priority {
        self.default_priority
    }

    /// A clone whose calls, reads, writes and commits run on the device at the shared time `t` (API-66), as
    /// `.at(t)` on each of them does: for clients that prepare requests out of sight, such as a [DynResource](
    /// crate::DynResource). Streams and observers don't wait.
    pub fn at(&self, t: UnixMicros<u64>) -> Commander {
        let mut commander = self.clone();
        commander.at = Some(t);
        commander
    }

    /// A clone whose requests run as they come: for what the client asks on its own to send a timed one, such as a
    /// key's index.
    pub(crate) fn untimed(&self) -> Commander {
        let mut commander = self.clone();
        commander.at = None;
        commander
    }

    pub async fn send(&self, command: Command) -> Result<(), Error> {
        self.transport_cmd_tx
            .send(command)
            .await
            .map_err(|_| Error::EventLoopNotRunning)?;
        Ok(())
    }

    pub fn blocking_send(&self, command: Command) -> Result<(), Error> {
        self.transport_cmd_tx
            .blocking_send(command)
            .map_err(|_| Error::EventLoopNotRunning)?;
        Ok(())
    }

    /// `E` is [Error] for methods without `Result`, [CallError](crate::CallError) for methods returning one;
    /// `resource` names the method in [CallError::Unimplemented](crate::CallError::Unimplemented).
    pub fn prepare_call<T: DeserializeShrinkWrapOwned, E>(
        &self,
        path: PathKind<'_>,
        args: Result<Vec<u8>, Error>,
        resource: &'static str,
    ) -> PreparedCall<T, E> {
        let facts = self.facts();
        // postpone error return to have a better syntax (one ? instead of two)
        let (postpone_err, path_kind, args) = match (self.resolve_path(&facts, path), args) {
            (Ok(path_kind), Ok(args)) => (Ok(()), path_kind, args),
            (Err(e), _) | (_, Err(e)) => (Err(e), PathKindOwned::Absolute { path: vec![] }, vec![]),
        };
        self.note_arming_call(&path_kind);
        PreparedCall {
            postpone_err,
            transport_cmd_tx: self.transport_for(&facts),
            path_kind,
            args,
            timeout_override: None,
            resource,
            error_list: None,
            _phantom: PhantomData,
        }
    }

    pub fn prepare_read<T: DeserializeShrinkWrapOwned>(
        &self,
        path: PathKind<'_>,
    ) -> PreparedRead<T> {
        let facts = self.facts();
        // postpone error return to have a better syntax
        let path_kind = self.to_api_path(path);
        let version_check = match &path_kind {
            Ok((path_kind, false)) => Self::check_resource(&facts, path_kind),
            Ok((_, true)) | Err(_) => Ok(()),
        };
        let path_kind = path_kind.and_then(|(path_kind, _)| self.on_front(path_kind));
        PreparedRead {
            transport_cmd_tx: self.transport_for(&facts),
            version_check,
            path_kind,
            timeout_override: None,
            cache: false,
            _phantom: PhantomData,
        }
    }

    /// Read of a `const` item (API-36): the device is asked once per connection, later reads (through this
    /// Commander or its clones) return the value received then, without a request. Errors are not cached.
    pub fn prepare_const_read<T: DeserializeShrinkWrapOwned>(
        &self,
        path: PathKind<'_>,
    ) -> PreparedRead<T> {
        PreparedRead {
            cache: true,
            ..self.prepare_read(path)
        }
    }

    /// Forget the values of `const` items read so far, the next read of each asks the device again.
    pub fn clear_const_cache(&self) {
        self.consts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// `E` is [Error] for properties without a user error type, [CallError](crate::CallError) for those with one;
    /// `resource` names the property in [CallError::Unimplemented](crate::CallError::Unimplemented).
    pub fn prepare_write<E>(
        &self,
        path: PathKind<'_>,
        value: Result<Vec<u8>, Error>,
        resource: &'static str,
    ) -> PreparedWrite<E> {
        let facts = self.facts();
        let (postpone_err, path_kind, value) = match (self.resolve_path(&facts, path), value) {
            (Ok(path_kind), Ok(value)) => (Ok(()), path_kind, value),
            (Err(e), _) | (_, Err(e)) => (Err(e), PathKindOwned::Absolute { path: vec![] }, vec![]),
        };
        PreparedWrite {
            postpone_err,
            transport_cmd_tx: self.transport_for(&facts),
            path_kind,
            kind: RequestKindOwned::Write {
                data: TailBytesOwned(value),
            },
            timeout_override: None,
            resource,
            error_list: None,
            _phantom_err: PhantomData,
        }
    }

    /// Commit (API-66): the device applies every `#[staged]` property written at or under `path` since the last
    /// commit, in the order they are declared. The root's path applies all of them.
    pub fn prepare_commit(&self, path: PathKind<'_>) -> PreparedCommit {
        let facts = self.facts();
        let (postpone_err, path_kind) = match self.resolve_path(&facts, path) {
            Ok(path_kind) => (Ok(()), path_kind),
            Err(e) => (Err(e), PathKindOwned::Absolute { path: vec![] }),
        };
        PreparedCommit::new(PreparedWrite {
            postpone_err,
            transport_cmd_tx: self.transport_for(&facts),
            path_kind,
            kind: RequestKindOwned::Commit,
            timeout_override: None,
            resource: "commit",
            error_list: None,
            _phantom_err: PhantomData,
        })
    }

    /// Arms (SRV-122) the level at `path` for the program named `who`: from then on the device writes the level's safe
    /// values when the pings stop. `mount` is the item id of the trait `ww_arming::Arming` in the level.
    pub fn prepare_arm(&self, path: PathKind<'_>, mount: UNib32, who: &str) -> PreparedArm {
        let asking = self.asking(path, who);
        #[cfg(feature = "hub")]
        let asking = Asking {
            tell: self.tell_target(&asking.path_kind, mount, who),
            ..asking
        };
        PreparedArm { asking, mount }
    }

    /// The trait `ww_arming::Arming` is mounted at `mount`, a path of the device's own API (SRV-122): its calls there have
    /// a secret in front, which recordings and logs of this connection leave out from now on. For a program that passes on
    /// the requests of others, like the ww hub; what this one arms or calls by itself is known.
    pub fn note_arming(&self, mount: &[UNib32]) {
        let mount = mount.iter().map(|id| ResourceIndex::new(*id)).collect();
        self.holds.note_arming(mount);
    }

    /// Learns the mount from a call of the trait `Arming` that goes past [Self::prepare_arm].
    fn note_arming_call(&self, path_kind: &PathKindOwned) {
        let Some((_, mount)) = path_kind_path(path_kind).and_then(<[_]>::split_last) else {
            return;
        };
        if self.holds.arming_paths().has(mount) {
            return;
        }
        let mount = mount.to_vec();
        let mount_kind = PathKindOwned::Absolute {
            path: mount.clone(),
        };
        let is_arming = self.on_the_way(&mount_kind, |api, chain| {
            chain.last().is_some_and(|(item, _)| is_arming(api, item))
        });
        if is_arming == Some(true) {
            self.holds.note_arming(mount);
        }
    }

    /// The level at `path` for the program named `who`, with the author's terms.
    fn asking(&self, path: PathKind<'_>, who: &str) -> Asking {
        let facts = self.facts();
        let path_kind = self.resolve_path(&facts, path);
        let mut transport_cmd_tx = self.transport_for(&facts);
        // a program has a level from when it asks for it, `at` or not
        transport_cmd_tx.at = None;
        Asking {
            transport_cmd_tx,
            level: path_kind
                .as_ref()
                .map_or_else(|_| String::new(), |path| self.level_name(path)),
            #[cfg(feature = "hub")]
            claim: path_kind
                .as_ref()
                .ok()
                .and_then(|path| self.claim_target(path)),
            path_kind,
            who: who.to_string(),
            time: None,
            signs_itself: false,
            connection: self.connection_state(),
            #[cfg(feature = "hub")]
            tell: None,
        }
    }

    /// What `read` finds on the way from the API's root to the level at `path_kind`, `None` where the API isn't known.
    fn on_the_way<T>(
        &self,
        path_kind: &PathKindOwned,
        read: impl FnOnce(&ApiBundleOwned, &[(&ApiItemOwned, Option<u32>)]) -> T,
    ) -> Option<T> {
        let PathKindOwned::Absolute { path } = path_kind else {
            return None;
        };
        let path = path.strip_prefix(self.prefix())?;
        let path: Vec<u32> = path.iter().map(|n| n.get().0).collect();
        let device = self.device_introspect();
        // a trait client's own API starts at its trait
        let client = self
            .client_introspect
            .as_ref()
            .filter(|_| self.base_path.is_none());
        let api = &device.as_ref().or(client)?.api_bundle;
        Some(read(api, &api.item_chain(&path)?))
    }

    /// `supply[1]`, or the numbers of the path where the API isn't known.
    fn level_name(&self, path_kind: &PathKindOwned) -> String {
        let named = self.on_the_way(path_kind, |_, chain| {
            let names = chain.iter().map(|(item, index)| match index {
                Some(index) => format!("{}[{index}]", item.ident),
                None => item.ident.clone(),
            });
            names.collect::<Vec<_>>().join(".")
        });
        match (named, path_kind) {
            (Some(name), _) if name.is_empty() => "the whole device".into(),
            (Some(name), _) => name,
            (None, PathKindOwned::Absolute { path }) => {
                let numbers = path.iter().map(|n| n.get().0.to_string());
                format!("the level at /{}", numbers.collect::<Vec<_>>().join("/"))
            }
            (None, _) => "a trait named by its global id".into(),
        }
    }

    /// The claim to take with a hold on the level at `path_kind`: where the level has `#[claim]`, for a connection that
    /// may go through the ww hub. None for a view of a mounted API.
    #[cfg(feature = "hub")]
    fn claim_target(&self, path_kind: &PathKindOwned) -> Option<ClaimTarget> {
        if !self.prefix.is_empty() {
            return None;
        }
        let link = self.hub_link.clone()?;
        let PathKindOwned::Absolute { path } = path_kind else {
            return None;
        };
        self.on_the_way(path_kind, |api, chain| chain.last()?.0.claim_mode(api))??;
        Some(ClaimTarget::new(link, path))
    }

    /// What to tell the ww hub of a level this program arms, for a connection that may go through one.
    #[cfg(feature = "hub")]
    fn tell_target(
        &self,
        path_kind: &Result<PathKindOwned, Error>,
        mount: UNib32,
        who: &str,
    ) -> Option<TellTarget> {
        let link = self.hub_link.clone()?;
        let level = path_kind_path(path_kind.as_ref().ok()?)?;
        Some(TellTarget::new(link, level, mount, who.to_owned()))
    }

    pub(crate) fn transport(&self) -> TransportCommander {
        self.transport_for(&self.facts())
    }

    /// The transport of a request whose path was found and checked in `facts`: the same facts tell its tags.
    fn transport_for(&self, facts: &Arc<DeviceFacts>) -> TransportCommander {
        TransportCommander {
            mount: self.binding(facts),
            cmd_tx: self.transport_cmd_tx.clone(),
            default_timeout: self.default_timeout,
            priority: self.default_priority,
            at: self.at,
            streams: self.streams.clone(),
            consts: self.consts.clone(),
            keys: self.keys.clone(),
            observes: self.observes.clone(),
            holds: self.holds.clone(),
            downloads: self.downloads.clone(),
            trace: None,
            root: self.prefix.clone(),
            detail_renderers: self.detail_renderers.clone(),
            promises: self.promises.clone(),
        }
    }

    /// Bytes of items queued per stream, see [ClientConfig::stream_queue_bytes](crate::ClientConfig::stream_queue_bytes).
    pub fn set_stream_queue_bytes(&mut self, bytes: usize) {
        self.stream_queue_bytes = bytes;
    }

    /// Offer compression on counted streams, see
    /// [ClientConfig::stream_compression](crate::ClientConfig::stream_compression).
    pub fn set_stream_compression(&mut self, on: bool) {
        self.stream_compression = on;
    }

    /// Open a stream by calling its stream function (generated `name(args)`): `delivery` is None for a plain
    /// stream (handle `S` = [Stream](crate::Stream)), the kind of a counted or reliable one (`S` =
    /// [PositionedStream](crate::PositionedStream)); `args` are the serialized arguments like
    /// [Self::prepare_call]'s; `R` is the stream function's result, see [StreamOpenResult](crate::StreamOpenResult).
    pub fn prepare_stream_open<R, S: StreamHandle>(
        &self,
        path: PathKind<'_>,
        delivery: Option<ww_self::Delivery>,
        args: Result<Vec<u8>, Error>,
    ) -> PreparedStreamOpen<R, S> {
        let facts = self.facts();
        let (postpone_err, path_kind, args) = match (self.resolve_path(&facts, path), args) {
            (Ok(path_kind), Ok(args)) => (Ok(()), path_kind, args),
            (Err(e), _) | (_, Err(e)) => (Err(e), PathKindOwned::Absolute { path: vec![] }, vec![]),
        };
        PreparedStreamOpen {
            postpone_err,
            transport_cmd_tx: self.transport_for(&facts),
            path_kind,
            delivery,
            args,
            resume: None,
            max_age_us: None,
            ack_mode: AckMode::default(),
            window: crate::DEFAULT_WINDOW,
            queue_bytes: self.stream_queue_bytes,
            compression: self.stream_compression,
            timeout_override: None,
            raw_fallible: false,
            error_check: None,
            unpack: None,
            _phantom: PhantomData,
        }
    }

    /// Resume a counted or reliable stream from `cursor` (generated `name_resume(cursor)`), with the arguments
    /// the device keeps for the session: after a reconnect or a restart of the host program. A cursor of another
    /// session than the device's opens the device's (`StreamEvent::Resumed { ended, .. }`).
    pub fn prepare_stream_resume<T, Tf: crate::ItemTime>(
        &self,
        path: PathKind<'_>,
        delivery: ww_self::Delivery,
        cursor: StreamCursor,
    ) -> PreparedStreamOpen<(), PositionedStream<T, Tf>> {
        let mut open = self.prepare_stream_open(path, Some(delivery), Ok(vec![]));
        open.resume = Some(cursor);
        open
    }

    /// Resume every counted and reliable stream opened through this commander (and its clones) that is still
    /// open, each from its cursor, after a reconnect that followed `disconnect().keep_streams()`. Their handles
    /// go on as before and see [StreamEvent::Resumed](crate::StreamEvent::Resumed), and gaps if the device didn't
    /// keep everything. A stream the device can't resume ends (its handle returns `StreamError::Closed` once
    /// drained). Observed trait levels (CLT-28) are subscribed again too, their observers see
    /// [ObserveEvent::Resumed](crate::observe::ObserveEvent::Resumed). Sinks are registered again, and a credit
    /// sink in a session opens it from where the device is: its handle sends again what the device didn't
    /// acknowledge and goes on, nothing repeated and nothing lost; one whose session the device lost (a reboot)
    /// returns [StreamError::SinkSessionLost](crate::StreamError::SinkSessionLost) on its next call. Returns how many
    /// streams, levels and credit sink sessions were resumed.
    pub async fn resume_streams(&self) -> Result<usize, Error> {
        let mut resumed = 0;
        for (shared, cmd, done_rx) in self.resume_commands()? {
            self.transport().send_command(cmd).await?;
            let answer = done_rx.await.unwrap_or(Err(Error::EventLoopNotRunning));
            resumed += self.resumed(&shared, answer);
        }
        let transport = self.transport();
        for route in self.observed_levels() {
            let permits = transport.reserve(2).await?;
            if let Some(wait) = Self::resume_level(permits, &route, &transport.mount)? {
                let (done_rx, generation) = wait;
                let answer = done_rx.await.unwrap_or(Err(Error::EventLoopNotRunning));
                resumed += Self::level_resumed(&route, generation, answer);
            }
        }
        for link in self.kept_sinks() {
            let Some((path_kind, queue_bytes, cursor)) = link.kept() else {
                continue;
            };
            let gone = link.gone();
            link.mount.move_to(&transport.mount);
            let sideband_rx = transport
                .register(&path_kind, queue_bytes, Some(link.clone()))
                .await?;
            let answer = match cursor {
                Some(cursor) => {
                    let (cmd, done_rx) = transport.sink_open_command(path_kind, cursor)?;
                    transport.send_command(cmd).await?;
                    Some(done_rx.await.unwrap_or(Err(Error::EventLoopNotRunning)))
                }
                None => None,
            };
            resumed += self.sink_resumed(
                &link,
                gone,
                cursor,
                Resumed {
                    sideband_rx,
                    answer,
                },
            );
        }
        Ok(resumed)
    }

    /// Logs "documentation updated" for a device that came back with the same API and other docs, see
    /// [DeviceApiInfo::docs_updated_since].
    pub(crate) fn note_docs_updated(&self, info: &DeviceApiInfo) {
        if info.docs_updated_since(&self.facts().connected_device) {
            tracing::info!(
                "{}: documentation updated (API hash with docs {} -> {}), the API is the same",
                info.user_api_version.crate_id,
                self.facts().connected_device.user_api_hash.with_docs,
                info.user_api_hash.with_docs,
            );
        }
    }

    /// Connects again after `disconnect().keep_streams()` (or a link that went down), through the transport and the
    /// device selection this Commander was connected with, on the same command channel: handles of streams, sinks and
    /// observers made from it (and its clones) stay valid. Then [Self::resume_streams], whose count it returns.
    ///
    /// Fails with the reason when the device isn't there (yet): the Commander stays disconnected and can try again.
    /// Also fails when the Commander is still connected, or was connected with `connect_blocking`. A device with
    /// another revision of its API on the same wire line (other firmware, CLT-81) is learned again as a first connect
    /// learns it, for this Commander and every clone: kept streams, sinks and observers whose resource holds on it
    /// resume, the others end with a warning, and calls are checked against its API from then on. A device on another
    /// wire line is refused after it connected: [Error::ReconnectedOnAnotherLine] (CLT-63), which
    /// [Self::reconnect_as] takes instead of refusing when this Commander's `speaks()` also has a client of that line
    /// (a facade, EVO-28); disconnect and make a new client otherwise. A device with the same API and other docs
    /// (EVO-69) is taken back, with "documentation updated" logged.
    pub async fn reconnect(&self) -> Result<usize, Error> {
        let Some(reconnect) = &self.reconnect else {
            return Err(Error::Unsupported {
                what: "reconnect",
                reason: "the Commander wasn't made by an async connect()".into(),
            });
        };
        self.clear_const_cache();
        self.keys.clear();
        let info = reconnect.run(&self.transport_cmd_tx).await?;
        // an event loop runs again
        self.clones.store(false, Ordering::SeqCst);
        self.note_docs_updated(&info);
        if let Err(e) = learn_again(self, info).await {
            if e.is_link_gone() {
                // nothing to leave: a disconnect now would stop a keeper that connects again
                return Err(e);
            }
            // the link just came up on the wrong API: leave the Commander disconnected, not stuck on a connection
            // this `reconnect` (or `reconnect_as`) can't take over without a fresh `disconnect().keep_streams()`
            _ = self.disconnect().asynch().await;
            return Err(e);
        }
        self.resume_streams().await
    }

    /// Connects again, like [Self::reconnect], but picks the client of the device's wire line again (CLT-63) instead
    /// of refusing a line change: a DFU may bring the device back on another line this Commander's `speaks()` also
    /// has a client of (a facade of several lines, EVO-28). On the same line, on the same API or another revision of
    /// it (CLT-81), this resumes streams exactly like [Self::reconnect] and returns an equivalent `T`. On another line,
    /// old streams, sinks and observers can't resume (their resource paths assumed the old line) and are ended; use
    /// what this returns, not the value it was called on, whose calls still assume the old line.
    ///
    /// Fails the same way [Self::reconnect] does when there is nothing to reconnect to, and with
    /// [Error::NoClientForLine] (CLT-62) only on a bug in `T`'s own set of clients: link setup already refuses any
    /// line none of `speaks()` names.
    pub async fn reconnect_as<T: crate::WwClient>(&self) -> Result<T, Error> {
        let Some(reconnect) = &self.reconnect else {
            return Err(Error::Unsupported {
                what: "reconnect",
                reason: "the Commander wasn't made by an async connect()".into(),
            });
        };
        self.clear_const_cache();
        self.keys.clear();
        let info = reconnect.run(&self.transport_cmd_tx).await?;
        // an event loop runs again
        self.clones.store(false, Ordering::SeqCst);
        self.note_docs_updated(&info);
        let info = match learn_again(self, info.clone()).await {
            Ok(()) => {
                self.resume_streams().await?;
                return T::try_from_cmd(self.clone());
            }
            Err(Error::ReconnectedOnAnotherLine { .. }) => info,
            Err(e) if e.is_link_gone() => return Err(e),
            Err(e) => {
                _ = self.disconnect().asynch().await;
                return Err(e);
            }
        };
        // another line this Commander also speaks (link setup refused any other one): old streams, sinks and
        // observers assumed the old line's resource paths and can't resume on this one
        self.end_kept_streams();
        let config = reconnect.config().clone();
        let mut commander = crate::client::prepared_connection::create_commander(
            config,
            self.transport_cmd_tx.clone(),
            info,
        )
        .await?;
        commander.set_reconnect(reconnect.clone());
        commander.announce_learned().await?;
        T::try_from_cmd(commander)
    }

    /// Why a reconnect's device isn't the one this Commander (or `T`) was connected to: naming both wire lines when
    /// the device changed line (CLT-63), else the generic "its API differs" [Error::IncompatibleResource]. Also used
    /// by the hub-supervised reconnect (CLT-40), which gives up the same way: it has no `T` to pick a client with.
    pub(crate) fn reconnected_elsewhere_error(&self, info: DeviceApiInfo) -> Error {
        match (
            self.facts().connected_device.user_api_wire,
            info.user_api_wire,
        ) {
            (Some(old_wire), Some(new_wire)) if !old_wire.same_line(&new_wire) => {
                Error::ReconnectedOnAnotherLine {
                    device: Box::new(info.user_api_version),
                    old_wire,
                    new_wire,
                }
            }
            _ => Error::IncompatibleResource {
                resource: "the reconnected device".into(),
                device: Box::new(info.user_api_version),
                reason: "its API differs from the one connected before".into(),
            },
        }
    }

    /// Blocking variant of [Self::resume_streams].
    pub fn resume_streams_blocking(&self) -> Result<usize, Error> {
        let mut resumed = 0;
        for (shared, cmd, done_rx) in self.resume_commands()? {
            self.transport().send_command_blocking(cmd)?;
            let answer = done_rx
                .blocking_recv()
                .unwrap_or(Err(Error::EventLoopNotRunning));
            resumed += self.resumed(&shared, answer);
        }
        let transport = self.transport();
        for route in self.observed_levels() {
            let permits = futures_lite::future::block_on(transport.reserve(2))?;
            if let Some(wait) = Self::resume_level(permits, &route, &transport.mount)? {
                let (done_rx, generation) = wait;
                let answer = done_rx
                    .blocking_recv()
                    .unwrap_or(Err(Error::EventLoopNotRunning));
                resumed += Self::level_resumed(&route, generation, answer);
            }
        }
        for link in self.kept_sinks() {
            let Some((path_kind, queue_bytes, cursor)) = link.kept() else {
                continue;
            };
            let gone = link.gone();
            link.mount.move_to(&transport.mount);
            let sideband_rx =
                transport.register_blocking(&path_kind, queue_bytes, Some(link.clone()))?;
            let answer = match cursor {
                Some(cursor) => {
                    let (cmd, done_rx) = transport.sink_open_command(path_kind, cursor)?;
                    transport.send_command_blocking(cmd)?;
                    Some(
                        done_rx
                            .blocking_recv()
                            .unwrap_or(Err(Error::EventLoopNotRunning)),
                    )
                }
                None => None,
            };
            resumed += self.sink_resumed(
                &link,
                gone,
                cursor,
                Resumed {
                    sideband_rx,
                    answer,
                },
            );
        }
        Ok(resumed)
    }

    /// Sinks waiting for a resume after `disconnect().keep_streams()`.
    fn kept_sinks(&self) -> Vec<Arc<SinkLink>> {
        let mut sinks = self.sinks.lock().unwrap_or_else(|e| e.into_inner());
        sinks.retain(|s| s.strong_count() > 0);
        sinks.iter().filter_map(Weak::upgrade).collect()
    }

    /// Hand a sink what its resume brought, 1 for a credit sink session that goes on. `gone`: the links that went for it
    /// before the resume.
    fn sink_resumed(
        &self,
        link: &SinkLink,
        gone: u32,
        cursor: Option<StreamCursor>,
        resumed: Resumed,
    ) -> usize {
        let answer = &resumed.answer;
        let continues = match (cursor, answer) {
            (Some(cursor), Some(answer)) => SinkLink::continues(cursor, answer),
            _ => false,
        };
        if matches!(answer, Some(Err(e)) if e.is_link_gone()) {
            debug!("a credit sink session was not resumed: {answer:?}");
            if self.kept.waits() {
                return 0;
            }
        } else if cursor.is_some() && !continues {
            warn!("a credit sink session could not be resumed: {answer:?}");
        }
        let is_up = link.resume(resumed, gone);
        if !is_up && !self.kept.waits() {
            // nobody would resume or end it
            link.end(Error::Disconnected);
        }
        (is_up && continues) as usize
    }

    fn observed_levels(&self) -> Vec<Arc<dyn LevelRoute>> {
        self.observes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    fn resume_level(
        permits: Places<'_>,
        route: &Arc<dyn LevelRoute>,
        now: &MountBinding,
    ) -> Result<crate::client::observe::Wait, Error> {
        let pending: Option<Pending> = route.clone().resume(now, DEFAULT_REQUEST_TIMEOUT)?;
        Ok(pending.and_then(|p| send_pending(permits, p)))
    }

    fn level_resumed(
        route: &Arc<dyn LevelRoute>,
        generation: u64,
        answer: Result<Vec<u8>, Error>,
    ) -> usize {
        match route.resumed(generation, answer) {
            Ok(()) => 1,
            Err(e) if e.is_link_gone() => {
                debug!("a level was not observed again: {e}");
                0
            }
            Err(e) => {
                warn!("observing a level could not be resumed: {e}");
                0
            }
        }
    }

    /// Observe the properties of the trait level at `path` (CLT-28, generated `observe(cfg)` and
    /// `observe_<name>(mode)`): `cfg` is what this observer asks for, `extract` picks what it receives from each
    /// update (the update itself, or one property). `.subscribe().await` returns the [Observer](crate::observe::Observer)
    /// once the device answered.
    pub fn prepare_observe<U: LevelUpdate, T>(
        &self,
        path: PathKind<'_>,
        cfg: U::Config,
        extract: fn(U) -> Option<T>,
    ) -> PreparedObserve<U, T> {
        self.prepare_observe_with(path, cfg, crate::observe::Extract::One(extract))
    }

    /// [prepare_observe](Self::prepare_observe) of a `+batched` property (API-39): the observer gets one value per
    /// sample, each with its own device time, whether the device sends them one by one or in batches.
    pub fn prepare_observe_samples<U: LevelUpdate, T>(
        &self,
        path: PathKind<'_>,
        cfg: U::Config,
        extract: fn(U) -> Option<crate::observe::BatchedOwned<T>>,
    ) -> PreparedObserve<U, T> {
        self.prepare_observe_with(path, cfg, crate::observe::Extract::Samples(extract))
    }

    /// What the device says its firmware image leaves out.
    pub(crate) fn image_facts(&self) -> ww_version::ImageFacts {
        self.facts().connected_device.image_facts
    }

    fn prepare_observe_with<U: LevelUpdate, T>(
        &self,
        path: PathKind<'_>,
        cfg: U::Config,
        extract: crate::observe::Extract<U, T>,
    ) -> PreparedObserve<U, T> {
        let facts = self.facts();
        let entries = crate::observe::LevelConfig::to_entries(&cfg);
        let image_facts = facts.connected_device.image_facts;
        let resolved = self
            .check_observe_supported()
            .and_then(|()| crate::client::observe::check_samples_taken(image_facts, &entries))
            .and_then(|()| self.resolve_path(&facts, path));
        let (postpone_err, path) = match resolved {
            Ok(PathKindOwned::Absolute { path }) => (Ok(()), path),
            Ok(other) => (
                Err(Error::User(format!(
                    "observing needs an absolute path or a trait client with a base path, got {other:?}"
                ))),
                vec![],
            ),
            Err(e) => (Err(e), vec![]),
        };
        PreparedObserve {
            postpone_err,
            transport: self.transport_for(&facts),
            image_facts,
            names: crate::client::observe::names_of::<U::Config>(),
            path,
            cfg: ObserveConfig {
                entries,
                budget: None,
            },
            queue_bytes: self.stream_queue_bytes,
            extract,
            with_last: false,
            timeout: None,
        }
    }

    /// Observing needs `ww_client_server` 0.2 (API-38) on the device.
    fn check_observe_supported(&self) -> Result<(), Error> {
        let model = &self.facts().connected_device.api_model_version;
        if model.crate_id.is_empty() {
            // not connected through link setup (tests), nothing known
            return Ok(());
        }
        let v = &model.version;
        if (v.major.0, v.minor.0) < (0, 2) {
            return Err(Error::Unsupported {
                what: "observing properties",
                reason: format!(
                    "the device's API model is ww_client_server {}.{}.{}, observing needs 0.2 or newer",
                    v.major.0, v.minor.0, v.patch.0
                ),
            });
        }
        Ok(())
    }

    fn resume_commands(&self) -> Result<Vec<(Arc<Shared>, Command, ResponseReceiver)>, Error> {
        let streams: Vec<Arc<Shared>> = {
            let mut streams = self.streams.lock().unwrap_or_else(|e| e.into_inner());
            streams.retain(|s| s.strong_count() > 0);
            streams.iter().filter_map(Weak::upgrade).collect()
        };
        let now = self.binding(&self.facts());
        let mut commands = vec![];
        for shared in streams {
            let inner = shared.lock();
            let Some(cursor) = inner.cursor() else {
                continue;
            };
            // ended: closed, or not waiting for a resume any more (Commander::end_shifted)
            if inner.is_finished() || !inner.attached {
                continue;
            }
            let path = inner.path.clone();
            let max_age_us = inner.max_age_us();
            let (delivery, compression) = inner.compression();
            drop(inner);
            let mount = &shared.mount;
            mount.move_to(&now);
            let priority = self.default_priority;
            let path_kind = PathKindOwned::Absolute { path: path.clone() };
            let open = |raw| {
                stream_open_request(
                    mount,
                    &path_kind,
                    priority,
                    Some(cursor),
                    max_age_us,
                    raw,
                    vec![],
                )
            };
            let bytes = open(!compression)?;
            let raw_reopen = raw_reopen(
                mount,
                delivery,
                compression,
                &path,
                priority,
                || open(true),
                self.default_timeout,
            )?;
            let (done_tx, done_rx) = oneshot::channel();
            let cmd = Command::OpenStream {
                done_tx: mount.watch(done_tx, &bytes),
                bytes,
                timeout: self.default_timeout,
                hook: Box::new(StreamOpenHook::new::<()>(
                    shared.clone(),
                    Some(cursor),
                    raw_reopen,
                )),
            };
            commands.push((shared, cmd, done_rx));
        }
        Ok(commands)
    }

    fn resumed(&self, shared: &Shared, answer: Result<Vec<u8>, Error>) -> usize {
        match answer {
            Ok(_) => return 1,
            Err(e) if e.is_link_gone() && self.kept.waits() => {
                debug!("a stream was not resumed, it waits: {e}");
                return 0;
            }
            Err(e) if e.is_link_gone() => debug!("a stream was not resumed, it ends: {e}"),
            Err(e) => warn!("a stream could not be resumed, it ends: {e}"),
        }
        shared.lock().ended();
        shared.wake();
        0
    }

    pub async fn prepare_stream<T: DeserializeShrinkWrapOwned>(
        &self,
        path: PathKind<'_>,
    ) -> Result<Stream<T>, Error> {
        let facts = self.facts();
        let path_kind = self.resolve_path(&facts, path)?;
        let transport_cmd_tx = self.transport_for(&facts);
        let rx = transport_cmd_tx
            .register_stream(&path_kind, self.stream_queue_bytes)
            .await?;
        Ok(Stream {
            transport_cmd_tx,
            path_kind,
            rx,
            unpacker: crate::client::batch::Unpacker::new(None),
            pending: Default::default(),
            _phantom: PhantomData,
        })
    }

    pub fn prepare_stream_blocking<T: DeserializeShrinkWrapOwned>(
        &self,
        path: PathKind<'_>,
    ) -> Result<Stream<T>, Error> {
        let facts = self.facts();
        let path_kind = self.resolve_path(&facts, path)?;
        let transport_cmd_tx = self.transport_for(&facts);
        let rx = transport_cmd_tx.register_stream_blocking(&path_kind, self.stream_queue_bytes)?;
        Ok(Stream {
            transport_cmd_tx,
            path_kind,
            rx,
            unpacker: crate::client::batch::Unpacker::new(None),
            pending: Default::default(),
            _phantom: PhantomData,
        })
    }

    pub async fn prepare_sink<T: DeserializeShrinkWrapOwned>(
        &self,
        path: PathKind<'_>,
    ) -> Result<Sink<T>, Error> {
        self.sink(path, false).await
    }

    pub fn prepare_sink_blocking<T: DeserializeShrinkWrapOwned>(
        &self,
        path: PathKind<'_>,
    ) -> Result<Sink<T>, Error> {
        self.sink_blocking(path, false)
    }

    /// Sink with credit-based flow control (`#[credit] sink!(..)`), see `docs/nomicon/sink_credit.md`.
    pub async fn prepare_credit_sink<T: DeserializeShrinkWrapOwned>(
        &self,
        path: PathKind<'_>,
    ) -> Result<Sink<T>, Error> {
        self.sink(path, true).await
    }

    /// Sink with credit-based flow control (`#[credit] sink!(..)`), see `docs/nomicon/sink_credit.md`.
    pub fn prepare_credit_sink_blocking<T: DeserializeShrinkWrapOwned>(
        &self,
        path: PathKind<'_>,
    ) -> Result<Sink<T>, Error> {
        self.sink_blocking(path, true)
    }

    async fn sink<T>(&self, path: PathKind<'_>, credit: bool) -> Result<Sink<T>, Error> {
        let facts = self.facts();
        let path_kind = self.resolve_path(&facts, path)?;
        let transport = self.transport_for(&facts);
        let link = self.sink_link(&path_kind, &transport.mount);
        let rx = transport
            .register(&path_kind, self.stream_queue_bytes, Some(link.clone()))
            .await?;
        Ok(Sink::new(transport, path_kind, rx, credit, link))
    }

    fn sink_blocking<T>(&self, path: PathKind<'_>, credit: bool) -> Result<Sink<T>, Error> {
        let facts = self.facts();
        let path_kind = self.resolve_path(&facts, path)?;
        let transport = self.transport_for(&facts);
        let link = self.sink_link(&path_kind, &transport.mount);
        let rx =
            transport.register_blocking(&path_kind, self.stream_queue_bytes, Some(link.clone()))?;
        Ok(Sink::new(transport, path_kind, rx, credit, link))
    }

    /// A new sink's link, in the registry for [Self::resume_streams]; it shares `mount` with the sink's handle.
    fn sink_link(&self, path_kind: &PathKindOwned, mount: &MountBinding) -> Arc<SinkLink> {
        let link = Arc::new(SinkLink::new(
            path_kind.clone(),
            self.stream_queue_bytes,
            mount.clone(),
        ));
        let mut sinks = self.sinks.lock().unwrap_or_else(|e| e.into_inner());
        sinks.retain(|s| s.strong_count() > 0);
        sinks.push(Arc::downgrade(&link));
        link
    }

    pub fn introspect(&self) -> Introspect {
        Introspect::new(
            self.transport(),
            self.facts().connected_device.user_api_version.clone(),
            self.facts().connected_device.user_api_hash.clone(),
            self.resolver,
        )
    }

    pub fn base_path(&self) -> Option<&Vec<ResourceIndex>> {
        self.base_path.as_ref()
    }

    pub fn set_base_path(&mut self, base_path: Vec<ResourceIndex>) {
        self.base_path = Some(base_path);
    }

    /// The connected device, see [Self::device_api_info].
    pub fn info(&self) -> DeviceApiInfo {
        self.device_api_info()
    }

    /// The keeper of the connection, `None` for one made by `connect_blocking()`.
    pub(crate) fn reconnect_handle(&self) -> Option<&Arc<Reconnect>> {
        self.reconnect.as_ref()
    }

    pub(crate) fn set_reconnect(&mut self, reconnect: Arc<Reconnect>) {
        #[cfg(feature = "hub")]
        self.set_hub_link(HubLink::Kept(Arc::downgrade(&reconnect)));
        self.reconnect = Some(reconnect);
    }

    /// The connection goes through the ww hub, or may.
    #[cfg(feature = "hub")]
    pub(crate) fn set_hub_link(&mut self, link: HubLink) {
        self.hub_link = Some(link);
    }

    /// What happens to the connection (CLT-40): the link went, a reconnect through the ww hub attempted, done or
    /// given up. Events from the moment of the call on; for a Commander made by hand or connected with
    /// `connect_blocking` the receiver is closed.
    pub fn connection_events(&self) -> tokio::sync::broadcast::Receiver<crate::ConnectionEvent> {
        match &self.reconnect {
            Some(r) => r.events.subscribe(),
            None => tokio::sync::broadcast::channel(1).1,
        }
    }

    /// Where the connection is now (CLT-75): connecting (and which attempt), connected (and where), or not trying.
    /// Changes as [Self::connection_events] tell; `None` for a Commander made by hand or connected with
    /// `connect_blocking`.
    pub fn connection_state(&self) -> Option<tokio::sync::watch::Receiver<crate::ConnectionState>> {
        self.reconnect.as_ref().map(|r| r.state.clone())
    }

    /// Hurries a connection that reconnects by itself (CLT-75: a keep-trying one, or one through the ww hub), for an
    /// app that knows more than the backoff does: the network just came back, the user pressed "retry".
    ///
    /// - Waiting between attempts: the next one starts now and the backoff starts over from its first wait
    ///   ([Attempting](crate::RetryNow::Attempting)).
    /// - During an attempt: it is stopped and a new one starts at once ([Restarted](crate::RetryNow::Restarted)).
    /// - Connected: a ping goes to the device, so that a link whose other end is gone is found
    ///   ([Pinged](crate::RetryNow::Pinged)).
    /// - A connection that doesn't reconnect by itself is left as it is ([NotTrying](crate::RetryNow::NotTrying)).
    pub async fn retry_now(&self) -> crate::RetryNow {
        match &self.reconnect {
            Some(r) => r.retry_now().await,
            None => crate::RetryNow::NotTrying,
        }
    }

    /// What [Self::retry_now] reaches, without keeping the connection alive (a [TotalsSender](crate::TotalsSender)).
    pub(crate) fn retry_handle(&self) -> std::sync::Weak<Reconnect> {
        self.reconnect
            .as_ref()
            .map(Arc::downgrade)
            .unwrap_or_default()
    }

    /// A view of the API mounted at `api` (CLT-84), the path of a slot's `api` as the device names it: the same link,
    /// its own device facts (nothing learned yet), trait paths, `const` values, keys and kept streams and sinks. The
    /// observed levels are shared by the slot's views, as the device has one subscription per level. Requests go out
    /// with `api` in front of their path. `outer` is what `api` was found with, a binding of this Commander.
    pub(crate) fn mount_view(&self, api: Vec<ResourceIndex>, outer: MountBinding) -> Commander {
        let observes = self.mounted_observes.of(&api);
        let prefix: Arc<[ResourceIndex]> = api.into();
        let facts: FactsCell = Arc::new(RwLock::new(Arc::new(DeviceFacts {
            connected_device: DeviceApiInfo::empty(),
            device_introspect: None,
            api_match: ApiMatch::NoClientApi,
            learned: false,
            no_introspection: false,
            mount: MountFacts {
                tags: outer.tags().untagged_inside(),
                ..MountFacts::default()
            },
        })));
        let view = Commander {
            transport_cmd_tx: self.transport_cmd_tx.clone(),
            base_path: None,
            view: Some(ViewState::new(
                prefix.clone(),
                facts.clone(),
                outer,
                self.holds.clone(),
            )),
            prefix,
            default_timeout: self.default_timeout,
            default_priority: self.default_priority,
            at: self.at,
            client_introspect: None,
            facts,
            traits_only: false,
            any_api: false,
            global_paths: GlobalPaths::new(self.resolver),
            // the mounted API answers with its own details: shown as bytes until a client's view registers its
            // renderer
            detail_renderers: self.detail_renderers.clone(),
            promises: self.promises.clone(),
            resolver: self.resolver,
            stream_queue_bytes: self.stream_queue_bytes,
            stream_compression: self.stream_compression,
            streams: StreamRegistry::default(),
            sinks: SinkRegistry::default(),
            consts: ConstCache::default(),
            keys: KeyCaches::default(),
            observes,
            // the paths of its holds start with the slot's
            holds: self.holds.clone(),
            through_hub: self.through_hub.clone(),
            downloads: self.downloads.clone(),
            mounted_observes: self.mounted_observes.clone(),
            kept: self.kept.clone(),
            // the link's Commander reconnects, the view learns the mounted API again
            reconnect: None,
            // its levels are the device's, the hub names them by their whole path
            #[cfg(feature = "hub")]
            hub_link: self.hub_link.clone(),
            clones: self.clones.clone(),
            loop_thread: self.loop_thread,
            // the device's clock is the link's
            #[cfg(feature = "clock_sync")]
            clock_sync: None,
            inner_views: InnerViews::default(),
        };
        view.kept.add_view(&view.streams, &view.sinks);
        view.detail_renderers.set(&view.prefix, None);
        view
    }

    /// Path of the API root this Commander talks to: a mount view's prefix (CLT-84), empty for the device's own.
    pub(crate) fn prefix(&self) -> &[ResourceIndex] {
        &self.prefix
    }

    /// A handle that doesn't keep the connection alive, for the keeper that reconnects through the hub (CLT-40).
    pub(crate) fn downgrade(&self) -> WeakCommander {
        WeakCommander {
            cmd_tx: self.transport_cmd_tx.downgrade(),
            clones: Arc::downgrade(&self.clones),
            loop_thread: self.loop_thread,
            base_path: self.base_path.clone(),
            prefix: self.prefix.clone(),
            view: self.view.clone(),
            default_timeout: self.default_timeout,
            default_priority: self.default_priority,
            at: self.at,
            client_introspect: self.client_introspect.clone(),
            facts: self.facts.clone(),
            traits_only: self.traits_only,
            any_api: self.any_api,
            global_paths: self.global_paths.clone(),
            detail_renderers: self.detail_renderers.clone(),
            promises: self.promises.clone(),
            resolver: self.resolver,
            stream_queue_bytes: self.stream_queue_bytes,
            stream_compression: self.stream_compression,
            streams: self.streams.clone(),
            sinks: self.sinks.clone(),
            consts: self.consts.clone(),
            keys: self.keys.clone(),
            observes: self.observes.clone(),
            holds: self.holds.clone(),
            through_hub: self.through_hub.clone(),
            downloads: self.downloads.clone(),
            mounted_observes: self.mounted_observes.clone(),
            kept: self.kept.clone(),
            #[cfg(feature = "hub")]
            hub_link: self.hub_link.clone(),
            #[cfg(feature = "clock_sync")]
            clock_sync: self.clock_sync.as_ref().map(Arc::downgrade),
        }
    }

    /// This connection's own steering of the device's clock onto the PC's UTC (CLT-46): `None` when it is off
    /// ([ClientConfig::clock_sync](crate::ClientConfig::clock_sync)) or the Commander was made by hand; otherwise
    /// also for a device without the clock ([Phase::Unsupported](crate::clock_sync::Phase::Unsupported)), and while
    /// the connection goes through the ww hub, which steers ([Phase::ThroughHub](crate::clock_sync::Phase::ThroughHub)).
    #[cfg(feature = "clock_sync")]
    pub fn clock_sync(&self) -> Option<crate::clock_sync::ClockSteering> {
        self.clock_sync
            .clone()
            .map(crate::clock_sync::ClockSteering::from_shared)
    }

    /// Starts the connection's own clock steering (CLT-46), see [crate::clock_sync::Start]; not without a tokio
    /// runtime to run it on (a blocking connect from a plain thread).
    #[cfg(feature = "clock_sync")]
    pub(crate) fn start_clock_sync(&mut self, start: crate::clock_sync::Start) {
        if let Some(senders) = self.prepare_clock_sync() {
            self.run_clock_sync(senders, start);
        }
    }

    /// The clock steering's handle for [Self::clock_sync], before its task runs ([Self::run_clock_sync]): `None`
    /// without a tokio runtime to run it on.
    #[cfg(feature = "clock_sync")]
    pub(crate) fn prepare_clock_sync(&mut self) -> Option<crate::clock_sync::auto::Senders> {
        if crate::rt::can_spawn().is_err() {
            debug!("no tokio runtime: the connection doesn't steer the device's clock");
            return None;
        }
        let (shared, senders) = crate::clock_sync::prepare();
        self.clock_sync = Some(shared);
        Some(senders)
    }

    /// Starts the steering task [Self::prepare_clock_sync] prepared.
    #[cfg(feature = "clock_sync")]
    pub(crate) fn run_clock_sync(
        &self,
        senders: crate::clock_sync::auto::Senders,
        start: crate::clock_sync::Start,
    ) {
        let (Ok(()), Some(shared)) = (crate::rt::can_spawn(), &self.clock_sync) else {
            return;
        };
        crate::clock_sync::start(shared, senders, self.downgrade(), start);
    }

    pub(crate) fn cmd_tx(&self) -> &mpsc::Sender<Command> {
        &self.transport_cmd_tx
    }

    /// Ends the streams, observed levels and sinks waiting for a resume, those of mount views included: no reconnect
    /// comes (CLT-40 gave up).
    pub(crate) fn end_kept_streams(&self) {
        let own = (self.streams.clone(), self.sinks.clone());
        for (streams, sinks) in self.kept.of_views().into_iter().chain([own]) {
            let streams: Vec<Arc<Shared>> =
                streams.locked().iter().filter_map(Weak::upgrade).collect();
            for shared in streams {
                shared.lock().ended();
                shared.wake();
            }
            let sinks: Vec<Arc<SinkLink>> =
                sinks.locked().iter().filter_map(Weak::upgrade).collect();
            for link in sinks {
                link.end(Error::Disconnected);
            }
        }
        for route in self.observed_levels() {
            route.on_detached();
        }
    }

    /// A keeper resumes what waits with the next link, or ends it.
    pub(crate) fn supervise_kept(&self) {
        self.kept.supervise();
    }

    /// After a reconnect learned another revision of the device's API (CLT-81; `before`, the facts it replaced): ends
    /// the kept streams, observed levels and sinks whose resource doesn't hold on the device now, each with a warning,
    /// so that none resumes onto a resource that changed or moved. A resource holds when the client's API still matches
    /// the device's at its path ([Self::check_resource]) and the device's resource there is compatible with the one
    /// it had; when either of the device's APIs is unknown, nothing tells a moved resource apart, and none holds.
    pub(crate) fn end_shifted(&self, before: &DeviceFacts) {
        let now = self.facts();
        let devices = self.global_paths.gate().compare(before, &now);
        let devices = devices.as_deref();
        // registries hold paths as the device names them: a mount view's prefix comes off first (CLT-84)
        let in_api = |path: &[ResourceIndex]| path.strip_prefix(&*self.prefix).map(<[_]>::to_vec);
        let holds = |path: &[ResourceIndex]| match in_api(path) {
            Some(path) => kept_resource_holds(&now, devices, &path),
            None => Err("not under the mounted API's path".into()),
        };
        let streams: Vec<Arc<Shared>> = {
            let streams = self.streams.lock().unwrap_or_else(|e| e.into_inner());
            streams.iter().filter_map(Weak::upgrade).collect()
        };
        for shared in streams {
            let mut inner = shared.lock();
            if inner.is_finished() {
                continue;
            }
            if let Err(reason) = holds(&inner.path) {
                warn!(
                    "stream {:?} ends, the device's API changed: {reason}",
                    inner.path
                );
                inner.ended();
                drop(inner);
                shared.wake();
            }
        }
        let ended: Vec<Arc<dyn LevelRoute>> = {
            let mut observes = self.observes.lock().unwrap_or_else(|e| e.into_inner());
            let shifted: Vec<Vec<ResourceIndex>> = observes
                .keys()
                .filter(|path| {
                    match in_api(path).map_or_else(
                        || Err("not under the mounted API's path".into()),
                        |path| level_holds(&now, devices, &path),
                    ) {
                        Ok(()) => false,
                        Err(reason) => {
                            warn!("observing {path:?} ends, the device's API changed: {reason}");
                            true
                        }
                    }
                })
                .cloned()
                .collect();
            shifted
                .iter()
                .filter_map(|path| observes.remove(path))
                .collect()
        };
        for route in ended {
            route.on_ended();
        }
        for link in self.kept_sinks() {
            let Some((PathKindOwned::Absolute { path }, _, _)) = link.kept() else {
                // a trait path: the device finds the trait in a compatible version itself (API-20)
                continue;
            };
            if let Err(reason) = holds(&path) {
                warn!("sink {path:?} ends, the device's API changed: {reason}");
                link.end(Error::IncompatibleResource {
                    resource: format!("{path:?}"),
                    device: Box::new(now.connected_device.user_api_version.clone()),
                    reason,
                });
            }
        }
    }

    /// The client's API, and its renderer of typed common-error details for requests under this Commander's prefix.
    pub(crate) fn set_client_introspect(&mut self, client_bundle: IntrospectBundle) {
        self.detail_renderers
            .set(&self.prefix, client_bundle.detail.clone());
        if let Some(view) = &self.view {
            view.set_client(client_bundle.clone());
        }
        self.client_introspect = Some(client_bundle);
    }

    /// This connection for requests made from the device's introspection data: they are not compared with the
    /// client's API, which may have another shape at the same path.
    pub(crate) fn any_api(&self) -> Self {
        let mut any = self.clone();
        any.any_api = true;
        any
    }

    pub fn client_introspect(&self) -> Option<&IntrospectBundle> {
        self.client_introspect.as_ref()
    }

    /// Decides the API match of the facts this Commander holds now, see [DeviceFacts::resolve_api_match].
    pub(crate) fn resolve_api_match(&mut self) -> Result<(), Error> {
        let mut facts = DeviceFacts::clone(&self.facts());
        facts.resolve_api_match(self.client_introspect.as_ref(), self.resolver)?;
        self.publish(facts);
        Ok(())
    }

    /// The device's API and types (client signature), `None` when the device has introspection disabled and no cache
    /// has it. A reconnect onto another revision of the device's API (CLT-81) replaces it for every clone.
    pub fn device_introspect(&self) -> Option<IntrospectBundle> {
        self.facts().device_introspect.clone()
    }

    /// What is known of the device now, the same for every clone (CLT-75, CLT-81).
    pub(crate) fn facts(&self) -> Arc<DeviceFacts> {
        self.facts.read_locked().clone()
    }

    /// A clone that keeps the facts of now, whatever is learned later: what is compared with them, the ids found in
    /// them and the tags of its requests are of one API (SRV-129). A slot that serves another one by then refuses its
    /// requests, and the view this was made from learns again.
    pub(crate) fn fixed(&self) -> Commander {
        self.fixed_at(self.facts())
    }

    fn fixed_at(&self, facts: Arc<DeviceFacts>) -> Commander {
        let mut fixed = self.clone();
        fixed.facts = Arc::new(RwLock::new(facts));
        fixed
    }

    /// A clone for the slots in this API: it follows what the view learns, also where this one is [fixed](Self::fixed),
    /// and takes absolute paths, also where this one is a trait client's or knows traits alone. It shares no
    /// [kept views](InnerViews): one of them may hold it.
    pub(crate) fn live(&self) -> Commander {
        let mut live = self.clone();
        live.inner_views = InnerViews::default();
        live.base_path = None;
        live.traits_only = false;
        if let Some(view) = &self.view {
            live.facts = view.facts().clone();
        }
        live
    }

    /// This Commander for the client of a level below, for generated code and a level's client made by hand.
    #[doc(hidden)]
    pub fn for_level(&self) -> Cow<'_, Commander> {
        Cow::Borrowed(self)
    }

    /// This Commander for what is looked up now and used later (the element with a key), for generated code. In a mount
    /// view whose slot tells its APIs apart it stays with the API of now: an index of another one is never sent.
    #[doc(hidden)]
    pub fn for_found(&self) -> Cow<'_, Commander> {
        let facts = self.facts();
        if facts.mount.tags.is_tagged() {
            Cow::Owned(self.fixed_at(facts))
        } else {
            Cow::Borrowed(self)
        }
    }

    /// This Commander for a resource found in the API with the tags `found`: [fixed](Self::fixed) to them, an error
    /// where the view knows another API by now, and where this is no view: the ids of a mounted API name other items
    /// of the device's own. As it is for the device's own API, and where nothing tells the tags.
    pub(crate) fn as_found(&self, found: Option<&MountTags>) -> Result<Cow<'_, Commander>, Error> {
        let Some(found) = found else {
            return Ok(Cow::Borrowed(self));
        };
        let Some(view) = &self.view else {
            return Err(Error::Other(
                "the resource is in the API mounted in a mount slot, nothing was sent: use the commander of the \
                 slot's view (DynWalked::cmd)"
                    .into(),
            ));
        };
        let facts = self.facts();
        if !facts.mount.tags.is_same(found) {
            return Err(MountBinding::new(view.clone(), found.clone()).changed());
        }
        Ok(Cow::Owned(self.fixed_at(facts)))
    }

    /// The slot has another load of the API known already, or the same one: its requests carry the same tags.
    pub(crate) fn remount(&self, mount: MountFacts) {
        let is_reloaded = {
            let mut facts = self.facts.write_locked();
            if facts.mount.is_same(&mount) {
                return;
            }
            let is_reloaded = facts.mount.load != mount.load;
            let mut now = DeviceFacts::clone(&facts);
            now.mount = mount;
            *facts = Arc::new(now);
            is_reloaded
        };
        if is_reloaded {
            self.forget_instance();
        }
    }

    /// Another instance of the API answers: it has its own `const` values and elements.
    pub(crate) fn forget_instance(&self) {
        self.clear_const_cache();
        self.keys.clear();
    }

    /// What requests built from `facts` are for: in the device's own API they carry no tags.
    pub(crate) fn binding(&self, facts: &Arc<DeviceFacts>) -> MountBinding {
        match &self.view {
            Some(view) => MountBinding::new(view.clone(), facts.mount.tags.clone()),
            None => MountBinding::of_device(
                self.facts.clone(),
                facts.clone(),
                self.global_paths.gate().clone(),
            ),
        }
    }

    /// The views kept of the slots in this API.
    pub(crate) fn inner_views(&self) -> &InnerViews {
        &self.inner_views
    }

    /// What a mount view knows of its slot, `None` for the connected device's own API.
    pub(crate) fn view_state(&self) -> Option<&Arc<ViewState>> {
        self.view.as_ref()
    }

    /// Replaces the device facts for this Commander and every clone of it.
    pub(crate) fn publish(&self, facts: DeviceFacts) {
        self.publish_announced(facts, None);
    }

    /// [Self::publish] on a running link: the event loop hears of it, and lets the requests go that it held for the
    /// new facts (CLT-81). Fails, with nothing published, when the event loop is gone.
    pub(crate) async fn publish_learned(&self, facts: DeviceFacts) -> Result<(), Error> {
        let permit = self.transport_cmd_tx.reserve().await;
        let permit = permit.map_err(|_| Error::EventLoopNotRunning)?;
        self.publish_announced(facts, Some(permit));
        Ok(())
    }

    /// Tells the event loop of facts published already, see [Self::publish_learned].
    async fn announce_learned(&self) -> Result<(), Error> {
        self.send(Command::GlobalPaths(self.global_paths.clone()))
            .await
    }

    fn publish_announced(&self, facts: DeviceFacts, permit: Option<mpsc::Permit<'_, Command>>) {
        let facts = Arc::new(facts);
        // the device's own detail type, for a client that doesn't know it at build time (CLT-93)
        self.detail_renderers.set_device(
            &self.prefix,
            facts
                .device_introspect
                .as_ref()
                .and_then(|b| crate::DetailRenderer::from_bundle(&b.api_bundle)),
        );
        if facts.learned {
            // before the facts: who builds a request reads the facts first, so none has the tags of this API and a
            // path of the one before
            self.attach_global_paths(&facts);
        }
        let announcement =
            permit.map(|permit| (permit, Command::GlobalPaths(self.global_paths.clone())));
        // before the facts of this Commander: a request built from those is for the device the gate knows
        self.global_paths
            .gate()
            .publish(facts.clone(), announcement);
        *self.facts.write_locked() = facts;
    }

    /// Tells the global trait paths (SRV-53) how to reach the device, and its API if that is known.
    fn attach_global_paths(&self, facts: &Arc<DeviceFacts>) {
        let api = match &facts.device_introspect {
            Some(bundle) => Some(Some(bundle)),
            None if facts.no_introspection => Some(None),
            None => None,
        };
        self.global_paths.attach(
            self.transport_for(facts).downgrade(),
            facts.connected_device.user_api_version.clone(),
            facts.connected_device.user_api_hash.clone(),
            api,
        );
    }

    /// The facts of `info` before its API is learned: the client's introspection data as the device's when its API
    /// is the client's.
    pub(crate) fn facts_of(&self, info: DeviceApiInfo) -> DeviceFacts {
        DeviceFacts {
            device_introspect: self
                .client_introspect
                .clone()
                .filter(|client| client.api_hash.no_docs == info.user_api_hash.no_docs),
            connected_device: info,
            api_match: ApiMatch::NoClientApi,
            learned: false,
            no_introspection: false,
            // of the same slot, until its presence says more
            mount: self.facts().mount.clone(),
        }
    }

    /// Changes the device facts of this Commander and its clones in place.
    #[cfg(test)]
    pub(crate) fn with_facts(&self, change: impl FnOnce(&mut DeviceFacts)) {
        let mut facts = DeviceFacts::clone(&self.facts());
        change(&mut facts);
        self.publish(facts);
    }

    #[cfg(test)]
    pub(crate) fn set_device_introspect(&self, device_bundle: IntrospectBundle) {
        self.with_facts(|f| f.device_introspect = Some(device_bundle));
    }

    /// Makes this a keep-trying connection's Commander (CLT-75): the facts it holds are what it expects, until the
    /// first connect publishes the learned ones.
    pub(crate) fn expect_learned(&mut self) {
        let mut facts = DeviceFacts::clone(&self.facts());
        facts.learned = false;
        self.publish(facts);
    }

    /// The holds the connection's event loop knows too.
    pub(crate) fn set_holds(&mut self, holds: HoldRegistry) {
        self.holds = holds;
    }

    /// The ww hub the connection goes through, which what connects it tells.
    pub(crate) fn set_through_hub(&mut self, through_hub: ThroughHub) {
        self.through_hub = through_hub;
    }

    /// The device facts were learned from a device already (CLT-75).
    pub(crate) fn has_learned(&self) -> bool {
        self.facts().learned
    }

    /// The device this Commander is connected to (or was, or expects before a keep-trying connection's first connect).
    /// A reconnect onto another revision of the device's API (CLT-81) replaces it for every clone.
    pub fn device_api_info(&self) -> DeviceApiInfo {
        self.facts().connected_device.clone()
    }

    /// The request path for `path`, as [Self::to_api_path] resolves it, with a mount view's prefix in front (CLT-84).
    pub(crate) fn to_ww_client_server_path(
        &self,
        path: PathKind<'_>,
    ) -> Result<(PathKindOwned, bool), Error> {
        let (path_kind, from_global) = self.to_api_path(path)?;
        Ok((self.on_front(path_kind)?, from_global))
    }

    /// `path`, a path in this Commander's API, as the connected device names it: a mount view's prefix in front
    /// (CLT-84). A global trait path the view couldn't resolve is refused: the device would look for the trait in its
    /// own tree first, not in the mounted API.
    fn on_front(&self, path_kind: PathKindOwned) -> Result<PathKindOwned, Error> {
        if self.prefix.is_empty() {
            return Ok(path_kind);
        }
        match path_kind {
            PathKindOwned::Absolute { path } => Ok(PathKindOwned::Absolute {
                path: self.prefix.iter().copied().chain(path).collect(),
            }),
            global => Err(Error::Unsupported {
                what: "a global trait path into a mount",
                reason: format!(
                    "{global:?} is not in the mounted API's introspection data, which is needed to find it"
                ),
            }),
        }
    }

    /// The path in this Commander's API for `path`: a trait client's base path in place of a global one, or a global
    /// path the API's introspection data resolves to an absolute one (SRV-53, then true), or the global path as it
    /// goes on the wire.
    fn to_api_path(&self, path: PathKind<'_>) -> Result<(PathKindOwned, bool), Error> {
        if matches!(path, PathKind::Absolute { .. }) && self.base_path.is_some() {
            return Err(Error::User(
                "CommandSender configured as trait attachment, but used with absolute path".into(),
            ));
        }
        let path_kind = match path {
            PathKind::Absolute { path } => PathKindOwned::Absolute {
                path: path.iter().collect::<Result<Vec<_>, _>>()?,
            },
            PathKind::GlobalCompact {
                gid,
                path_from_trait,
            } => {
                if let Some(base) = &self.base_path {
                    let mut path = base.clone();
                    for n in path_from_trait.iter() {
                        path.push(n?);
                    }
                    PathKindOwned::Absolute { path }
                } else if let Some(path) = self.resolve_compact(&gid, &path_from_trait)? {
                    return Ok((PathKindOwned::Absolute { path }, true));
                } else {
                    PathKindOwned::GlobalCompact {
                        gid,
                        path_from_trait: path_from_trait.iter().collect::<Result<Vec<_>, _>>()?,
                    }
                }
            }
            PathKind::GlobalFull {
                gid,
                trait_name,
                path_from_trait,
            } => {
                let gid_owned = gid.make_owned();
                if let Some(base) = &self.base_path {
                    let mut path = base.clone();
                    for n in path_from_trait.iter() {
                        path.push(n?);
                    }
                    PathKindOwned::Absolute { path }
                } else if let Some(mut path) =
                    self.global_paths
                        .resolve(&gid_owned.crate_id, &gid_owned.version, trait_name)
                {
                    for n in path_from_trait.iter() {
                        path.push(n?);
                    }
                    return Ok((PathKindOwned::Absolute { path }, true));
                } else if let Some(id) = ww_global::trait_id(gid.crate_id, trait_name)
                    && gid.version.pre.is_none()
                {
                    // the trait's ww_global id is shorter on the wire; a device built before the id existed answers
                    // TraitNotFound and the event loop asks again with GlobalFull (API-20)
                    let v = &gid.version;
                    PathKindOwned::GlobalCompact {
                        gid: CompactVersion::new(id, v.major.0, v.minor.0, v.patch.0),
                        path_from_trait: path_from_trait.iter().collect::<Result<Vec<_>, _>>()?,
                    }
                } else {
                    PathKindOwned::GlobalFull {
                        gid: gid_owned,
                        trait_name: trait_name.to_string(),
                        path_from_trait: path_from_trait.iter().collect::<Result<Vec<_>, _>>()?,
                    }
                }
            }
        };
        if self.traits_only
            && let PathKindOwned::Absolute { path } = &path_kind
        {
            return Err(Error::AbsolutePathInTraitsOnly(format!("{path:?}")));
        }
        Ok((path_kind, false))
    }

    /// Absolute path of a trait named by its `ww_global` id, from the device's introspection data (SRV-53).
    fn resolve_compact(
        &self,
        gid: &CompactVersion,
        path_from_trait: &wire_weaver::shrink_wrap::RefVec<'_, ResourceIndex>,
    ) -> Result<Option<Vec<ResourceIndex>>, Error> {
        let Some(entry) = ww_global::entry(gid.gid.id.0)
            .filter(|e| e.kind == ww_global::EntryKind::Trait && e.retired.is_none())
        else {
            return Ok(None);
        };
        let (crate_id, Some(trait_name)) = entry.split() else {
            return Ok(None);
        };
        let version = VersionOwned::new(gid.major.0, gid.minor.0, gid.patch.0);
        let Some(mut path) = self.global_paths.resolve(crate_id, &version, trait_name) else {
            return Ok(None);
        };
        for n in path_from_trait.iter() {
            path.push(n?);
        }
        Ok(Some(path))
    }

    /// The request path for `path`, checked against `facts`: those its request is built from.
    fn resolve_path(
        &self,
        facts: &DeviceFacts,
        path: PathKind<'_>,
    ) -> Result<PathKindOwned, Error> {
        let (path_kind, from_global) = self.to_api_path(path)?;
        // a path resolved from a global one is in the device's tree, not the client's API (SRV-53)
        if !from_global && !self.any_api {
            Self::check_resource(facts, &path_kind)?;
        }
        self.on_front(path_kind)
    }

    /// Check that the connected device has a compatible resource at the path, see [Commander::resolve_api_match].
    /// Only absolute paths are checked, trait paths without a base path can't be mapped onto the client's API.
    fn check_resource(facts: &DeviceFacts, path_kind: &PathKindOwned) -> Result<(), Error> {
        let PathKindOwned::Absolute { path } = path_kind else {
            return Ok(());
        };
        check_resource(facts, path)
    }

    pub fn disconnect(&self) -> PreparedDisconnect {
        // a reconnect through the same Commander (`keep_streams`) may find other firmware
        self.clear_const_cache();
        let disconnect = PreparedDisconnect::new(self.transport_cmd_tx.clone())
            .with_stopped(self.clones.clone());
        #[cfg(feature = "clock_sync")]
        let disconnect = disconnect.with_clock_sync(self.clock_sync.clone());
        disconnect
    }
}

/// Whether a kept handle's resource at `path` holds on the device `now` describes, see [Commander::end_shifted];
/// `devices` compares the device's API before with its API now. The reason when it doesn't.
pub(crate) fn kept_resource_holds(
    now: &DeviceFacts,
    devices: Option<&ApiCompat>,
    path: &[ResourceIndex],
) -> Result<(), String> {
    check_resource(now, path).map_err(|e| e.to_string())?;
    let Some(devices) = devices else {
        return Err(
            "the device's API before or now is unknown, a moved resource can't be told apart"
                .into(),
        );
    };
    let Some(resource) = devices.resolve(path) else {
        return Err("not in the device's API before, as far as it was known".into());
    };
    match resource.verdict {
        // one wire line keeps what is at a path (CLT-116)
        Verdict::Compatible | Verdict::Unknown => Ok(()),
        Verdict::Missing | Verdict::Omitted => {
            Err(format!("{}: the device doesn't have it now", resource.name))
        }
        Verdict::Incompatible(reason) => Err(format!("{}: {reason}", resource.name)),
    }
}

/// Whether an observed trait level at `path` holds on the device `now` describes: each property the device had in it
/// holds ([kept_resource_holds]), as the level's updates carry them all.
pub(crate) fn level_holds(
    now: &DeviceFacts,
    devices: Option<&ApiCompat>,
    path: &[ResourceIndex],
) -> Result<(), String> {
    let Some(ids) = devices.and_then(|d| d.property_ids(path)) else {
        return Err("the level isn't in the device's API before, or that API is unknown".into());
    };
    if ids.is_empty() && !path.is_empty() {
        // a mount slot: the API names the slot, not the `presence` in it
        return kept_resource_holds(now, devices, path);
    }
    for id in ids {
        let mut property = path.to_vec();
        property.push(ResourceIndex::new(wire_weaver::prelude::UNib32(id)));
        kept_resource_holds(now, devices, &property)?;
    }
    Ok(())
}

/// [Commander::check_resource] of an absolute `path` against `facts`.
pub(crate) fn check_resource(facts: &DeviceFacts, path: &[ResourceIndex]) -> Result<(), Error> {
    let compat = match &facts.api_match {
        ApiMatch::NoClientApi | ApiMatch::Identical => return Ok(()),
        ApiMatch::Checked(compat) | ApiMatch::DeviceApiUnknown(compat) => compat,
        ApiMatch::DesignLineUnknown(compat, wire) => {
            return match compat.resolve(path) {
                Some(resource) => Err(Error::DesignLineUnchecked {
                    resource: resource.name,
                    device: Box::new(facts.connected_device.user_api_version.clone()),
                    wire: *wire,
                }),
                None => Ok(()),
            };
        }
    };
    let Some(resource) = compat.resolve(path) else {
        return Ok(());
    };
    let device = || Box::new(facts.connected_device.user_api_version.clone());
    match resource.verdict {
        // an unknown one goes out: the device answers for what it doesn't have (CLT-116)
        Verdict::Compatible | Verdict::Unknown => check_version(facts, &resource.since),
        Verdict::Missing => {
            // prefer a more specific error if the resource was added later than device's version
            check_version(facts, &resource.since)?;
            Err(Error::NotImplementedByDevice {
                resource: resource.name,
                device: device(),
            })
        }
        // an optional item the device leaves out, known from its introspection data
        Verdict::Omitted => Err(Error::NotImplementedByDevice {
            resource: resource.name,
            device: device(),
        }),
        Verdict::Incompatible(reason) => Err(Error::IncompatibleResource {
            resource: resource.name,
            device: device(),
            reason: reason.clone(),
        }),
    }
}

/// Every `#[since]` along a resource's path against the device's wire version of the crate that declares it
/// (EVO-24, EVO-26): a `ww_stdlib` trait's markers against the device's version of that crate, the API's own
/// against the device's root wire version. A marker whose crate's wire version on the device is unknown (no
/// introspection data for a `ww_stdlib` crate, or no wire version declared) isn't checked.
fn check_version(facts: &DeviceFacts, markers: &[Since]) -> Result<(), Error> {
    for marker in markers {
        let device_wire = match marker.device_wire {
            Some(wire) => wire,
            None if marker.root => match facts.connected_device.user_api_wire {
                Some(wire) => wire,
                None => continue,
            },
            None => continue,
        };
        if !has_since(device_wire, marker.since) {
            return Err(Error::OlderProtocol {
                device: Box::new(facts.connected_device.user_api_version.clone()),
                crate_id: marker.crate_id.clone(),
                device_wire,
                required: marker.since,
            });
        }
    }
    Ok(())
}

/// The answer of a request in flight. Dropped before it came, it tells the event loop, so that the request is
/// cancelled on the device at once rather than at its timeout (SRV-47).
pub(crate) struct Answer {
    rx: Option<ResponseReceiver>,
    /// Cleared once the answer came.
    cmd_tx: Option<mpsc::Sender<Command>>,
}

impl std::future::Future for Answer {
    type Output = Result<Result<Vec<u8>, Error>, Error>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        let Some(rx) = self.rx.as_mut() else {
            return std::task::Poll::Ready(Err(Error::RxDispatcherNotRunning));
        };
        let answer = std::task::ready!(std::pin::Pin::new(rx).poll(cx));
        self.cmd_tx = None;
        std::task::Poll::Ready(answer.map_err(|_| Error::RxDispatcherNotRunning))
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        // the receiver first: the event loop looks for closed ones
        drop(self.rx.take());
        if let Some(cmd_tx) = self.cmd_tx.take() {
            // a full queue wakes the event loop anyway; the request is reaped then or at its timeout
            _ = cmd_tx.try_send(Command::CallerGone);
        }
    }
}

impl TransportCommander {
    /// The renderer of the typed common-error details of the API at `path` (API-80, CLT-93), for the items of a
    /// multi request: it is answered as one, so its items carry no path of their own.
    pub(crate) fn detail_renderer_at(
        &self,
        path: &[ResourceIndex],
    ) -> Option<crate::DetailRenderer> {
        self.detail_renderers
            .for_path(&ww_client_server::PathKind::absolute(path))
    }

    /// Wait for the answer `rx` brings, see [Answer].
    pub(crate) fn answer(&self, rx: ResponseReceiver) -> Answer {
        Answer {
            rx: Some(rx),
            cmd_tx: Some(self.cmd_tx.clone()),
        }
    }

    /// Cached response bytes of a `const` item read, see [Commander::prepare_const_read].
    pub(crate) fn cached_const(&self, path_kind: &PathKindOwned) -> Option<Vec<u8>> {
        self.mount.check().ok()?;
        let key = path_kind.to_ww_bytes_owned().ok()?;
        self.consts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
    }

    pub(crate) fn cache_const(&self, path_kind: &PathKindOwned, response: &[u8]) {
        // an answer that comes after the view learned another API is none of that one's
        if self.mount.check().is_ok()
            && let Ok(key) = path_kind.to_ww_bytes_owned()
        {
            self.consts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, response.to_vec());
        }
    }

    pub(crate) fn default_timeout(&self) -> Duration {
        self.default_timeout
    }

    /// What an introspection download at this root waits for, see [Downloads].
    pub(crate) fn download_turn(&self) -> Arc<tokio::sync::Semaphore> {
        self.downloads.turn(&self.root)
    }

    pub(crate) fn downgrade(&self) -> WeakTransport {
        WeakTransport {
            cmd_tx: self.cmd_tx.downgrade(),
            default_timeout: self.default_timeout,
            priority: self.priority,
            streams: self.streams.clone(),
            consts: self.consts.clone(),
            keys: self.keys.clone(),
            observes: self.observes.clone(),
            holds: self.holds.clone(),
            downloads: self.downloads.clone(),
            root: self.root.clone(),
            mount: self.mount.clone(),
            detail_renderers: self.detail_renderers.clone(),
            promises: self.promises.clone(),
        }
    }

    pub(crate) async fn send_command(&self, cmd: Command) -> Result<(), Error> {
        let permit = self.cmd_tx.reserve().await;
        let permit = permit.map_err(|_| Error::EventLoopNotRunning)?;
        self.mount.send(permit, cmd)
    }

    pub(crate) fn send_command_blocking(&self, cmd: Command) -> Result<(), Error> {
        refuse_async_context();
        futures_lite::future::block_on(self.send_command(cmd))
    }

    /// Subscribe to events on `path_kind`, returns once the event loop routes them to the returned receiver, so that
    /// nothing the device sends after this is lost.
    pub(crate) async fn register_stream(
        &self,
        path_kind: &PathKindOwned,
        queue_bytes: usize,
    ) -> Result<StreamUpdateReceiver, Error> {
        self.register(path_kind, queue_bytes, None).await
    }

    /// [Self::register_stream] of a sink, whose `link` hears when the connection goes.
    pub(crate) async fn register(
        &self,
        path_kind: &PathKindOwned,
        queue_bytes: usize,
        sink: Option<Arc<SinkLink>>,
    ) -> Result<StreamUpdateReceiver, Error> {
        let (tx, rx) = event_queue(queue_bytes);
        let (registered_tx, registered_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::OnStreamEvent {
                path_kind: Box::new(path_kind.clone()),
                stream_event_tx: tx,
                registered_tx,
                sink,
                mount: self.mount.clone(),
            })
            .await
            .map_err(|_| Error::RxDispatcherNotRunning)?;
        registered_rx
            .await
            .map_err(|_| Error::RxDispatcherNotRunning)?;
        Ok(rx)
    }

    /// Blocking variant of [Self::register_stream].
    pub(crate) fn register_stream_blocking(
        &self,
        path_kind: &PathKindOwned,
        queue_bytes: usize,
    ) -> Result<StreamUpdateReceiver, Error> {
        self.register_blocking(path_kind, queue_bytes, None)
    }

    /// Blocking variant of [Self::register].
    pub(crate) fn register_blocking(
        &self,
        path_kind: &PathKindOwned,
        queue_bytes: usize,
        sink: Option<Arc<SinkLink>>,
    ) -> Result<StreamUpdateReceiver, Error> {
        let (tx, rx) = event_queue(queue_bytes);
        let (registered_tx, registered_rx) = oneshot::channel();
        self.cmd_tx
            .blocking_send(Command::OnStreamEvent {
                path_kind: Box::new(path_kind.clone()),
                stream_event_tx: tx,
                registered_tx,
                sink,
                mount: self.mount.clone(),
            })
            .map_err(|_| Error::RxDispatcherNotRunning)?;
        registered_rx
            .blocking_recv()
            .map_err(|_| Error::RxDispatcherNotRunning)?;
        Ok(rx)
    }

    pub(crate) async fn send_message_expect_response(
        &self,
        bytes: Vec<u8>,
        done_tx: ResponseSender,
        timeout: Option<Duration>,
    ) -> Result<(), Error> {
        let done_tx = self.mount.watch(done_tx, &bytes);
        self.send_command(Command::SendMessage {
            bytes,
            done_tx: Some((done_tx, timeout.unwrap_or(self.default_timeout))),
            trace: self.trace,
        })
        .await
    }

    pub(crate) fn send_message_expect_response_blocking(
        &self,
        bytes: Vec<u8>,
        done_tx: ResponseSender,
        timeout: Option<Duration>,
    ) -> Result<(), Error> {
        let done_tx = self.mount.watch(done_tx, &bytes);
        self.send_command_blocking(Command::SendMessage {
            bytes,
            done_tx: Some((done_tx, timeout.unwrap_or(self.default_timeout))),
            trace: self.trace,
        })
    }

    /// The bytes of a request of `kind` to `path_kind`, at this handle's priority. The event loop writes the seq. In a
    /// mount view it carries the tags of the slots on its way, those the handle was made with (SRV-129).
    fn request(&self, path_kind: PathKindOwned, kind: RequestKindOwned) -> Result<Vec<u8>, Error> {
        self.holds.allow_arming(&path_kind, &kind)?;
        if let Some(path) = path_kind_path(&path_kind) {
            self.holds.allow(path, &kind)?;
        }
        let priority = self
            .holds
            .priority(self.priority, path_kind_path(&path_kind), &kind)
            .to_wire();
        let request = ww_client_server::RequestOwned {
            seq: UVlq32Backfill(0),
            priority,
            context: None,
            kind: self.mount.build(&path_kind, kind)?,
            path_kind,
        };
        Ok(request.to_ww_bytes_owned()?)
    }

    /// `kind`, run at this handle's time when it has one (API-66).
    fn timed(&self, kind: RequestKindOwned) -> RequestKindOwned {
        match self.at {
            Some(t) => RequestKindOwned::At {
                t,
                kind: Box::new(kind),
            },
            None => kind,
        }
    }

    /// Take the terms of the `items` joined into one multi request: the highest priority one of them asked for,
    /// and the time they all run at.
    pub(crate) fn join(&mut self, items: &[TransportCommander]) -> Result<(), Error> {
        for item in items {
            self.priority = self.priority.max(item.priority);
            if !item.mount.is_same(&self.mount) {
                return Err(match item.mount.is_of_view(&self.mount) {
                    // the API was learned again between the first item and this one
                    true => self.mount.changed(),
                    false => Error::MultiReq("resources must be in the same API".into()),
                });
            }
            if item.at != self.at {
                return Err(Error::MultiReq(
                    "resources must run at the same time (at)".into(),
                ));
            }
        }
        Ok(())
    }

    /// Send a request of `kind` to `path_kind`, its answer comes through the receiver.
    pub(crate) async fn send_request(
        &self,
        path_kind: PathKindOwned,
        kind: RequestKindOwned,
        timeout: Option<Duration>,
    ) -> Result<ResponseReceiver, Error> {
        let req = self.request(path_kind, self.timed(kind))?;
        let (done_tx, done_rx) = oneshot::channel();
        self.send_message_expect_response(req, done_tx.into(), timeout)
            .await?;
        Ok(done_rx)
    }

    /// Blocking variant of [Self::send_request].
    pub(crate) fn send_request_blocking(
        &self,
        path_kind: PathKindOwned,
        kind: RequestKindOwned,
        timeout: Option<Duration>,
    ) -> Result<ResponseReceiver, Error> {
        let req = self.request(path_kind, self.timed(kind))?;
        let (done_tx, done_rx) = oneshot::channel();
        self.send_message_expect_response_blocking(req, done_tx.into(), timeout)?;
        Ok(done_rx)
    }

    /// [Self::send_request] for a sign of life or an end of `level`: not sent once that arming is over, also when another
    /// thread arms the level anew at this moment.
    pub(crate) async fn send_request_of(
        &self,
        level: &Arming,
        (path_kind, kind): Ask,
        timeout: Option<Duration>,
    ) -> Result<ResponseReceiver, Error> {
        let bytes = self.request(path_kind, self.timed(kind))?;
        let (done_tx, done_rx) = oneshot::channel();
        let done_tx = self.mount.watch(done_tx, &bytes);
        let command = Command::SendMessage {
            bytes,
            done_tx: Some((done_tx, timeout.unwrap_or(self.default_timeout))),
            trace: self.trace,
        };
        let permit = self.cmd_tx.reserve().await;
        let permit = permit.map_err(|_| Error::EventLoopNotRunning)?;
        level.queue_own(|| self.mount.send(permit, command))?;
        Ok(done_rx)
    }

    /// Blocking variant of [Self::send_request_of].
    pub(crate) fn send_request_of_blocking(
        &self,
        level: &Arming,
        ask: Ask,
        timeout: Option<Duration>,
    ) -> Result<ResponseReceiver, Error> {
        refuse_async_context();
        futures_lite::future::block_on(self.send_request_of(level, ask, timeout))
    }

    /// [Self::send_request] without an answer (seq 0).
    pub(crate) async fn send_request_forget(
        &self,
        path_kind: PathKindOwned,
        kind: RequestKindOwned,
    ) -> Result<(), Error> {
        let kind = self.timed(kind);
        let commit = self.mount.commit_of(&path_kind, &kind);
        let writes = MountBinding::targets(&path_kind, &kind);
        self.send_command(self.forget_command(path_kind, kind)?)
            .await?;
        self.mount.committed(commit);
        self.mount.wrote(writes);
        Ok(())
    }

    /// Blocking variant of [Self::send_request_forget].
    pub(crate) fn send_request_forget_blocking(
        &self,
        path_kind: PathKindOwned,
        kind: RequestKindOwned,
    ) -> Result<(), Error> {
        let kind = self.timed(kind);
        let commit = self.mount.commit_of(&path_kind, &kind);
        let writes = MountBinding::targets(&path_kind, &kind);
        self.send_command_blocking(self.forget_command(path_kind, kind)?)?;
        self.mount.committed(commit);
        self.mount.wrote(writes);
        Ok(())
    }

    /// [Self::send_request], with what tells that the device keeps the request until its time.
    pub(crate) async fn send_request_pending(
        &self,
        path_kind: PathKindOwned,
        kind: RequestKindOwned,
        timeout: Option<Duration>,
    ) -> Result<(ResponseReceiver, QueuedAnswer), Error> {
        let req = self.request(path_kind, self.timed(kind))?;
        let (done_tx, done_rx, queued_rx) = ResponseSender::with_queued();
        self.send_message_expect_response(req, done_tx, timeout)
            .await?;
        Ok((done_rx, QueuedAnswer::new(queued_rx)))
    }

    /// The command that sends a request of `kind` without an answer.
    fn forget_command(
        &self,
        path_kind: PathKindOwned,
        kind: RequestKindOwned,
    ) -> Result<Command, Error> {
        Ok(Command::SendMessage {
            bytes: self.request(path_kind, kind)?,
            done_tx: None,
            trace: None,
        })
    }

    /// [Self::send_request_forget] where nothing can wait: an error when the command queue is full.
    pub(crate) fn try_send_forget(
        &self,
        path_kind: PathKindOwned,
        kind: RequestKindOwned,
    ) -> Result<(), Error> {
        let command = self.forget_command(path_kind, kind)?;
        match self.try_reserve()? {
            Some(place) => place.send(command),
            None => Err(Error::Other("the command queue is full".into())),
        }
    }

    /// [Self::try_send_forget] for the end of `level`, see [Self::send_request_of].
    pub(crate) fn try_send_forget_of(
        &self,
        level: &Arming,
        path_kind: PathKindOwned,
        kind: RequestKindOwned,
    ) -> Result<(), Error> {
        let command = self.forget_command(path_kind, kind)?;
        match self.try_reserve()? {
            Some(place) => level.queue_own(|| place.send(command)),
            None => Err(Error::Other("the command queue is full".into())),
        }
    }

    /// `n` places in the command queue, so that commands built later under a lock keep their order.
    pub(crate) async fn reserve(&self, n: usize) -> Result<Places<'_>, Error> {
        let permits = self.cmd_tx.reserve_many(n).await;
        Ok(Places {
            permits: permits.map_err(|_| Error::EventLoopNotRunning)?,
            mount: &self.mount,
        })
    }

    /// `n` places in the command queue, None if it is full.
    pub(crate) fn try_reserve_many(&self, n: usize) -> Result<Option<Places<'_>>, Error> {
        match self.cmd_tx.try_reserve_many(n) {
            Ok(permits) => Ok(Some(Places {
                permits,
                mount: &self.mount,
            })),
            Err(mpsc::error::TrySendError::Full(())) => Ok(None),
            Err(mpsc::error::TrySendError::Closed(())) => Err(Error::EventLoopNotRunning),
        }
    }

    /// A place in the command queue, None if it is full, for [Self::write_forget_command] and
    /// [Self::sideband_command].
    pub(crate) fn try_reserve(&self) -> Result<Option<Place<'_>>, Error> {
        match self.cmd_tx.try_reserve() {
            Ok(permit) => Ok(Some(Place {
                permit,
                mount: &self.mount,
            })),
            Err(mpsc::error::TrySendError::Full(())) => Ok(None),
            Err(mpsc::error::TrySendError::Closed(())) => Err(Error::EventLoopNotRunning),
        }
    }

    /// Write to a sink, without a reply.
    pub(crate) fn write_forget_command(
        &self,
        path_kind: PathKindOwned,
        value: Vec<u8>,
    ) -> Result<Command, Error> {
        let data = TailBytesOwned(value);
        self.forget_command(path_kind, RequestKindOwned::Write { data })
    }

    /// Write to a credit sink (API-34), without a reply: the device acknowledges it by sideband.
    pub(crate) fn sink_write_command(
        &self,
        path_kind: PathKindOwned,
        write: ww_stream::sink::SinkWriteOut<'_>,
    ) -> Result<Command, Error> {
        self.forget_command(
            path_kind,
            match write.units {
                None => RequestKindOwned::SinkWrite {
                    pos: write.pos,
                    data: TailBytesOwned(write.data.to_vec()),
                },
                Some(units) => RequestKindOwned::SinkWriteUnits {
                    units,
                    pos: write.pos,
                    data: TailBytesOwned(write.data.to_vec()),
                },
            },
        )
    }

    /// Open a credit sink's session `cursor` (API-34), the answer (`StreamOpened`) comes through the receiver.
    pub(crate) fn sink_open_command(
        &self,
        path_kind: PathKindOwned,
        cursor: StreamCursor,
    ) -> Result<(Command, ResponseReceiver), Error> {
        let req = self.request(
            path_kind,
            RequestKindOwned::StreamOpen {
                raw: false,
                resume: Some(cursor),
                max_age: None,
                args: TailBytesOwned(vec![]),
            },
        )?;
        let (done_tx, done_rx) = oneshot::channel();
        let done_tx = self.mount.watch(done_tx, &req);
        let cmd = Command::SendMessage {
            bytes: req,
            done_tx: Some((done_tx, self.default_timeout)),
            trace: None,
        };
        Ok((cmd, done_rx))
    }

    /// Stream sideband request, nobody waits for the reply.
    pub(crate) fn sideband_command(
        &self,
        path_kind: PathKindOwned,
        sideband: StreamSideband,
    ) -> Result<Command, Error> {
        let req = self.request(path_kind, RequestKindOwned::StreamSideband { sideband })?;
        let (done_tx, _done_rx) = oneshot::channel();
        let done_tx = self.mount.watch(done_tx, &req);
        Ok(Command::SendMessage {
            bytes: req,
            done_tx: Some((done_tx, self.default_timeout)),
            trace: None,
        })
    }

    /// Send a stream's or a sink's `sideband` and return once it is queued: its answer goes to the stream by its
    /// path, and the caller not waiting for it doesn't cancel it ([Command::SendDetached]).
    pub(crate) async fn send_stream_sideband(
        &self,
        path_kind: PathKindOwned,
        sideband: StreamSideband,
        timeout: Option<Duration>,
    ) -> Result<(), Error> {
        let req = self.request(path_kind, RequestKindOwned::StreamSideband { sideband })?;
        self.send_command(Command::SendDetached {
            bytes: req,
            timeout: timeout.unwrap_or(self.default_timeout),
            trace: self.trace,
        })
        .await
    }

    /// Send a stream's or a sink's `sideband` and return once it is queued: its answer goes to the stream by its
    /// path, and the caller not waiting for it doesn't cancel it ([Command::SendDetached]).
    pub(crate) fn send_stream_sideband_blocking(
        &self,
        path_kind: PathKindOwned,
        sideband: StreamSideband,
        timeout: Option<Duration>,
    ) -> Result<(), Error> {
        let req = self.request(path_kind, RequestKindOwned::StreamSideband { sideband })?;
        self.send_command_blocking(Command::SendDetached {
            bytes: req,
            timeout: timeout.unwrap_or(self.default_timeout),
            trace: self.trace,
        })
    }

    /// The request for the introspection data at [Self::root]. A mounted API is asked for it without its own slot's
    /// tag: this is how the client learns an API it doesn't know.
    fn introspect_request(&self) -> Result<Vec<u8>, Error> {
        let path_kind = PathKindOwned::Absolute {
            path: self.root.to_vec(),
        };
        let outer = TransportCommander {
            mount: self.mount.outer(),
            ..self.clone()
        };
        outer.request(path_kind, RequestKindOwned::Introspect)
    }

    pub(crate) async fn send_introspect(
        &self,
        _timeout: Option<Duration>,
    ) -> Result<StreamUpdateReceiver, Error> {
        let req = self.introspect_request()?;
        // introspection data must not be dropped: a device that sends more than a bundle may have loses the link
        let (stream_event_tx, stream_event_rx) = bulk_queue(ww_self::compressed::MAX_LEN);
        self.cmd_tx
            .send(Command::OnStreamEvent {
                path_kind: Box::new(PathKindOwned::Absolute {
                    path: self.root.to_vec(),
                }),
                stream_event_tx,
                // the request is sent after this, its events can't overtake the registration
                registered_tx: oneshot::channel().0,
                sink: None,
                mount: self.mount.outer(),
            })
            .await
            .map_err(|_| Error::EventLoopNotRunning)?;
        self.send_command(Command::SendMessage {
            bytes: req,
            done_tx: None,
            trace: None,
        })
        .await?;
        Ok(stream_event_rx)
    }

    pub(crate) fn send_introspect_blocking(
        &self,
        _timeout: Option<Duration>,
    ) -> Result<StreamUpdateReceiver, Error> {
        let req = self.introspect_request()?;
        // introspection data must not be dropped: a device that sends more than a bundle may have loses the link
        let (stream_event_tx, stream_event_rx) = bulk_queue(ww_self::compressed::MAX_LEN);
        self.cmd_tx
            .blocking_send(Command::OnStreamEvent {
                path_kind: Box::new(PathKindOwned::Absolute {
                    path: self.root.to_vec(),
                }),
                stream_event_tx,
                // the request is sent after this, its events can't overtake the registration
                registered_tx: oneshot::channel().0,
                sink: None,
                mount: self.mount.outer(),
            })
            .map_err(|_| Error::EventLoopNotRunning)?;
        self.send_command_blocking(Command::SendMessage {
            bytes: req,
            done_tx: None,
            trace: None,
        })?;
        Ok(stream_event_rx)
    }
}

// this will panic due to trying to block a runtime thread
// impl Drop for DynClient {
//     fn drop(&mut self) {
//         _ = self.disconnect_blocking();
//     }
// }

impl Drop for Commander {
    fn drop(&mut self) {
        // A clone (a trait client of `ww info`, say) going away must not disconnect the others
        if Arc::strong_count(&self.clones) > 1 {
            return;
        }
        // disconnected already: the event loop is gone, a second disconnect would only wait for its channel to close
        if self.clones.load(Ordering::SeqCst) {
            return;
        }
        let disconnect = self
            .disconnect()
            .reason(wire_weaver::DisconnectReason::CommanderDropped);
        if self.loop_thread.is_some() && self.loop_thread == current_thread_runtime() {
            // The event loop runs on this very thread, which a wait would block: it only gets to the disconnect once
            // this thread is back in the runtime, so it is handed over without waiting.
            // `disconnect().asynch().await` is how such a program waits until the device is released.
            disconnect.hand_over();
            return;
        }
        // until the event loop closed the transport (a few ms), 50 ms at most, so that a program that exits right
        // after has said goodbye to the device: was always 50 ms, which a short command (`ww hub status`) paid on
        // every run
        disconnect.on_drop(Duration::from_millis(50));
    }
}

/// This thread, when it drives a current-thread tokio runtime (`#[tokio::test]`, `new_current_thread`), or a page.
pub(crate) fn current_thread_runtime() -> Option<std::thread::ThreadId> {
    #[cfg(target_arch = "wasm32")]
    return Some(std::thread::current().id());
    #[cfg(not(target_arch = "wasm32"))]
    tokio_thread()
}

#[cfg(not(target_arch = "wasm32"))]
fn tokio_thread() -> Option<std::thread::ThreadId> {
    let rt = tokio::runtime::Handle::try_current().ok()?;
    (rt.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread)
        .then(|| std::thread::current().id())
}

/// The path of a request that names its resource by one.
fn path_kind_path(path_kind: &PathKindOwned) -> Option<&[ResourceIndex]> {
    match path_kind {
        PathKindOwned::Absolute { path } => Some(path),
        _ => None,
    }
}
