//! Runs a generated server on [ww_device::Server] in a device thread, connected to the host event loop through the
//! `in_process` transport. Tests drive it with a generated client, exactly as a real device over USB, link setup,
//! timeouts and streams included.

#[cfg(feature = "blocking_line")]
pub mod blocking_line;
pub mod locked;
mod lossy_udp;

pub use lossy_udp::{Fate, Impair};

use crate::locked::Locked;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch};
use wire_weaver::prelude::*;
use wire_weaver::ww_version::{ApiHashPair, FullVersion, ImageFacts, WireVersion};
use wire_weaver::{
    BlockingEventOut, EventOut, EventWriter, MessageSink, WireWeaverAsyncApiBackend,
};
use wire_weaver_client::in_process::{self, TokioClock};
use ww_client_server::timed::{AtQueue, SharedTime};
use ww_device::arming::Arms;

/// Message buffers of the test device (`ww_device::Server` scratch, in-process link).
pub const MAX_MESSAGE_LEN: usize = 1024;

/// The resolver test clients connect with (`ClientConfig::resolver`): [Resolver::offline] over the workspace of the
/// test that runs, with a cache of this test process's own under the temp dir. It finds the snapshots a build there
/// sees, its own API crates included, never fetches and reads nothing of this machine's `~/.wire_weaver`; the
/// devices a test starts put their introspection data into its cache ([DeviceApi]).
///
/// # Panics
///
/// When the test binary runs outside Cargo and nextest from a current directory that no longer exists.
///
/// [Resolver::offline]: wire_weaver_client::snapshots::Resolver::offline
pub fn resolver() -> &'static wire_weaver_client::snapshots::Resolver {
    static RESOLVER: std::sync::LazyLock<wire_weaver_client::snapshots::Resolver> =
        std::sync::LazyLock::new(|| {
            let cache = std::env::temp_dir()
                .join("ww_tests_cache")
                .join(std::process::id().to_string());
            wire_weaver_client::snapshots::Resolver::offline(&test_workspace()).with_cache(&cache)
        });
    &RESOLVER
}

/// A directory of the workspace whose test runs: the `CARGO_MANIFEST_DIR` Cargo and nextest give a test binary when
/// they run it, else the current directory. Never this crate's own directory, which is inside WireWeaver's git
/// checkout for a workspace that takes tests_common by git: its `Cargo.lock` lists none of that workspace's crates.
pub fn test_workspace() -> std::path::PathBuf {
    match std::env::var_os("CARGO_MANIFEST_DIR") {
        Some(dir) => dir.into(),
        None => std::env::current_dir()
            .expect("a test runs from Cargo or from an existing current directory"),
    }
}

/// A test device's API identity and introspection data, from its generated `api_impl`: [api!] makes one.
#[derive(Clone, Copy)]
pub struct DeviceApi {
    /// The server's `api_impl::api_hash()`
    pub hash: ApiHashPair<'static>,
    /// The server's `api_impl::WW_SELF_BYTES`, there also when the device doesn't send them
    pub ww_self_bytes: &'static [u8],
}

/// The [DeviceApi] of a generated server: `tests_common::api!(server::api_impl)`.
#[macro_export]
macro_rules! api {
    ($api_impl:path) => {{
        use $api_impl as api_impl;
        $crate::DeviceApi {
            hash: api_impl::api_hash(),
            ww_self_bytes: &api_impl::WW_SELF_BYTES,
        }
    }};
}

impl DeviceApi {
    /// A device that reports `hash` instead, as one of another build would: nothing of it is in the test cache.
    pub fn reporting(hash: ApiHashPair<'static>) -> Self {
        DeviceApi {
            hash,
            ww_self_bytes: &[],
        }
    }

    /// Put the introspection data into [resolver]'s cache, as a client that downloaded it from the device would
    /// have: a test client then knows the API also of a device built with introspection off. Once per API in a
    /// process.
    pub fn seed(&self) {
        if self.ww_self_bytes.is_empty() {
            return;
        }
        // spirit-level: allow(static-interior-mutability) the resolver it seeds is process-wide, so is the memo of what went in
        static SEEDED: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
        let mut seeded = SEEDED.locked();
        let key = self.hash.no_docs.make_owned().hash;
        if seeded.contains(&key) {
            return;
        }
        wire_weaver_client::cache_introspection(
            resolver(),
            self.ww_self_bytes,
            &self.hash.make_owned(),
        )
        .expect("the device's introspection data goes into the test cache");
        seeded.push(key);
    }
}

/// Implemented by test servers generated with `use_async = false`, forwards to the generated `process_request_from`.
pub trait TestProcessEvents {
    /// `medium = ".."` given to `ww_codegen!`, `()` by default.
    type Medium: Copy + Send + 'static;

    fn process_request_from<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        bytes: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl BlockingEventOut,
        medium: Self::Medium,
    ) -> Result<&'a [u8], ShrinkWrapError>;
}

/// Implemented by test servers generated with `use_async = true`, forwards to the generated `process_request_from`.
pub trait TestProcessEventsAsync {
    /// `medium = ".."` given to `ww_codegen!`, `()` by default.
    type Medium: Copy + Send + 'static;

    fn process_request_from<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        bytes: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl EventOut,
        medium: Self::Medium,
    ) -> impl Future<Output = Result<&'a [u8], ShrinkWrapError>>;

    /// Called every millisecond between requests, `now_ms` since the device started: where a server with reliable
    /// streams calls its generated `poll_streams`.
    fn poll(&mut self, out: &mut impl EventOut, now_ms: u64) -> impl Future<Output = ()> {
        let _ = (out, now_ms);
        async {}
    }

    /// Told the connection of the link before each [poll](Self::poll), which happens only while the link is up: where a
    /// server forgets what clients of earlier connections left open. Nothing by default.
    fn connected(&mut self, connection: wire_weaver::ConnectionId) {
        _ = connection;
    }

    /// An event-driven device (SRV-25): what the device waits for before its next [poll](Self::poll), asked anew
    /// before every wait (its next-wake timer on a [FakeClock], its wake signal). `None`, the default: a poll every
    /// millisecond.
    fn wakeup(&mut self) -> Option<Wakeup> {
        None
    }

    /// The device's shared time: with one, its link runs timed requests (API-66) from a queue of
    /// [AT_SLOTS]. `None`, the default: it refuses them, as a device without a queue does.
    fn shared_clock(&self) -> Option<SharedClock> {
        None
    }

    /// The device's holds (SRV-118): with them, its link answers a program that takes one. `None`, the default: it
    /// refuses them, as a device without does.
    fn holds(&self) -> Option<&'static dyn ww_device::lifecycle::HoldTable> {
        None
    }

    /// The levels programs arm through the trait `Arming` (SRV-122), [ARM_PLACES] of them. `None`, the default: every
    /// arming is refused, as by a device without a table.
    fn arms(&self) -> Option<&'static Arms<ARM_PLACES>> {
        None
    }

    /// The server's levels, see `WireWeaverAsyncApiBackend::levels`. `None` by default.
    fn levels(&mut self) -> Option<&mut dyn wire_weaver::lifecycle::Levels> {
        None
    }

    /// A global trait path into a module the server serves in process (SRV-82): see
    /// `WireWeaverAsyncApiBackend::global_into_mount`. `None` by default.
    fn global_into_mount<'b>(
        &self,
        request: &[u8],
        buf: &'b mut [u8],
    ) -> Result<Option<&'b [u8]>, ShrinkWrapError> {
        _ = (request, buf);
        Ok(None)
    }
}

/// What an event-driven test device waits for before its next poll, see [TestProcessEventsAsync::wakeup].
pub type Wakeup = Pin<Box<dyn Future<Output = ()> + Send>>;

/// A test device's shared time, see [TestProcessEventsAsync::shared_clock].
pub type SharedClock = Arc<dyn Fn() -> SharedTime + Send + Sync>;

/// Places in the table of a test device whose levels programs arm, see [TestProcessEventsAsync::arms].
pub const ARM_PLACES: usize = 5;

/// Timed requests that can wait on a test device at once.
pub const AT_SLOTS: usize = 2;

/// A microsecond clock the test moves, with timers on it: the device's clock for observe tests.
#[derive(Clone)]
pub struct FakeClock(Arc<tokio::sync::watch::Sender<u64>>);

impl Default for FakeClock {
    fn default() -> Self {
        FakeClock(Arc::new(tokio::sync::watch::Sender::new(0)))
    }
}

impl FakeClock {
    pub fn now(&self) -> u64 {
        *self.0.borrow()
    }

    /// Moves the clock to `us` (never back), firing the timers that are due.
    pub fn set(&self, us: u64) {
        self.0.send_modify(|t| *t = (*t).max(us));
    }

    pub fn advance(&self, us: u64) {
        self.0.send_modify(|t| *t += us);
    }

    /// Resolves once the clock is at `at` or later.
    pub fn until(&self, at: u64) -> impl Future<Output = ()> + Send + 'static {
        let mut rx = self.0.subscribe();
        async move {
            _ = rx.wait_for(|t| *t >= at).await;
        }
    }
}

/// Two servers of one API, generated with different options, answering the same requests: `a` answers the host,
/// `b` is the reference, given every request too, and has to answer with the same bytes and send the same events.
/// `b`'s events go nowhere, each of its sends gets the result `a`'s send of the same event had (a full queue
/// fails both). With `a` a `no_alloc = false` server and `b` a `no_alloc` one (API-21), a test suite written for one
/// runs against the other and checks they are the same on the wire. Give each its own state (handlers of both run),
/// sharing only what a test sets to steer the handlers.
pub struct Twin<A, B> {
    pub a: A,
    pub b: B,
}

impl<A: TestProcessEvents, B: TestProcessEvents<Medium = A::Medium>> TestProcessEvents
    for Twin<A, B>
{
    type Medium = A::Medium;

    fn process_request_from<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        bytes: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl BlockingEventOut,
        medium: Self::Medium,
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let mut b_scratch = vec![0u8; scratch.len()];
        let mut a_out = Recorder { sent: vec![], out };
        let a_reply = self
            .a
            .process_request_from(origin, bytes, scratch, &mut a_out, medium);
        let mut b_out = Replay {
            sent: a_out.sent.clone().into_iter(),
            events: vec![],
        };
        let b_reply = self
            .b
            .process_request_from(origin, bytes, &mut b_scratch, &mut b_out, medium)
            .map(<[u8]>::to_vec);
        assert_eq!(
            a_reply.as_deref().map(<[u8]>::to_vec).map_err(|e| *e),
            b_reply,
            "replies to {bytes:02x?}"
        );
        let a_events: Vec<_> = a_out.sent.into_iter().map(|(event, _)| event).collect();
        assert_eq!(a_events, b_out.events, "events of {bytes:02x?}");
        a_reply
    }
}

/// An event sent through [Recorder], and what sending it gave.
type Sent = (Vec<u8>, Result<(), wire_weaver::SendError>);

/// Keeps the events sent through it, passed on to `out`, and what sending them gave.
struct Recorder<'o, O> {
    sent: Vec<Sent>,
    out: &'o mut O,
}

impl<O: BlockingEventOut> BlockingEventOut for Recorder<'_, O> {
    fn send_with_blocking<F>(&mut self, mut ser: F) -> Result<(), wire_weaver::SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let mut buf = vec![0u8; MAX_MESSAGE_LEN];
        let len = ser(&mut buf).map_err(wire_weaver::SendError::Serialize)?;
        let event = buf[..len].to_vec();
        let r = self.out.send_with_blocking(|scratch| {
            scratch
                .get_mut(..len)
                .ok_or(ShrinkWrapError::OutOfBoundsWriteRawSlice)?
                .copy_from_slice(&event);
            Ok(len)
        });
        self.sent.push((event, r));
        r
    }

    fn max_message_len(&self) -> usize {
        self.out.max_message_len()
    }

    fn is_gone(&self, connection: wire_weaver::ConnectionId) -> bool {
        self.out.is_gone(connection)
    }
}

/// Keeps the events sent through it, each send gives what the same send of the other server of a [Twin] gave.
struct Replay {
    sent: std::vec::IntoIter<Sent>,
    events: Vec<Vec<u8>>,
}

impl BlockingEventOut for Replay {
    fn send_with_blocking<F>(&mut self, mut ser: F) -> Result<(), wire_weaver::SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let mut buf = vec![0u8; MAX_MESSAGE_LEN];
        let len = ser(&mut buf).map_err(wire_weaver::SendError::Serialize)?;
        self.events.push(buf[..len].to_vec());
        // more events than the other server sent: the comparison of the events fails
        self.sent.next().map_or(Ok(()), |(_, r)| r)
    }
}

/// Decides whether a request is dropped (returns true) before the server sees it, see [TestDevice::filter_requests].
pub type RequestFilter = Box<dyn FnMut(&[u8]) -> bool + Send>;

/// Device running a test server, stopped when dropped.
pub struct TestDevice {
    path: String,
    /// Link setups (`LinkEvent::Up`) and losses (`Down`) the device saw
    links: Arc<(std::sync::atomic::AtomicU32, std::sync::atomic::AtomicU32)>,
    /// The simulated USB device's control, for [start_device_async_usb_sim]
    #[cfg(feature = "local_socket")]
    usb_sim: Option<wire_weaver_client::usb_sim::UsbSimControl>,
    drop_requests: Arc<AtomicBool>,
    filter: Filter,
    to_device: mpsc::UnboundedSender<Vec<u8>>,
    /// [TestDevice::slow_requests], µs
    slow: Arc<std::sync::atomic::AtomicU64>,
    /// [TestDevice::hold_requests]
    hold: watch::Sender<bool>,
    /// Whether a request waits for the end of the hold
    holding: watch::Receiver<bool>,
}

impl TestDevice {
    /// Path to connect to: `Client::config(|c| c.in_process_path(device.path()).resolver(tests_common::resolver()))`.
    pub fn path(&self) -> String {
        self.path.clone()
    }

    /// The simulated USB device's control ([start_device_async_usb_sim] only).
    #[cfg(feature = "local_socket")]
    pub fn usb_sim(&self) -> Option<&wire_weaver_client::usb_sim::UsbSimControl> {
        self.usb_sim.as_ref()
    }

    /// How many times the device's link came up (a host's link setup) and went down so far.
    pub fn link_events(&self) -> (u32, u32) {
        (
            self.links.0.load(Ordering::Relaxed),
            self.links.1.load(Ordering::Relaxed),
        )
    }

    /// Ignore all requests from now on, without replying, as if a device was stuck.
    pub fn drop_requests(&self, drop: bool) {
        self.drop_requests.store(drop, Ordering::Relaxed);
    }

    /// Look at every request before the server does, drop the ones `filter` returns true for, as a lossy medium
    /// would. Requests are serialized `ww_client_server::Request`s.
    pub fn filter_requests(&self, filter: impl FnMut(&[u8]) -> bool + Send + 'static) {
        *self.filter.locked() = Some(Box::new(filter));
    }

    /// Take this long over every request from now on (the device's loop waits, as a busy device's does), so that
    /// requests stay in flight on the host. `Duration::ZERO` back to normal.
    pub fn slow_requests(&self, by: std::time::Duration) {
        self.slow.store(by.as_micros() as u64, Ordering::Relaxed);
    }

    /// While on, the device's loop waits at the next request, so that it stays in flight on the host however long
    /// the test takes. Off answers it, and every request after it.
    pub fn hold_requests(&self, on: bool) {
        self.hold.send_replace(on);
    }

    /// Waits until a request is held ([Self::hold_requests]).
    pub async fn request_held(&self) {
        self.holding
            .clone()
            .wait_for(|holding| *holding)
            .await
            .expect("device is running");
    }

    /// Send a serialized `ww_client_server::Event` to the host, e.g., stream data from generated `stream_data_ser()`.
    pub fn send(&self, event: &[u8]) {
        self.to_device
            .send(event.to_vec())
            .expect("device is running");
    }
}

/// Start a device thread serving `server` under `path` (unique per test).
/// `version` is the API crate's `<TRAIT>_FULL_GID`, `wire` its `<TRAIT>_WIRE_VERSION`, `api` is the server's [api!].
pub fn start_device<S: TestProcessEvents<Medium = ()> + Send + 'static>(
    path: &str,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
) -> TestDevice {
    start_device_on(path, server, version, wire, api, ())
}

/// Same as [start_device], for servers generated with `medium = ".."`: `medium` is passed to every handler.
pub fn start_device_on<S: TestProcessEvents + Send + 'static>(
    path: &str,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
    medium: S::Medium,
) -> TestDevice {
    start(path, SyncServer(server), version, wire, api, medium)
}

/// Same as [start_device_usb], with the device asking for an accumulation window of `window` instead of the default
/// 1 ms: long enough, a test sees which messages waited for it (CLT-50). Over simulated USB, since a message medium
/// ([start_device]) writes every message at once and has no window to wait for.
pub fn start_device_usb_with_window<S: TestProcessEvents<Medium = ()> + Send + 'static>(
    path: &str,
    packet_size: usize,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
    window: std::time::Duration,
) -> TestDevice {
    start_with(
        path,
        Media::Usb(packet_size),
        SyncServer(server),
        version,
        wire,
        api,
        ImageFacts::default(),
        (),
        Some(window),
    )
}

/// Same as [start_device_async] with a message limit of its own instead of [MAX_MESSAGE_LEN], which stays the size of
/// the device's scratch buffers: replies longer than those need a `no_alloc = false` server (CLT-55).
pub fn start_device_async_with_limit<S: TestProcessEventsAsync<Medium = ()> + Send + 'static>(
    path: &str,
    max_message_len: usize,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
) -> TestDevice {
    start_on(
        path,
        Media::Messages(max_message_len),
        AsyncServer(server),
        version,
        wire,
        api,
        (),
    )
}

/// Same as [start_device], for servers generated with `use_async = true`.
pub fn start_device_async<S: TestProcessEventsAsync<Medium = ()> + Send + 'static>(
    path: &str,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
) -> TestDevice {
    start(path, AsyncServer(server), version, wire, api, ())
}

/// Same as [start_device], with a device saying `image_facts`.
pub fn start_device_with_facts<S: TestProcessEvents<Medium = ()> + Send + 'static>(
    path: &str,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
    image_facts: ImageFacts,
) -> TestDevice {
    start_with(
        path,
        Media::Messages(MAX_MESSAGE_LEN),
        SyncServer(server),
        version,
        wire,
        api,
        image_facts,
        (),
        None,
    )
}

/// Same as [start_device_async], `image_facts` being the server's generated `image_facts()`: the others say nothing,
/// as a device built before the facts existed does.
pub fn start_device_async_with_facts<S: TestProcessEventsAsync<Medium = ()> + Send + 'static>(
    path: &str,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
    image_facts: ImageFacts,
) -> TestDevice {
    start_with(
        path,
        Media::Messages(MAX_MESSAGE_LEN),
        AsyncServer(server),
        version,
        wire,
        api,
        image_facts,
        (),
        None,
    )
}

/// Sync or async server
trait Process {
    type Medium: Copy + Send + 'static;

    fn process<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_>,
        medium: Self::Medium,
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> impl Future<Output = Result<&'a [u8], ShrinkWrapError>>;

    fn poll(
        &mut self,
        out: &mut EventWriter<'_, impl MessageSink>,
        now_ms: u64,
    ) -> impl Future<Output = ()>;

    fn connected(&mut self, connection: wire_weaver::ConnectionId) {
        _ = connection;
    }

    fn wakeup(&mut self) -> Option<Wakeup>;

    fn shared_clock(&self) -> Option<SharedClock> {
        None
    }

    fn holds(&self) -> Option<&'static dyn ww_device::lifecycle::HoldTable> {
        None
    }

    fn arms(&self) -> Option<&'static Arms<ARM_PLACES>> {
        None
    }

    fn levels(&mut self) -> Option<&mut dyn wire_weaver::lifecycle::Levels> {
        None
    }

    fn global_into_mount<'b>(
        &self,
        request: &[u8],
        buf: &'b mut [u8],
    ) -> Result<Option<&'b [u8]>, ShrinkWrapError> {
        _ = (request, buf);
        Ok(None)
    }
}

struct SyncServer<S>(S);

impl<S: TestProcessEvents> Process for SyncServer<S> {
    type Medium = S::Medium;

    async fn process<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_>,
        medium: S::Medium,
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        // sync server: the same queue, its dispatcher isn't awaited
        self.0
            .process_request_from(origin, data, scratch, out, medium)
    }

    async fn poll(&mut self, _out: &mut EventWriter<'_, impl MessageSink>, _now_ms: u64) {}

    fn wakeup(&mut self) -> Option<Wakeup> {
        None
    }
}

struct AsyncServer<S>(S);

impl<S: TestProcessEventsAsync> Process for AsyncServer<S> {
    type Medium = S::Medium;

    async fn process<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_>,
        medium: S::Medium,
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.0
            .process_request_from(origin, data, scratch, out, medium)
            .await
    }

    async fn poll(&mut self, out: &mut EventWriter<'_, impl MessageSink>, now_ms: u64) {
        self.0.poll(out, now_ms).await
    }

    fn connected(&mut self, connection: wire_weaver::ConnectionId) {
        self.0.connected(connection);
    }

    fn wakeup(&mut self) -> Option<Wakeup> {
        self.0.wakeup()
    }

    fn shared_clock(&self) -> Option<SharedClock> {
        self.0.shared_clock()
    }

    fn holds(&self) -> Option<&'static dyn ww_device::lifecycle::HoldTable> {
        self.0.holds()
    }

    fn arms(&self) -> Option<&'static Arms<ARM_PLACES>> {
        self.0.arms()
    }

    fn levels(&mut self) -> Option<&mut dyn wire_weaver::lifecycle::Levels> {
        self.0.levels()
    }

    fn global_into_mount<'b>(
        &self,
        request: &[u8],
        buf: &'b mut [u8],
    ) -> Result<Option<&'b [u8]>, ShrinkWrapError> {
        self.0.global_into_mount(request, buf)
    }
}

/// Same as [start_device], over simulated USB (`in_process::usb_device`): messages are packed into packets of at most
/// `packet_size` bytes by the real framers on both ends, as over a USB bulk endpoint, so a link tap sees frames.
pub fn start_device_usb<S: TestProcessEvents<Medium = ()> + Send + 'static>(
    path: &str,
    packet_size: usize,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
) -> TestDevice {
    start_on(
        path,
        Media::Usb(packet_size),
        SyncServer(server),
        version,
        wire,
        api,
        (),
    )
}

/// Same as [start_device_async], over simulated USB like [start_device_usb].
pub fn start_device_async_usb<S: TestProcessEventsAsync<Medium = ()> + Send + 'static>(
    path: &str,
    packet_size: usize,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
) -> TestDevice {
    start_on(
        path,
        Media::Usb(packet_size),
        AsyncServer(server),
        version,
        wire,
        api,
        (),
    )
}

/// How the device is connected to the host.
#[derive(Clone)]
enum Media {
    /// Whole messages of at most this many bytes.
    Messages(usize),
    /// Simulated USB packets of at most this many bytes.
    Usb(usize),
    /// Whole messages on a local socket at this path, one client at a time (a hub in another process).
    #[cfg(feature = "local_socket")]
    LocalSocket(std::path::PathBuf),
    /// A simulated USB device with packets of at most this many bytes and the frame counter, on a local socket at
    /// this path (`wire_weaver_client::usb_sim`): hosts in other processes take turns holding it.
    #[cfg(feature = "local_socket")]
    UsbSim(std::path::PathBuf, usize),
    /// The simulated WebSocket (`in_process::ws_device`), served on the test's runtime and `LocalSet`.
    #[cfg(feature = "ws")]
    Ws,
    /// A real WebSocket on this TCP listener, served on the test's runtime and `LocalSet`.
    #[cfg(feature = "ws")]
    WsTcp(Arc<std::net::TcpListener>),
    /// The simulated UDP device (`in_process::udp_device`), served on the test's runtime and `LocalSet`, every
    /// datagram from the host going through the [Impair].
    Udp(Arc<Mutex<Impair>>),
}

/// Like [start_device_async], but over the simulated WebSocket (feature `ws`, `in_process::ws_device`): the device
/// runs as a task of the calling test's runtime, on its `LocalSet` (the `ww_device::ws` medium is not `Send`), so
/// tokio's paused clock drives both ends. Hosts reach it with `in_process_path(path)`. Dropping the [TestDevice]
/// stops it and unregisters the path, as a server that goes away; starting another under the same path brings it
/// back.
///
/// # Panics
///
/// Outside a `LocalSet`.
#[cfg(feature = "ws")]
pub fn start_device_async_ws<S: TestProcessEventsAsync<Medium = ()> + Send + 'static>(
    path: &str,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
) -> TestDevice {
    start_on(path, Media::Ws, AsyncServer(server), version, wire, api, ())
}

/// Like [start_device_async_ws], but over a real WebSocket on `listener` (TCP, non-blocking, bound by the test):
/// hosts reach it with `websocket_url("ws://ADDR/ww")`. Dropping the [TestDevice] closes the listener and the link,
/// as a server that goes away. Runs on real sockets: not for a paused clock.
///
/// # Panics
///
/// Outside a `LocalSet`, or when `listener` is not usable by tokio.
#[cfg(feature = "ws")]
pub fn start_device_async_ws_tcp<S: TestProcessEventsAsync<Medium = ()> + Send + 'static>(
    listener: std::net::TcpListener,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
) -> TestDevice {
    let path = format!(
        "ws tcp {}",
        listener.local_addr().expect("a bound listener")
    );
    let media = Media::WsTcp(Arc::new(listener));
    start_on(&path, media, AsyncServer(server), version, wire, api, ())
}

/// The connections of `listener` on tokio, with Nagle off as a device's.
#[cfg(feature = "ws")]
fn tcp_incoming(
    listener: &std::net::TcpListener,
) -> impl futures_util::Stream<Item = tokio_util::compat::Compat<tokio::net::TcpStream>> + Unpin + use<>
{
    use tokio_util::compat::TokioAsyncReadCompatExt;
    let listener = listener.try_clone().expect("a listener to serve");
    listener
        .set_nonblocking(true)
        .expect("a non-blocking listener");
    let listener = tokio::net::TcpListener::from_std(listener).expect("a listener tokio can use");
    Box::pin(futures_util::stream::unfold(
        listener,
        |listener| async move {
            let (stream, _) = listener.accept().await.ok()?;
            stream.set_nodelay(true).ok()?;
            Some((stream.compat(), listener))
        },
    ))
}

/// Like [start_device_async], but over simulated UDP (`in_process::udp_device`, `ww_device::udp`, `ww_link`'s UDP
/// framing), with every datagram from the host going through `impair`: delivered, dropped or held back behind later
/// ones. The device runs as a task of the calling test's runtime, on its `LocalSet` (the `ww_device::udp` medium is
/// not `Send`), so tokio's paused clock drives both ends. Hosts reach it with `in_process_path(path)`; every connect
/// is a new host address.
///
/// # Panics
///
/// Outside a `LocalSet`.
pub fn start_device_async_udp<S: TestProcessEventsAsync<Medium = ()> + Send + 'static>(
    path: &str,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
    impair: Impair,
) -> TestDevice {
    let media = Media::Udp(Arc::new(Mutex::new(impair)));
    start_on(path, media, AsyncServer(server), version, wire, api, ())
}

/// Like [start_device_async], but a simulated USB device on a local socket at `socket` (feature `local_socket`,
/// `wire_weaver_client::usb_sim`, `ww_link::UsbSeqFraming`, packets of `packet` bytes): programs in other processes
/// reach it as `usbsim:<socket>`, one holding it at a time, and it outlives them, as a real USB device does.
#[cfg(feature = "local_socket")]
pub fn start_device_async_usb_sim<S: TestProcessEventsAsync<Medium = ()> + Send + 'static>(
    socket: &std::path::Path,
    packet: usize,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
) -> TestDevice {
    start_on(
        &socket.display().to_string(),
        Media::UsbSim(socket.to_path_buf(), packet),
        AsyncServer(server),
        version,
        wire,
        api,
        (),
    )
}

/// Like [start_device_async], but served on a local socket at `socket` (feature `local_socket`), one client at a
/// time: a hub in another process opens it as `ipc:<socket>` and the device outlives the hub.
#[cfg(feature = "local_socket")]
pub fn start_device_async_ipc<S: TestProcessEventsAsync<Medium = ()> + Send + 'static>(
    socket: &std::path::Path,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
) -> TestDevice {
    start_on(
        &socket.display().to_string(),
        Media::LocalSocket(socket.to_path_buf()),
        AsyncServer(server),
        version,
        wire,
        api,
        (),
    )
}

/// Largest simulated USB packet [start_device_usb] supports.
const MAX_USB_PACKET: usize = 512;

fn start<S: Process + Send + 'static>(
    path: &str,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
    medium: S::Medium,
) -> TestDevice {
    start_on(
        path,
        Media::Messages(MAX_MESSAGE_LEN),
        server,
        version,
        wire,
        api,
        medium,
    )
}

fn start_on<S: Process + Send + 'static>(
    path: &str,
    media: Media,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
    medium: S::Medium,
) -> TestDevice {
    start_with(
        path,
        media,
        server,
        version,
        wire,
        api,
        ImageFacts::default(),
        medium,
        None,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "the arguments are independent inputs, a parameter struct would only rename them"
)]
fn start_with<S: Process + Send + 'static>(
    path: &str,
    media: Media,
    server: S,
    version: FullVersion<'static>,
    wire: WireVersion,
    api: DeviceApi,
    image_facts: ImageFacts,
    medium: S::Medium,
    accumulation_time: Option<std::time::Duration>,
) -> TestDevice {
    // a device returning an error outside a method's #[errors(..)] fails the test (API-32)
    wire_weaver_client::set_strict_error_lists(true);
    api.seed();
    let drop_requests = Arc::new(AtomicBool::new(false));
    let links: Arc<(std::sync::atomic::AtomicU32, std::sync::atomic::AtomicU32)> = Arc::default();
    let links_out = links.clone();
    #[cfg(feature = "local_socket")]
    let mut usb_sim = None;
    let filter = Filter::default();
    let (to_device, from_test) = mpsc::unbounded_channel::<Vec<u8>>();
    let slow = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (hold, held_until) = watch::channel(false);
    let (holding_tx, holding) = watch::channel(false);
    let backend = TestBackend {
        server,
        slow: slow.clone(),
        hold: held_until,
        holding: holding_tx,
        drop_requests: drop_requests.clone(),
        filter: filter.clone(),
        version,
    };
    let mut config = ww_device::LinkConfig::new(
        version,
        wire,
        api.hash,
        image_facts,
        ww_client_server::COMPACT_VERSION,
    );
    if let Some(t) = accumulation_time {
        config.accumulation_time = t;
    }
    match media {
        Media::Messages(max_message_len) => {
            let (tx, rx) = in_process::device(path, max_message_len);
            std::thread::spawn(move || {
                block_on(serve(config, tx, rx, backend, medium, from_test, links));
            });
        }
        Media::Usb(packet) => {
            assert!(packet <= MAX_USB_PACKET, "packets up to {MAX_USB_PACKET} B");
            let (sink, source) = in_process::usb_device(path, packet);
            std::thread::spawn(move || {
                block_on(async move {
                    let mut tx_frame = [0u8; MAX_USB_PACKET];
                    let mut rx_buf = ww_device::RxBuffer::<MAX_USB_PACKET, MAX_MESSAGE_LEN>::new();
                    let tx = ww_device::FramedTx::new(sink, &mut tx_frame[..packet]);
                    let rx = ww_device::FramedRx::new(source, rx_buf.assembly_buf(packet));
                    serve(config, tx, rx, backend, medium, from_test, links).await
                })
            });
        }
        #[cfg(feature = "local_socket")]
        Media::LocalSocket(socket) => {
            let (ready_tx, ready) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                block_on(async move {
                    // the listener belongs to this thread's runtime
                    let listener = ww_local_socket::listen(&socket, true)
                        .expect("listen on the device socket");
                    let _ = ready_tx.send(());
                    let (tx, rx) = wire_weaver_client::local_socket::device::device_medium(
                        listener,
                        "test device",
                        MAX_MESSAGE_LEN,
                    );
                    serve(config, tx, rx, backend, medium, from_test, links).await
                })
            });
            ready.recv().expect("the device listens");
        }
        #[cfg(feature = "local_socket")]
        Media::UsbSim(socket, packet) => {
            assert!(packet <= MAX_USB_PACKET, "packets up to {MAX_USB_PACKET} B");
            let (ready_tx, ready) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                block_on(async move {
                    let listener = ww_local_socket::listen(&socket, true)
                        .expect("listen on the device socket");
                    let (sink, source) = wire_weaver_client::usb_sim::device_framed::<
                        ww_device::ww_link::UsbSeqFraming,
                    >(listener, packet);
                    let _ = ready_tx.send(source.control());
                    let mut tx_frame = [0u8; MAX_USB_PACKET];
                    let mut rx_buf = ww_device::RxBuffer::<MAX_USB_PACKET, MAX_MESSAGE_LEN>::new();
                    let tx = ww_device::FramedTx::new(sink, &mut tx_frame[..packet]);
                    let rx = ww_device::FramedRx::new(source, rx_buf.assembly_buf(packet));
                    serve(config, tx, rx, backend, medium, from_test, links).await
                })
            });
            usb_sim = Some(ready.recv().expect("the device listens"));
        }
        #[cfg(feature = "ws")]
        media @ (Media::Ws | Media::WsTcp(_)) => {
            use futures_util::{StreamExt, future::Either};
            use ww_device::ws::{IoSocket, WS_OVERHEAD, WsConnection, WsRx, WsTx};
            // registered or listening now: a host connecting right after this returns finds it
            let incoming = match media {
                Media::WsTcp(listener) => Either::Right(tcp_incoming(&listener).map(Either::Right)),
                _ => Either::Left(in_process::ws_device(path).map(Either::Left)),
            };
            tokio::task::spawn_local(async move {
                let conn = WsConnection::new(IoSocket::new(incoming));
                let mut tx_buf = vec![0u8; MAX_MESSAGE_LEN + WS_OVERHEAD];
                let mut rx_buf = vec![0u8; MAX_MESSAGE_LEN + WS_OVERHEAD];
                let tx = WsTx::new(&conn, &mut tx_buf);
                let rx = WsRx::new(&conn, &mut rx_buf);
                serve(config, tx, rx, backend, medium, from_test, links).await
            });
        }
        Media::Udp(impair) => {
            use ww_device::udp::{SocketSink, SocketSource};
            const DATAGRAM: usize = ww_device::ww_link::UDP_MAX_DATAGRAM_LEN;
            // registered now: a host connecting right after this returns finds it
            let port = in_process::udp_device(path);
            tokio::task::spawn_local(async move {
                let socket = lossy_udp::LossyPort::new(port, impair);
                let mut tx_frame = vec![0u8; DATAGRAM];
                let mut rx_buf = Box::new(ww_device::RxBuffer::<DATAGRAM, MAX_MESSAGE_LEN>::new());
                let tx = ww_device::FramedTx::new(SocketSink::new(&socket), &mut tx_frame);
                let rx = ww_device::FramedRx::new(
                    SocketSource::new(&socket),
                    rx_buf.assembly_buf(DATAGRAM),
                );
                serve(config, tx, rx, backend, medium, from_test, links).await
            });
        }
    }
    TestDevice {
        #[cfg(feature = "local_socket")]
        usb_sim,
        path: path.to_string(),
        links: links_out,
        slow,
        hold,
        holding,
        drop_requests,
        filter,
        to_device,
    }
}

fn block_on(f: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

/// The device's event loop, until the [TestDevice] is dropped.
async fn serve<S: Process, Rx: ww_device::MessageRx<Key: ww_device::SessionKey>>(
    config: ww_device::LinkConfig<'static>,
    tx: impl ww_device::MessageTx<Key = Rx::Key>,
    rx: Rx,
    backend: TestBackend<S>,
    medium: S::Medium,
    from_test: mpsc::UnboundedReceiver<Vec<u8>>,
    links: Links,
) {
    let rx = FilteredRx {
        rx,
        filter: backend.filter.clone(),
        passed: false,
    };
    let mut scratch = [0u8; MAX_MESSAGE_LEN];
    let mut event_scratch = [0u8; MAX_MESSAGE_LEN];
    let server = ww_device::Server::new(
        config,
        tx,
        rx,
        TokioClock::new(),
        &mut scratch,
        &mut event_scratch,
    )
    .with_medium(medium);
    if let Some(arms) = backend.server.arms() {
        return run(server.with_arming(arms), backend, from_test, links).await;
    }
    match (backend.server.shared_clock(), backend.server.holds()) {
        (None, Some(holds)) => {
            run(server.with_lifecycle(holds), backend, from_test, links).await;
        }
        (Some(shared), Some(holds)) => {
            let mut queue = AtQueue::<AT_SLOTS>::new();
            let server = server.with_timed(&mut queue, || shared());
            run(server.with_lifecycle(holds), backend, from_test, links).await;
        }
        (Some(shared), None) => {
            let mut queue = AtQueue::<AT_SLOTS>::new();
            let server = server.with_timed(&mut queue, || shared());
            run(server, backend, from_test, links).await;
        }
        (None, None) => run(server, backend, from_test, links).await,
    }
}

/// Links that went up and down.
type Links = Arc<(std::sync::atomic::AtomicU32, std::sync::atomic::AtomicU32)>;

async fn run<
    S: Process,
    Rx: ww_device::MessageRx<Key: ww_device::SessionKey>,
    Q: ww_device::timed::TimedRequests,
>(
    mut server: ww_device::Server<
        '_,
        impl ww_device::MessageTx<Key = Rx::Key>,
        Rx,
        TokioClock,
        S::Medium,
        1,
        Q,
    >,
    mut backend: TestBackend<S>,
    mut from_test: mpsc::UnboundedReceiver<Vec<u8>>,
    links: Links,
) {
    // tokio's clock: a device on a test's paused runtime polls on it
    let started = tokio::time::Instant::now();
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(1));
    loop {
        // an event-driven device sleeps until its own wakeup, the others poll every millisecond
        let wakeup = backend.server.wakeup();
        let due = async {
            match wakeup {
                Some(wakeup) => wakeup.await,
                None => {
                    tick.tick().await;
                }
            }
        };
        tokio::select! {
            ready = server.wait() => {
                match server.handle(ready, &mut backend).await.map(|e| e.event) {
                    Some(ww_device::LinkEvent::Up) => _ = links.0.fetch_add(1, Ordering::Relaxed),
                    Some(ww_device::LinkEvent::Down(_)) => _ = links.1.fetch_add(1, Ordering::Relaxed),
                    None => {}
                }
            }
            _ = due => {
                if server.is_up() {
                    let now_ms = started.elapsed().as_millis() as u64;
                    backend.server.connected(server.link().connection(0));
                    backend.server.poll(&mut server.sink(), now_ms).await;
                }
            }
            event = from_test.recv() => match event {
                Some(event) => server.send(&event).await.expect("send event to host"),
                None => break, // TestDevice dropped
            }
        }
    }
}

/// What [TestDevice::filter_requests] set.
type Filter = Arc<Mutex<Option<RequestFilter>>>;

/// The device's receive side behind the test's filter: in front of the server, which answers some requests (a hold)
/// without asking the backend.
struct FilteredRx<Rx> {
    rx: Rx,
    filter: Filter,
    /// The filter let the current message through: it can be waited for again before it is consumed
    passed: bool,
}

impl<Rx: ww_device::MessageRx> ww_device::MessageRx for FilteredRx<Rx> {
    type Error = Rx::Error;
    type Key = Rx::Key;

    async fn wait_message(&mut self) -> Result<(), Self::Error> {
        loop {
            self.rx.wait_message().await?;
            let dropped = !self.passed
                && self.rx.message().is_some_and(|(_, kind, request)| {
                    kind == ww_device::ww_link::Kind::Data0 as u8
                        && self.filter.locked().as_mut().is_some_and(|f| f(request))
                });
            if !dropped {
                self.passed = true;
                return Ok(());
            }
            self.rx.consume();
        }
    }

    fn message(&self) -> Option<(Self::Key, u8, &[u8])> {
        self.rx.message()
    }

    fn addressed(&self) -> ww_device::Addressed {
        self.rx.addressed()
    }

    fn consume(&mut self) {
        self.passed = false;
        self.rx.consume();
    }

    async fn wait_connected(&mut self) {
        self.rx.wait_connected().await;
    }

    fn reset(&mut self) {
        self.passed = false;
        self.rx.reset();
    }

    fn max_message_len(&self) -> usize {
        self.rx.max_message_len()
    }
}

struct TestBackend<S> {
    server: S,
    slow: Arc<std::sync::atomic::AtomicU64>,
    hold: watch::Receiver<bool>,
    holding: watch::Sender<bool>,
    drop_requests: Arc<AtomicBool>,
    /// For the receive side, see [FilteredRx]
    filter: Filter,
    version: FullVersion<'static>,
}

impl<S: Process> WireWeaverAsyncApiBackend for TestBackend<S> {
    type Medium = S::Medium;
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        medium: S::Medium,
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        if self.drop_requests.load(Ordering::Relaxed) {
            return Ok(&[]);
        }
        if *self.hold.borrow() {
            self.holding.send_replace(true);
            // an error: the test dropped the device
            _ = self.hold.wait_for(|hold| !*hold).await;
            self.holding.send_replace(false);
        }
        let slow = self.slow.load(Ordering::Relaxed);
        if slow > 0 {
            tokio::time::sleep(std::time::Duration::from_micros(slow)).await;
        }
        self.server
            .process(origin, out, medium, data, scratch)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        self.version
    }

    fn global_into_mount<'b>(
        &self,
        request: &[u8],
        buf: &'b mut [u8],
    ) -> Result<Option<&'b [u8]>, ShrinkWrapError> {
        self.server.global_into_mount(request, buf)
    }

    fn levels(&mut self) -> Option<&mut dyn wire_weaver::lifecycle::Levels> {
        self.server.levels()
    }
}

/// Poll a promise from synchronous code until it is done or failed, panics after 5 s. Panics too when the promise
/// lost its call: its future panicked on the runtime (a strict error list does), the panic is printed above.
pub fn wait_promise<T, E>(promise: &mut wire_weaver_client::Promise<T, E>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while promise.is_waiting() {
        assert!(
            std::time::Instant::now() < deadline,
            "promise is still pending"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(
        !matches!(
            promise.peek_error(),
            Some(wire_weaver_client::Failure::Lost)
        ),
        "promise {} lost its call",
        promise.name()
    );
}
