use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Result, bail};
use semver::VersionReq;
use strum::EnumDiscriminants;
use wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned;
use ww_self::ApiBundleOwned;
use ww_self::inline::FromCache;
use ww_si::Millis;
use ww_snapshots::Resolver;
use ww_usb_id::{UsbId, UsbPath};
use ww_version::{ApiHashPairOwned, FullVersionOwned, VersionOwned, WireVersion};

use crate::client::introspect::{ApiOf, inline_known_of};
use crate::client_meta::ClientMetaSetting;
use crate::hub::{HubMode, OpenCounter};
use crate::learned;
use crate::{ClientMeta, DetailRenderer, DeviceInfo, SeqTy};

/// [ClientConfig::hub_reconnect] by default: a connection through the hub gives up after this long without a link.
pub const DEFAULT_HUB_GIVE_UP: Duration = Duration::from_secs(60);

/// Smallest [ClientConfig::max_message_len]: link setup and short replies must fit.
const MIN_MAX_MESSAGE_LEN: usize = 128;

/// Configuration of device enumeration, selection and connection.
/// Flexible filters allow for many different scenarios:
/// - Specific device selection
///     - USB by VID:PID or port chain
///     - Network by IP:PORT
///     - CAN by specifying network name or providing USB or Network filters for bridges
/// - Selection based on:
///     - Manufacturer and/or serial strings
///     - Custom user label (nickname)
///     - Whether device implements certain API protocol
/// - Selection from multiple options:
///     - Priority system, e.g., "ipc>usb>ws"
///     - "Adding" option ('Usb', 'WebSocket', 'Udp', etc.)
///     - "Removing" option ('NoUsb', 'NoWebSocket', 'NoUdp', etc.)
/// - Builder pattern that plays nicely with specific device crates
#[derive(Clone, Debug, Default)]
pub struct ClientConfig {
    pieces: Vec<ConfigPiece>,
    priority: String,
    cmd_queue_size: Option<usize>,
    introspect_client: Option<(Vec<u8>, ApiHashPairOwned)>,
    /// [ClientConfig::detail_renderer]
    detail_renderer: Option<DetailRenderer>,
    default_timeout: Option<Duration>,
    default_priority: Option<wire_weaver::Priority>,
    client_version: Option<Box<ClientApi>>,
    /// [ClientConfig::speaks] after the first line
    other_lines: Vec<ClientLine>,
    max_seq: Option<SeqTy>,
    max_message_len: Option<usize>,
    traits_only: bool,
    /// [ClientConfig::resolver]; None: [Resolver::global]
    resolver: Option<&'static Resolver>,
    stream_queue_bytes: Option<usize>,
    no_stream_compression: bool,
    link_setup_timeout: Option<Duration>,
    /// [ClientConfig::peer_timeout]; None: the default, `Some(None)`: no limit
    peer_timeout: Option<Option<Duration>>,
    tap: Option<crate::tap::TapSource>,
    client_meta: ClientMetaSetting,
    hub_mode: Option<HubMode>,
    hub_opens: Option<OpenCounter>,
    holder_mode: Option<crate::holders::Mode>,
    /// [ClientConfig::hub_reconnect]; None: the default
    hub_reconnect: Option<Option<Duration>>,
    /// [ClientConfig::keep_trying]; None: the default
    keep_trying: Option<crate::KeepTrying>,
    /// [ClientConfig::clock_sync]; None: [crate::clock_sync::ENV], else on
    #[cfg(feature = "clock_sync")]
    clock_sync: Option<bool>,
    /// [ClientConfig::clock_sync_options]
    #[cfg(feature = "clock_sync")]
    clock_sync_options: Option<Box<crate::clock_sync::Options>>,
    /// [ClientConfig::allow_handover]; None: by the client's kind
    allow_handover: Option<bool>,
    /// [ClientConfig::ipc_exclusive]
    ipc_exclusive: bool,
}

/// The user API a host's client speaks, sent in link setup ([ClientConfig::client_version]): the crate the client was
/// generated from, for display and to tell APIs apart, and the wire version both sides decide on (EVO-25).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientApi {
    /// Crate name and version, an empty crate id for a dynamic client.
    pub version: FullVersionOwned,
    /// Wire version of the API root, `None` for a dynamic client.
    pub wire: Option<WireVersion>,
    /// Other wire lines of the same API crate this host speaks too, each with the crate version its client was
    /// generated from ([ClientConfig::speaks], EVO-28). Link setup accepts a device on any of them.
    pub other_lines: Vec<(VersionOwned, WireVersion)>,
}

impl ClientApi {
    /// A generated client of `version`'s crate at wire `wire`.
    pub fn generated(version: FullVersionOwned, wire: WireVersion) -> Self {
        ClientApi {
            version,
            wire: Some(wire),
            other_lines: Vec::new(),
        }
    }

    /// A client without generated code, working with any API through the device's introspection data.
    pub fn dynamic() -> Self {
        ClientApi {
            version: FullVersionOwned::new("".into(), VersionOwned::new(0, 1, 0)),
            wire: None,
            other_lines: Vec::new(),
        }
    }

    /// Every wire line this host speaks, the first one first.
    pub fn wires(&self) -> impl Iterator<Item = WireVersion> + '_ {
        self.wire
            .into_iter()
            .chain(self.other_lines.iter().map(|(_, w)| *w))
    }

    /// The client of the line a device of `crate_id` at `device_wire` talks on, as sent in its link setup: this one,
    /// or one of [ClientApi::other_lines]. `None`: the device runs another API, or is on a line this host doesn't
    /// speak. A dynamic client talks to every device.
    pub fn for_device(
        &self,
        crate_id: &str,
        device_wire: Option<WireVersion>,
    ) -> Option<ClientApi> {
        if self.talks_to_any() {
            return Some(ClientApi {
                other_lines: Vec::new(),
                ..self.clone()
            });
        }
        if self.version.crate_id != crate_id {
            return None;
        }
        let device_wire = device_wire?;
        let lines = core::iter::once((&self.version.version, self.wire?))
            .chain(self.other_lines.iter().map(|(v, w)| (v, *w)));
        lines
            .into_iter()
            .find(|(_, w)| w.same_line(&device_wire))
            .map(|(version, wire)| {
                ClientApi::generated(
                    FullVersionOwned::new(self.version.crate_id.clone(), version.clone()),
                    wire,
                )
            })
    }

    /// Whether a device reporting the API crate `crate_id` is one of this client's, whatever its version. A dynamic
    /// client takes every device.
    pub(crate) fn is_api(&self, crate_id: &str) -> bool {
        self.talks_to_any() || self.version.crate_id == crate_id
    }

    fn talks_to_any(&self) -> bool {
        self.is_dynamic() || self.wire.is_none()
    }

    /// No generated client: link setup checks nothing.
    pub fn is_dynamic(&self) -> bool {
        self.version.crate_id.is_empty()
    }
}

/// A device that reports no API id may run the client's: link setup finds out.
fn runs_client_api(client: Option<&ClientApi>, device: &DeviceInfo) -> bool {
    match (client, &device.api) {
        (Some(client), Some(api)) => client.is_api(&api.gid),
        _ => true,
    }
}

/// [ClientConfig::allow_handover] when not set: programs that hold a device for a short while hand it over.
fn handover_by_default(kind: crate::ClientKind) -> bool {
    matches!(
        kind,
        crate::ClientKind::Cli | crate::ClientKind::Notebook | crate::ClientKind::Test
    )
}

#[derive(Clone)]
pub(crate) struct ValidatedConfig {
    pub(crate) pieces: Vec<ConfigPiece>,
    #[allow(dead_code, reason = "connection priority is not implemented yet")]
    priority: Vec<InterfaceKind>,
    pub(crate) cmd_queue_size: usize,
    pub(crate) default_timeout: Duration,
    /// [ClientConfig::default_priority]
    pub(crate) default_priority: wire_weaver::Priority,
    pub(crate) client_version: Box<ClientApi>,
    pub(crate) max_seq: SeqTy,
    /// [ClientConfig::max_message_len]
    pub(crate) max_message_len: usize,
    pub(crate) stream_queue_bytes: usize,
    /// [ClientConfig::stream_compression]
    pub(crate) stream_compression: bool,
    /// Milliseconds, saturating, see [ClientConfig::link_setup_timeout]
    pub(crate) link_setup_timeout_ms: Option<std::num::NonZeroU32>,
    /// [ClientConfig::peer_timeout], saturating
    pub(crate) peer_timeout: Option<Millis<u32>>,
    pub(crate) introspect_client: Option<ClientBundle>,
    /// [ClientConfig::speaks]: the introspection data of the lines after the first one
    pub(crate) other_introspect: Vec<(WireVersion, ClientBundle)>,
    pub(crate) traits_only: bool,
    /// [ClientConfig::resolver], else [Resolver::global]
    pub(crate) resolver: &'static Resolver,
    /// Global trait paths resolved from the device's introspection data (SRV-53): one per validated config, so a
    /// reconnect (same API) keeps what was resolved.
    pub(crate) global_paths: std::sync::Arc<crate::global_paths::GlobalPaths>,
    /// Renderers of typed common-error details by API path (API-80): one per validated config, filled by the
    /// Commander and its mount views, read by the event loop.
    pub(crate) detail_renderers: Arc<crate::detail::DetailRenderers>,
    /// The holds of the connection (SRV-118): one per validated config, the event loop asks it before it sends what
    /// waited.
    pub(crate) holds: crate::client::hold::state::HoldRegistry,
    /// The ww hub the link goes through, for the mount views (SRV-129)
    pub(crate) through_hub: crate::client::mount_tags::ThroughHub,
    /// [ClientConfig::tap], None: no tap
    pub(crate) tap: Option<crate::tap::TapSource>,
    /// [ClientConfig::client_meta], resolved; None for [ClientConfig::no_client_meta]
    pub(crate) client_meta: Option<Box<ww_link::ClientMetaOwned>>,
    /// [ClientConfig::hub], else [crate::hub::MODE_ENV], else auto
    #[cfg_attr(
        not(feature = "hub"),
        allow(dead_code, reason = "only used with the `hub` feature")
    )]
    pub(crate) hub_mode: HubMode,
    /// [ClientConfig::hub_opens], else [crate::hub::OPENS_ENV], else 3 in 60 s
    #[cfg_attr(
        not(feature = "hub"),
        allow(dead_code, reason = "only used with the `hub` feature")
    )]
    pub(crate) hub_opens: OpenCounter,
    /// [ClientConfig::holder_mode]
    pub(crate) holder_mode: crate::holders::Mode,
    /// [ClientConfig::hub_reconnect]: give up after this long without a link, None: don't reconnect
    pub(crate) hub_reconnect: Option<Duration>,
    /// [ClientConfig::keep_trying]
    pub(crate) keep_trying: crate::KeepTrying,
    /// Made by `connect_keep_trying()` (CLT-75): every link that goes is connected again, its streams wait for it
    pub(crate) keeps_trying: bool,
    /// [ClientConfig::clock_sync]: the connection steers the device's clock, with these options
    #[cfg(feature = "clock_sync")]
    pub(crate) clock_sync: Option<crate::clock_sync::Options>,
    /// [ClientConfig::allow_handover], resolved by the client's kind when not set
    pub(crate) allow_handover: bool,
    /// [ClientConfig::ipc_exclusive]
    #[cfg_attr(
        not(feature = "local_socket"),
        allow(dead_code, reason = "only used with the `local_socket` feature")
    )]
    pub(crate) ipc_exclusive: bool,
}

/// One wire line of a user API a generated client speaks: what it sends in link setup, and its own introspection data
/// (EVO-28). Every generated client has `Client::client_line()`; a host with clients of several lines of one API
/// passes each to [ClientConfig::speaks] and picks its client by the line the device is on.
#[derive(Clone, Debug)]
pub struct ClientLine {
    /// Crate name and version the client was generated from.
    pub version: FullVersionOwned,
    /// Wire version of its API root.
    pub wire: WireVersion,
    /// Its introspection data, as `introspect_client` takes it.
    pub ww_self_bytes: &'static [u8],
    pub api_hash: ApiHashPairOwned,
    /// Renderer of its API's typed common-error details (API-80), as [ClientConfig::detail_renderer] takes it.
    pub detail: Option<DetailRenderer>,
}

#[derive(Clone, Debug)]
pub struct IntrospectBundle {
    /// Full API, with traits and types left out of the introspection data (known from snapshots) put back.
    pub api_bundle: Arc<ApiBundleOwned>,
    pub api_hash: ApiHashPairOwned,
    /// Introspection data as sent by a device (or embedded into a client), before traits and types left out of it
    /// were put back.
    pub sent_api_bundle: Arc<ApiBundleOwned>,
    /// Size of the introspection data as sent by a device.
    pub sent_size: usize,
    /// The definitions put back that the host's snapshots have in another revision.
    pub(crate) from_cache: Arc<[FromCache]>,
    /// Renderer of the API's typed common-error details (API-80), a generated client's.
    pub(crate) detail: Option<DetailRenderer>,
    /// What a fresh put-back leaves for a learned record ([crate::learned]), until it is written.
    pub(crate) fresh: Option<Arc<learned::Fresh>>,
}

impl IntrospectBundle {
    /// A generated client's own introspection data: as a device sends it, with known traits and types left out. A
    /// learned record of it ([crate::learned]) is used when the cache has one, and written when it hasn't.
    pub(crate) fn from_client(
        ww_self_bytes: &[u8],
        api_hash: ApiHashPairOwned,
        detail: Option<DetailRenderer>,
        resolver: &Resolver,
    ) -> Result<Self> {
        if let Some(hit) = learned::load(resolver, &api_hash, learned::Whose::Client) {
            return Ok(IntrospectBundle {
                detail,
                ..hit.bundle
            });
        }
        let ww_self_bytes = ww_self::compressed::bundle_bytes(ww_self_bytes)?;
        let sent_api_bundle = ApiBundleOwned::from_ww_bytes_owned(&ww_self_bytes)?;
        let mut bundle = IntrospectBundle::put_back(
            sent_api_bundle,
            api_hash,
            ww_self_bytes.len(),
            resolver,
            ApiOf::Client,
            true,
        )?;
        learned::store(resolver, &mut bundle, learned::Whose::Client, None);
        Ok(IntrospectBundle { detail, ..bundle })
    }

    /// Put back traits and types that `sent_api_bundle` left out, because `resolver` knows them from snapshots, and
    /// instantiate generic types; fails for malformed introspection data. `whose`: which side's API it is.
    pub(crate) fn from_sent(
        sent_api_bundle: ApiBundleOwned,
        api_hash: ApiHashPairOwned,
        sent_size: usize,
        resolver: &Resolver,
        whose: ApiOf<'_>,
    ) -> Result<Self> {
        Self::put_back(sent_api_bundle, api_hash, sent_size, resolver, whose, false)
    }

    /// [Self::from_sent] that leaves what [crate::learned::store] keeps in [Self::fresh].
    pub(crate) fn from_sent_to_keep(
        sent_api_bundle: ApiBundleOwned,
        api_hash: ApiHashPairOwned,
        sent_size: usize,
        resolver: &Resolver,
        whose: ApiOf<'_>,
    ) -> Result<Self> {
        Self::put_back(sent_api_bundle, api_hash, sent_size, resolver, whose, true)
    }

    fn put_back(
        sent_api_bundle: ApiBundleOwned,
        api_hash: ApiHashPairOwned,
        sent_size: usize,
        resolver: &Resolver,
        whose: ApiOf<'_>,
        keep: bool,
    ) -> Result<Self> {
        let mut api_bundle = sent_api_bundle.clone();
        let put_back = inline_known_of(&mut api_bundle, resolver, whose, keep)?;
        Ok(IntrospectBundle {
            api_bundle: Arc::new(api_bundle),
            api_hash,
            sent_api_bundle: Arc::new(sent_api_bundle),
            sent_size,
            from_cache: put_back.from_cache.into(),
            detail: None,
            fresh: put_back.fresh.map(Arc::new),
        })
    }
}

/// WebSocket URLs looked up again at each connect attempt, see [ClientConfig::websocket_urls_from].
#[derive(Clone)]
pub struct UrlSource {
    what: Arc<str>,
    urls: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
}

impl UrlSource {
    /// A source that calls `urls` at each attempt; `what` names it in logs and errors (`the LAN: Living room TV`).
    pub fn new(
        what: impl Into<Arc<str>>,
        urls: impl Fn() -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            what: what.into(),
            urls: Arc::new(urls),
        }
    }

    /// The URLs as of now.
    pub fn urls(&self) -> Vec<String> {
        (self.urls)()
    }
}

impl std::fmt::Debug for UrlSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.what)
    }
}

/// Two sources are equal when they are clones of one.
impl PartialEq for UrlSource {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.what, &other.what)
    }
}

impl Eq for UrlSource {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InterfaceKind {
    Usb,
    WebSocket,
    Udp,
    Uart,
    Ipc,
    InProcess,
    Rtt,
    ByteStream,
    Can,
    // I2c,
}

#[derive(Clone, Debug, PartialEq, Eq, EnumDiscriminants)]
pub(crate) enum ConfigPiece {
    /// Connect to a USB device with the specified VID:PID
    UsbId(UsbId),
    /// Connect to a USB device at the specified path (bus and port chain)
    UsbPath(UsbPath),
    /// Connect to a USB device using WireWeaver protocol, other filter pieces are required to select which one.
    Usb,
    /// Negate previous USB related filters or exclude USB from the interfaces to try.
    /// Note that this excludes WireWeaver USB protocol, but not other adapters working over it:
    /// `.usb_id(UsbId::new(1, 2)).no_ww_usb().can()` will try to connect over CAN Bus using USB-CAN bridge
    NoWwUsb,

    /// Connect to a networked device via WebSocket, `ws://host:port/path`: the first of these that answers.
    WebSocketUrl { urls: Vec<String> },
    /// [WebSocketUrl](Self::WebSocketUrl) with the URLs `source` gives at each connect attempt.
    WebSocketUrlSource { source: UrlSource },
    /// Consider WebSocket as a connection interface, [WebSocketUrl](Self::WebSocketUrl) or
    /// [WebSocketUrlSource](Self::WebSocketUrlSource) is required to select a device.
    WebSocket,
    /// Negate previous WebSocket related filters or exclude WebSocket from the interfaces to try.
    NoWebSocket,

    /// Connect to a networked device via UDP, `host:port`.
    UdpAddr { addr: String },
    /// Consider UDP as a connection interface, [UdpAddr](Self::UdpAddr) is required to select a device
    /// (there is no discovery yet).
    Udp,
    /// Negate previous UDP related filters or exclude UDP from the interfaces to try.
    NoUdp,

    /// Connect to a device on a serial port of this PC.
    #[cfg(feature = "uart")]
    UartPort { path: String, baud: crate::BaudRate },
    /// Connect to a device on a serial line the program opens.
    #[cfg(feature = "uart")]
    UartStream { opener: crate::StreamOpener },
    /// Negate previous UART related filters or exclude serial lines from the interfaces to try.
    NoUart,

    /// Connect to a node of a CAN bus attached in this process, by its node id.
    Can {
        bus: String,
        node: ww_link::can::CanNodeId,
    },
    /// Negate previous CAN related filters or exclude CAN from the interfaces to try.
    NoCan,

    /// Connect to a device running in another process via a local socket (not built yet).
    /// Can be used for testing purposes or to create virtual devices.
    IpcPath { path: String },
    /// The ww hub's own API (SRV-13), on the hub socket at `path` (`None`: the user's runtime dir).
    HubApi { path: Option<String> },
    /// A device the ww hub holds (SRV-29), by its key, through the hub socket at `path` (`None`: the user's runtime
    /// dir).
    HubDevice { path: Option<String>, key: String },
    /// Connect to a device running in another process via a local socket (not built yet).
    /// Find which one using USB filters.
    /// Used to split multiplex multiple clients to one USB device for example.
    /// Server claims USB interface, clients connect to it via ipc or network.
    UsbOverIpc,
    /// A simulated USB device served on a local socket ([crate::usb_sim]), at `path`.
    UsbSimPath { path: String },
    /// Consider IPC as a connection interface.
    Ipc,
    /// Negate previous IPC related filters or exclude IPC from the interfaces to try.
    NoIpc,

    /// Connect over TCP to `host:port`, the byte-stream framing and preamble (TR-19).
    TcpAddr { addr: String },
    /// Connect over the stdin and stdout of a command started for the connection (TR-19), e.g. `ssh host svc --stdio`.
    Command { program: String, args: Vec<String> },
    /// Connect over a stream the program opens (TR-19).
    #[cfg(feature = "byte_stream")]
    Stream { opener: crate::StreamOpener },
    /// Ask a byte-stream server for this service instead of its device (TR-19): one listener serving several APIs.
    Service { name: String },
    /// Negate previous byte-stream pieces (TCP, command, stream) or exclude them from the interfaces to try.
    NoByteStream,

    /// Connect to a device running in the same process via lock-free channel.
    /// Can be used for testing purposes or to create virtual devices.
    /// The first of these paths that has a device registered.
    InProcessPath { paths: Vec<String> },
    /// Negate previous InProcess related filters or exclude InProcess from the interfaces to try.
    NoInProcess,

    /// Connect to a device over RTT over JTAG/SWD, WireWeaver USB is not tried then.
    /// VID:PID and serial filters after this piece select which probe to use if there are several of them.
    Rtt {
        target: String,
        protocol: (),
        speed_hz: Option<u32>,
    },
    /// Where the RTT control block is, instead of scanning all RAM for it (slow on chips with a lot of RAM).
    RttControlBlock(RttControlBlock),

    /// Filter out a device with the specified serial number. Ignoring case.
    SerialEq { serial: String },
    /// Filter out a device whose serial number contains the substring. Ignoring case.
    SerialContains { substring: String },
    /// Filter out a device with the specified user label. Ignoring case.
    /// User labels are set by the firmware (see [USB transport](https://ww.vhrd.tech/transport/usb/)), `ww list` shows them.
    UserLabelEq { user_label: String },
    /// Filter out a device whose manufacturer string contains the substring. Ignoring case.
    ManufacturerContains { substring: String },
    /// Filter out a device whose product string contains the substring. Ignoring case.
    ProductContains { substring: String },
    /// Filter out a device that implements specified WireWeaver API.
    ImplementsApi {
        api_gid: String,
        version_req: VersionReq,
    },
}

/// See [ClientConfig::rtt_elf] and [ClientConfig::rtt_control_block_at].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RttControlBlock {
    Elf(PathBuf),
    Address(u64),
}

#[cfg(feature = "usb")]
impl From<nusb::DeviceInfo> for ClientConfig {
    fn from(nusb_info: nusb::DeviceInfo) -> Self {
        ClientConfig {
            pieces: crate::device_info::usb_device(&nusb_info)
                .path
                .map(ConfigPiece::UsbPath)
                .into_iter()
                .collect(),
            ..Default::default()
        }
    }
}

/// A generated client's own introspection data ([IntrospectBundle::from_client]), loaded on a thread of its own
/// while the connect finds, opens and links to the device: decoding its learned record takes a millisecond or more,
/// as long as all of that. [Self::wait] takes the result.
#[derive(Clone)]
pub(crate) struct ClientBundle {
    pub(crate) api_hash: ApiHashPairOwned,
    loading: Arc<Mutex<Loading>>,
}

enum Loading {
    #[cfg(not(target_arch = "wasm32"))]
    Running(std::thread::JoinHandle<Result<IntrospectBundle>>),
    /// The bundle, or the error's text: one result for every clone of the config
    Done(std::result::Result<IntrospectBundle, String>),
}

impl ClientBundle {
    fn start(
        ww_self_bytes: Vec<u8>,
        api_hash: ApiHashPairOwned,
        detail: Option<DetailRenderer>,
        resolver: &'static Resolver,
    ) -> Self {
        let hash = api_hash.clone();
        let load = move || IntrospectBundle::from_client(&ww_self_bytes, hash, detail, resolver);
        // a browser page has no thread to load it on
        #[cfg(target_arch = "wasm32")]
        let loading = Loading::Done(load().map_err(|e| format!("{e:#}")));
        #[cfg(not(target_arch = "wasm32"))]
        let loading = match std::thread::Builder::new()
            .name("ww-client-bundle".into())
            .spawn(load)
        {
            Ok(thread) => Loading::Running(thread),
            Err(e) => Loading::Done(Err(format!("no thread to load the client API: {e}"))),
        };
        ClientBundle {
            api_hash,
            loading: Arc::new(Mutex::new(loading)),
        }
    }

    /// The loaded bundle, waiting for the thread if it is still at work.
    pub(crate) fn wait(&self) -> std::result::Result<IntrospectBundle, crate::Error> {
        let mut loading = self
            .loading
            .lock()
            .map_err(|_| crate::Error::Other("the client API's load panicked".into()))?;
        let done = match std::mem::replace(&mut *loading, Loading::Done(Err(String::new()))) {
            #[cfg(not(target_arch = "wasm32"))]
            Loading::Running(thread) => match thread.join() {
                Ok(loaded) => loaded.map_err(|e| format!("{e:#}")),
                Err(_) => Err("the client API's load panicked".into()),
            },
            Loading::Done(done) => done,
        };
        *loading = Loading::Done(done.clone());
        done.map_err(crate::Error::Other)
    }
}

impl ClientConfig {
    pub fn new() -> Self {
        Default::default()
    }

    /// This config, its client named after the CAN bus whose adapter the hub in this process connects to unless it has
    /// a name: the hub's clients see which bus uses their board. Call it in the task that connects, which knows the bus.
    pub(crate) fn named_for_bus(self) -> Self {
        #[cfg(all(feature = "can", feature = "hub"))]
        if let ClientMetaSetting::On(meta) = &self.client_meta
            && let Some(bus) = crate::can::opening()
            && crate::hub::served_here().is_some()
        {
            let named = meta.or_program(format!("CAN bus {bus}"));
            return self.client_meta(named);
        }
        self
    }

    pub(crate) fn validate(self) -> Result<ValidatedConfig> {
        let s = self;
        let resolver = s.resolver.unwrap_or_else(Resolver::global);
        let introspect_client = match s.introspect_client {
            Some((ww_self_bytes, api_hash)) if !s.traits_only => Some(ClientBundle::start(
                ww_self_bytes,
                api_hash,
                s.detail_renderer.clone(),
                resolver,
            )),
            _ => None,
        };
        let max_seq = s.max_seq.unwrap_or(crate::DEFAULT_MAX_SEQ);
        if max_seq == 0 {
            bail!("max_seq must be at least 1");
        }
        let max_message_len = s.max_message_len.unwrap_or(crate::DEFAULT_MAX_MESSAGE_LEN);
        if !(MIN_MAX_MESSAGE_LEN..=u32::MAX as usize).contains(&max_message_len) {
            bail!(
                "max_message_len must be {MIN_MAX_MESSAGE_LEN}..={} bytes, not {max_message_len}",
                u32::MAX
            );
        }
        if s.link_setup_timeout.is_some_and(|t| t.is_zero()) {
            bail!("link_setup_timeout must not be zero");
        }
        let ping = Duration::from_millis(ww_link::PING_INTERVAL_MS);
        if let Some(Some(t)) = s.peer_timeout
            && t <= ping
        {
            bail!(
                "peer_timeout must be longer than {ping:?}, the time between a device's pings, not {t:?}"
            );
        }
        if let Some(k) = &s.keep_trying {
            k.backoff.check()?;
        }
        let cmd_queue_size = s.cmd_queue_size.unwrap_or(crate::DEFAULT_CMD_QUEUE_SIZE);
        if !(1..=65_534).contains(&cmd_queue_size) {
            bail!("Wrong cmd queue size of {cmd_queue_size}");
        }
        // connecting as dynamic client (introspect device) if no client version specified
        let dynamic = Box::new(ClientApi::dynamic());
        let mut client_version = match s.client_version {
            Some(version) if !s.traits_only => version,
            _ => dynamic,
        };
        let mut other_introspect = Vec::new();
        if !client_version.is_dynamic() {
            for line in s.other_lines {
                let crate_id = &client_version.version.crate_id;
                if &line.version.crate_id != crate_id {
                    bail!(
                        "a host speaks wire lines of one API: {} next to {crate_id}",
                        line.version.crate_id
                    );
                }
                if client_version.wires().any(|w| w.same_line(&line.wire)) {
                    bail!(
                        "two clients of {crate_id} on wire line {}: one per line",
                        line.wire.line.0
                    );
                }
                client_version
                    .other_lines
                    .push((line.version.version, line.wire));
                other_introspect.push((
                    line.wire,
                    ClientBundle::start(
                        line.ww_self_bytes.to_vec(),
                        line.api_hash,
                        line.detail,
                        resolver,
                    ),
                ));
            }
        }
        Ok(ValidatedConfig {
            pieces: s.pieces,
            priority: vec![],
            cmd_queue_size,
            default_timeout: s.default_timeout.unwrap_or(crate::DEFAULT_REQUEST_TIMEOUT),
            default_priority: s.default_priority.unwrap_or_default(),
            client_version,
            max_seq,
            max_message_len,
            stream_queue_bytes: s
                .stream_queue_bytes
                .unwrap_or(crate::DEFAULT_STREAM_QUEUE_BYTES),
            stream_compression: !s.no_stream_compression,
            link_setup_timeout_ms: s.link_setup_timeout.and_then(|t| {
                std::num::NonZeroU32::new(u32::try_from(t.as_millis()).unwrap_or(u32::MAX))
            }),
            peer_timeout: match s.peer_timeout {
                None => Some(ww_client_core::PEER_TIMEOUT),
                Some(timeout) => {
                    timeout.map(|t| Millis::new(u32::try_from(t.as_millis()).unwrap_or(u32::MAX)))
                }
            },
            introspect_client,
            other_introspect,
            traits_only: s.traits_only,
            resolver,
            global_paths: crate::global_paths::GlobalPaths::new(resolver),
            detail_renderers: Default::default(),
            holds: Default::default(),
            through_hub: Default::default(),
            tap: s.tap,
            client_meta: match &s.client_meta {
                ClientMetaSetting::On(meta) => Some(Box::new(meta.resolve())),
                ClientMetaSetting::Off => None,
            },
            hub_mode: s.hub_mode.unwrap_or_else(HubMode::from_env),
            hub_opens: s.hub_opens.unwrap_or_else(OpenCounter::from_env),
            holder_mode: s.holder_mode.unwrap_or(crate::holders::Mode::Direct),
            hub_reconnect: s.hub_reconnect.unwrap_or(Some(DEFAULT_HUB_GIVE_UP)),
            keep_trying: s.keep_trying.unwrap_or_default(),
            keeps_trying: false,
            #[cfg(feature = "clock_sync")]
            clock_sync: s
                .clock_sync
                .unwrap_or_else(crate::clock_sync::enabled_from_env)
                .then(|| s.clock_sync_options.map(|o| *o).unwrap_or_default()),
            allow_handover: s.allow_handover.unwrap_or_else(|| {
                let kind = match &s.client_meta {
                    ClientMetaSetting::On(meta) => meta.resolve().kind,
                    ClientMetaSetting::Off => crate::ClientMeta::new().resolve().kind,
                };
                handover_by_default(kind)
            }),
            ipc_exclusive: s.ipc_exclusive,
        })
    }

    /// Whether the device passes all filters of this config (serial, label, product, API, VID:PID, etc.).
    /// Filters of the same kind are alternatives, filters of different kinds are all required. A device that reports
    /// another API than the config's generated client ([Self::client_version]) never matches.
    pub fn matches(&self, device: &DeviceInfo) -> bool {
        // a key other than a USB one names one device, whose listing is at the key: no other device fits
        let is_other_device = self.pieces.iter().any(|p| {
            matches!(p, ConfigPiece::HubDevice { key, .. }
                if !key.starts_with("usb:") && *key != device.location)
        });
        !is_other_device
            && device.is_matching(&self.pieces)
            && runs_client_api(self.client_version.as_deref(), device)
    }

    /// Narrows this config to `device`, e.g. the one chosen from
    /// [Error::AmbiguousDeviceChoice](crate::Error::AmbiguousDeviceChoice).
    ///
    /// A USB device is named by its port, which tells apart boards with the same serial number or none, and replaces
    /// the ports named before. A debug probe is named by its serial number; one without a serial changes nothing.
    pub fn only(self, device: &DeviceInfo) -> Self {
        let mut f = self;
        if let Some(path) = device.usb.as_ref().and_then(|usb| usb.path.clone()) {
            f.pieces.retain(|p| !matches!(p, ConfigPiece::UsbPath(_)));
            return f.usb_path(path);
        }
        let rtt = f
            .pieces
            .iter()
            .rposition(|p| matches!(p, ConfigPiece::Rtt { .. }));
        if let (Some(rtt), Some(serial)) = (rtt, device.serials.first()) {
            // the filters before the RTT piece describe the device behind the probe
            let mut of_probe = f.pieces.split_off(rtt + 1);
            of_probe.retain(|p| {
                !matches!(
                    p,
                    ConfigPiece::SerialEq { .. } | ConfigPiece::SerialContains { .. }
                )
            });
            f.pieces.append(&mut of_probe);
            return f.serial_eq(serial.clone());
        }
        f
    }

    /// Set connection priority list when multiple options are available, e.g., "net>usb>ipc"
    pub fn prio(&mut self, priority: String) -> &mut Self {
        self.priority = priority;
        self
    }

    /// Select USB device by VID:PID, `c0de:cafe` as text ([UsbId]'s `FromStr`)
    pub fn usb_id(self, id: UsbId) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::UsbId(id));
        f
    }

    /// Select USB device by bus and port chain, `003-1.2` as text ([UsbPath]'s `FromStr`)
    pub fn usb_path(self, path: UsbPath) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::UsbPath(path));
        f
    }

    /// Consider USB devices as a potential connection targets
    pub fn usb(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::Usb);
        f
    }

    /// Do not consider USB devices as a potential connection targets
    pub fn no_ww_usb(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::NoWwUsb);
        f
    }

    /// Connect over WebSocket (requires the `ws` feature), e.g., `ws://192.168.1.10:8080/ww` or
    /// `ws://my-device.local/ww`. Only plain `ws://` is supported, not `wss://`.
    ///
    /// Device filters (serial, label, etc.) are not checked, the device is not known before connecting. Device API is
    /// checked during link setup anyway.
    pub fn websocket_url(self, url: impl Into<String>) -> Self {
        self.websocket_urls([url])
    }

    /// Connect over WebSocket to whichever of `urls` answers first (CLT-75, CLT-80), see [Self::websocket_url]: a
    /// device's LAN address and its VPN one, a discovered address and a typed one. Each connect opens all of them at
    /// once (TCP and the WebSocket handshake); the first to open goes on to link setup and the others are dropped,
    /// an earlier one winning a tie. When link setup fails on it, `connect()`, `reconnect()` and
    /// `connect_keep_trying()` (each attempt) race the rest. Replaces the URLs set before.
    pub fn websocket_urls(self, urls: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let mut f = self;
        let urls = urls.into_iter().map(Into::into).collect();
        f.pieces.push(ConfigPiece::WebSocketUrl { urls });
        f
    }

    /// Connect over WebSocket to the URLs `source` gives, looked up again at every connect and every reconnect
    /// attempt: a server found on the LAN (`discovery::urls`, feature `dns_sd`) is followed to its new address.
    /// The URLs race as [Self::websocket_urls]'s do; none means no device is found this attempt. Replaces the URLs
    /// set before.
    pub fn websocket_urls_from(self, source: UrlSource) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::WebSocketUrlSource { source });
        f
    }

    /// Consider WebSocket devices as a potential connection targets
    pub fn websocket(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::WebSocket);
        f
    }

    /// Do not consider WebSocket devices as a potential connection targets
    pub fn no_websocket(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::NoWebSocket);
        f
    }

    /// Connect over UDP (requires the `udp` feature), e.g., `192.168.1.10:9000`, `[fe80::1%2]:9000` or
    /// `my-device.local:9000`. The name is resolved when connecting, the first address is used.
    ///
    /// UDP is unreliable: a lost request times out, a lost stream event is gone. Device filters (serial, label, etc.)
    /// are not checked, the device is not known before connecting. Device API is checked during link setup anyway.
    pub fn udp_addr(self, addr: impl Into<String>) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::UdpAddr { addr: addr.into() });
        f
    }

    /// Consider UDP devices as a potential connection targets
    pub fn udp(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::Udp);
        f
    }

    /// Do not consider UDP devices as a potential connection targets
    pub fn no_udp(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::NoUdp);
        f
    }

    /// Connect over the serial port `path` of this PC (`/dev/ttyUSB0`, `COM3`) at `baud`, 8N1 without flow control
    /// (feature `uart`, TR-7): a device with neither USB nor a debug probe to talk through, on a USB-to-serial cable
    /// or next to a Linux board. The device serves with `ww_device::uart`.
    ///
    /// The line is unreliable, as UDP: a request in a damaged packet times out, a lost stream event is gone. Device
    /// filters (serial, label, etc.) are not checked, the device is not known before connecting. Its API is checked
    /// during link setup anyway.
    #[cfg(feature = "uart")]
    pub fn uart_port(self, path: impl Into<String>, baud: crate::BaudRate) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::UartPort {
            path: path.into(),
            baud,
        });
        f
    }

    /// As [uart_port](Self::uart_port), over a stream the program opens that carries the line's bytes: a
    /// serial-over-TCP bridge, a port of another crate, a simulated line in a test. [stream](Self::stream) is for a
    /// server on a reliable stream instead.
    #[cfg(feature = "uart")]
    pub fn uart_stream(self, opener: crate::StreamOpener) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::UartStream { opener });
        f
    }

    /// Do not consider serial lines as potential connection targets
    pub fn no_uart(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::NoUart);
        f
    }

    /// Connect to `node` of the CAN bus attached as `bus` in this process (requires the `can` feature, see
    /// [CanBus::attach](crate::can::CanBus::attach)). The hub's key of the node is `can:<bus>:<node>`.
    ///
    /// No bus attached as `bus`: the interface it names is opened and attached, `can0` with the `socketcan` feature,
    /// `gs_usb@500k` with the `gs_usb` feature, a name another crate registered (`CanOpener`) ([can](crate::can) has
    /// the names).
    ///
    /// Device filters (serial, label, etc.) are not checked, the node is not known before connecting. Its API is
    /// checked during link setup anyway.
    pub fn can(self, bus: impl Into<String>, node: ww_link::can::CanNodeId) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::Can {
            bus: bus.into(),
            node,
        });
        f
    }

    /// Do not consider CAN nodes as potential connection targets
    pub fn no_can(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::NoCan);
        f
    }

    /// Select IPC node by path
    pub fn ipc_path(self, path: String) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::IpcPath { path });
        f
    }

    /// Connect over TCP to `addr` (`host:port`, feature `byte_stream`), to a server on a byte-stream listener
    /// (TR-19, `wire_weaver_server`'s `TcpIncoming`). The other side is known by its address only: TCP proves no
    /// identity and encrypts nothing.
    pub fn tcp(self, addr: impl Into<String>) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::TcpAddr { addr: addr.into() });
        f
    }

    /// Start `program` with `args` for every connection and talk over its stdin and stdout (feature `byte_stream`,
    /// TR-19): a server run as `ssh host svc --stdio`, or one the program spawns. The command's stderr is this
    /// program's; it is killed when the connection ends.
    pub fn command(
        self,
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::Command {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
        });
        f
    }

    /// Connect over a stream `opener` makes for every connection (feature `byte_stream`, TR-19): an iroh bi-stream,
    /// a socket the program opens itself.
    #[cfg(feature = "byte_stream")]
    pub fn stream(self, opener: crate::StreamOpener) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::Stream { opener });
        f
    }

    /// Ask a byte-stream server (TCP, command, stream, local socket) for the service `name` (TR-19): one listener
    /// serves several APIs, each by its name. Without it, the server's device is asked for.
    pub fn service(self, name: impl Into<String>) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::Service { name: name.into() });
        f
    }

    /// Do not consider byte streams (TCP, command, stream) as connection targets.
    pub fn no_byte_stream(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::NoByteStream);
        f
    }

    /// Select the simulated USB device served on the local socket at `path` ([crate::usb_sim]): held like a USB
    /// device (key `usbsim:<path>` in the holders registry), reached through the hub when that is the way.
    pub fn usb_sim_path(self, path: String) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::UsbSimPath { path });
        f
    }

    /// When `connect()` goes through the ww hub (CLT-39), see [HubMode]. Not set: the `WW_HUB` environment
    /// variable, else [HubMode::Auto]. Routing needs the `hub` feature, on by default; without it, every mode but
    /// `Required` connects directly and `Required` fails.
    pub fn hub(self, mode: HubMode) -> Self {
        let mut c = self;
        c.hub_mode = Some(mode);
        c
    }

    /// The mode `connect()` takes: the one set with [Self::hub], else what `WW_HUB` says, else [HubMode::Auto]. For
    /// a program that talks to the hub beside its connection, which leaves the hub alone when this is
    /// [HubMode::Direct].
    pub fn hub_mode(&self) -> HubMode {
        self.hub_mode.unwrap_or_else(HubMode::from_env)
    }

    /// Whether a connection through the ww hub reconnects by itself when its link goes (CLT-40): the hub exited,
    /// crashed or handed over to a newer one, or lent the device for a while. `Some(give_up)`: connect again
    /// (starting a hub if none runs, except with [HubMode::Direct]), resume counted and reliable streams, observed
    /// levels and sinks, and tell the app ([Commander::connection_events](crate::Commander::connection_events));
    /// stop trying after `give_up` without a link (time the device is lent doesn't count). Calls in flight when the
    /// link went fail with [Error::Disconnected](crate::Error::Disconnected), and so does every call until the
    /// link is back: none is sent again by itself. `None`: the link through the hub ends like an unplugged device.
    /// Default `Some(60 s)`. Connections that don't go through the hub are not affected.
    pub fn hub_reconnect(self, give_up: Option<Duration>) -> Self {
        let mut c = self;
        c.hub_reconnect = Some(give_up);
        c
    }

    /// How a connection made by `connect_keep_trying()` tries (CLT-75): the wait between attempts and when it stops
    /// trying, default [KeepTrying::default](crate::KeepTrying::default). Other connections are not affected.
    pub fn keep_trying(self, keep_trying: crate::KeepTrying) -> Self {
        let mut c = self;
        c.keep_trying = Some(keep_trying);
        c
    }

    /// Whether the connection keeps the device's clock on the PC's UTC (CLT-46): a device serving
    /// `ww_timebase::Clock` with its `host_sync` group (found in its introspection data, `now()` tried without
    /// them) is steered by a task of the connection, as the ww hub does for the devices it holds (SRV-31). Not while
    /// the connection goes through the hub, which steers; never keeping the connection open; paused with
    /// [ClockSteering::set_paused](crate::clock_sync::ClockSteering::set_paused) from
    /// [Commander::clock_sync](crate::Commander::clock_sync). Not set: the `WW_CLOCK_SYNC` environment variable
    /// (`off` turns it off, [crate::clock_sync::ENV]), else on. Turn it off for a program that steers with a
    /// [ClockSync](crate::clock_sync::ClockSync) of its own (`ww sync`) or must not touch the device's clock.
    #[cfg(feature = "clock_sync")]
    pub fn clock_sync(self, on: bool) -> Self {
        let mut c = self;
        c.clock_sync = Some(on);
        c
    }

    /// How the connection's own steering polls and steers ([ClientConfig::clock_sync]), default
    /// [Options::default](crate::clock_sync::Options::default); without a `rate_cache` the device's serial picks
    /// one in the user's state dir, without a `steerer` the connection's [ClientMeta] names it.
    #[cfg(feature = "clock_sync")]
    pub fn clock_sync_options(self, options: crate::clock_sync::Options) -> Self {
        let mut c = self;
        c.clock_sync_options = Some(Box::new(options));
        c
    }

    /// Whether this program hands a device it holds directly to the ww hub when another program asks for it (CLT-43,
    /// a polite handover): it lets go of the device, the hub opens it, and this client reconnects through the hub
    /// by itself after a short gap, as after a hub restart ([ConnectionEvent::Disconnected] with
    /// [GapReason::HandedToHub], then [ConnectionEvent::Reconnected]; calls in flight fail with
    /// [Error::Disconnected](crate::Error::Disconnected)). A holder that doesn't allow it answers no, and the
    /// asker's error names it. Default by the client's kind ([ClientMeta::kind](crate::ClientMeta::kind)): on for
    /// `Cli`, `Notebook` and `Test`, off for `Gui`, `Service` and the rest, which hold a device for long and would
    /// only pay the gap. Only takes effect for connections that can reconnect through the hub: `connect()` (not
    /// `connect_blocking()`), [Self::hub_reconnect] not `None`, [HubMode] not `Direct`, and the `hub` feature.
    ///
    /// [ConnectionEvent::Disconnected]: crate::ConnectionEvent::Disconnected
    /// [ConnectionEvent::Reconnected]: crate::ConnectionEvent::Reconnected
    /// [GapReason::HandedToHub]: crate::GapReason::HandedToHub
    pub fn allow_handover(self, allow: bool) -> Self {
        let mut c = self;
        c.allow_handover = Some(allow);
        c
    }

    /// The device on the local socket of [Self::ipc_path] takes one host at a time, as a USB device does (a
    /// simulated one): `connect()` records holding it in the holders registry (`ipc:<path>`, CLT-38), so a second
    /// program is told who holds it, a direct holder offers a polite handover to the hub (CLT-43, [Self::allow_handover])
    /// and a program asking for it goes through the hub ([HubMode], without the open counter). Off by default: a
    /// process serving several connections stays reachable by all of them.
    pub fn ipc_exclusive(self) -> Self {
        let mut c = self;
        c.ipc_exclusive = true;
        c
    }

    /// How many opens within how long move a device into the hub in [HubMode::Auto], see [OpenCounter]. Not set:
    /// the `WW_HUB_OPENS` environment variable (`N/T`), else 3 within 60 s.
    pub fn hub_opens(self, counter: OpenCounter) -> Self {
        let mut c = self;
        c.hub_opens = Some(counter);
        c
    }

    /// The ww hub's own API (`ww_hub_api`) on the user's hub socket, instead of a device.
    pub fn hub_api(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::HubApi { path: None });
        f
    }

    /// The ww hub's own API on the hub socket at `path` (a hub run in another runtime dir, tests).
    pub fn hub_api_at(self, path: String) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::HubApi { path: Some(path) });
        f
    }

    /// A device through the user's ww hub (SRV-29), by its key (`usb:<vid>:<pid>:<serial>`, see
    /// [holders::key_for](crate::holders::key_for)): the hub opens it if it doesn't hold it yet and serves this
    /// client through a tunnel, next to its other clients.
    pub fn hub_device(self, key: impl Into<String>) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::HubDevice {
            path: None,
            key: key.into(),
        });
        f
    }

    /// [Self::hub_device] through the hub socket at `path` (a hub run in another runtime dir, tests).
    pub fn hub_device_at(self, path: String, key: impl Into<String>) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::HubDevice {
            path: Some(path),
            key: key.into(),
        });
        f
    }

    /// How this client's lock files (CLT-38) record its devices: [Mode::Direct](crate::holders::Mode::Direct) by
    /// default, [Mode::Hub](crate::holders::Mode::Hub) for the ww hub's own connections.
    pub fn holder_mode(self, mode: crate::holders::Mode) -> Self {
        let mut c = self;
        c.holder_mode = Some(mode);
        c
    }

    /// Select IPC node by USB device it multiplexes
    pub fn usb_over_ipc(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::UsbOverIpc);
        f
    }

    /// Consider IPC devices as a potential connection targets
    pub fn ipc(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::Ipc);
        f
    }

    /// Do not consider IPC devices as a potential connection targets
    pub fn no_ipc(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::NoIpc);
        f
    }

    /// Select in-process node by path
    pub fn in_process_path(self, path: String) -> Self {
        self.in_process_paths([path])
    }

    /// Select whichever in-process node of `paths` opens first, as [Self::websocket_urls] does for WebSocket URLs:
    /// the registered ones are opened at once (CLT-80). Replaces the paths set before.
    pub fn in_process_paths(self, paths: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let mut f = self;
        let paths = paths.into_iter().map(Into::into).collect();
        f.pieces.push(ConfigPiece::InProcessPath { paths });
        f
    }

    /// Do not consider IPC devices as a potential connection targets
    pub fn no_in_process(self) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::NoInProcess);
        f
    }
    /// Connect over RTT through a debug probe (requires the `rtt` feature), `target` is the probe-rs chip name
    /// (e.g., `RP2040`, `STM32G474RETx`), `speed_hz` is the SWD / JTAG clock (probe default if None).
    ///
    /// Filters _after_ this call select the probe: [usb_id](Self::usb_id), [serial_eq](Self::serial_eq)
    /// and [serial_contains](Self::serial_contains), not needed if there is only one. Filters _before_ it describe
    /// the device and are not used to select the probe (the device is not known before connecting), so that
    /// `MyDevice::default_config().rtt(..)` works. WireWeaver USB is not tried when RTT is selected.
    pub fn rtt(self, target: String, speed_hz: Option<u32>) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::Rtt {
            target,
            protocol: (),
            speed_hz,
        });
        f
    }

    /// Take the RTT control block address from the firmware's ELF file (the `_SEGGER_RTT` symbol), instead of
    /// scanning all RAM for it, which takes a while on chips with a lot of RAM (~1.5 s for 144 KiB through an
    /// ST-LINK). If the running firmware doesn't match the file, RAM is scanned anyway, with a warning.
    /// A file that can't be read or has no RTT fails the connection.
    pub fn rtt_elf(self, path: impl Into<PathBuf>) -> Self {
        let mut f = self;
        f.pieces
            .push(ConfigPiece::RttControlBlock(RttControlBlock::Elf(
                path.into(),
            )));
        f
    }

    /// Same as [rtt_elf](Self::rtt_elf), with the RTT control block address known already.
    pub fn rtt_control_block_at(self, address: u64) -> Self {
        let mut f = self;
        f.pieces
            .push(ConfigPiece::RttControlBlock(RttControlBlock::Address(
                address,
            )));
        f
    }

    /// CommandSender queue size, limits the amount of simultaneous requests in-flight.
    /// Default is 8192, using more than 65_534 will lead to blocking if reached.
    pub fn cmd_queue_size(self, size: usize) -> Self {
        let mut f = self;
        f.cmd_queue_size = Some(size);
        f
    }

    /// Largest request seq number to use, default is [DEFAULT_MAX_SEQ](crate::DEFAULT_MAX_SEQ) (3 bytes on the wire).
    /// Seq numbers up to 127 take 1 byte and are used first, bigger ones only while all of these are in flight, so
    /// this limits the number of requests waiting for an answer at the same time.
    pub fn max_seq(self, max_seq: SeqTy) -> Self {
        let mut c = self;
        c.max_seq = Some(max_seq);
        c
    }

    /// The longest message this host takes, default [DEFAULT_MAX_MESSAGE_LEN](crate::DEFAULT_MAX_MESSAGE_LEN)
    /// (16 KiB): sent to the device in link setup, and the transport's receive buffers are sized for it (CLT-55).
    /// The link's limit is the smaller of it and the device's (`dev_max_message_len` of its `DeviceInfo`), both
    /// ways: a longer request is refused before it is sent, a longer reply is refused by the device, each with
    /// [Error::MessageTooBig](crate::Error::MessageTooBig) naming both limits
    /// ([DeviceApiInfo::message_limit](crate::DeviceApiInfo::message_limit)).
    ///
    /// Raise it for a device that answers with bigger messages, but keep results that grow with the data out of
    /// single replies: one big message holds up every other call on the link while it is sent. Return them as a
    /// stream or in pages instead (`docs/api/large_messages.md`). At least 128 bytes.
    pub fn max_message_len(self, bytes: usize) -> Self {
        let mut c = self;
        c.max_message_len = Some(bytes);
        c
    }

    /// Bytes of items queued per stream on the host, default
    /// [DEFAULT_STREAM_QUEUE_BYTES](crate::DEFAULT_STREAM_QUEUE_BYTES). A program that doesn't read keeps the
    /// host's memory bounded: plain and counted streams drop new items (counted ones report a
    /// `Gap { cause: Host }`), reliable ones stop acknowledging, so the device keeps the data in its store.
    pub fn stream_queue_bytes(self, bytes: usize) -> Self {
        let mut c = self;
        c.stream_queue_bytes = Some(bytes);
        c
    }

    /// Offer the device to compress counted streams (API-55, LZ4 with history across events), on by default. A
    /// device whose stream compresses (`ww_stream::codec::Compressed`) then sends its events compressed and this
    /// client decodes them; off, every stream sends its events as they are. Per stream:
    /// [PreparedStreamOpen::compression](crate::client::prepared_stream_open::PreparedStreamOpen::compression).
    pub fn stream_compression(self, on: bool) -> Self {
        let mut c = self;
        c.no_stream_compression = !on;
        c
    }

    /// How long link setup may take from the first request after the medium is open to the device being ready,
    /// before failing with [Error::LinkSetupTimeout](crate::Error::LinkSetupTimeout). The request is re-sent with
    /// growing pauses in between, derived from this one value.
    ///
    /// Defaults per transport: USB, UDP and WebSocket 1 s, in-process 5 s, RTT 10 s (writes through a debug probe
    /// take ~17 ms each, a J-Link needs seconds, a firmware that has just reset even more). A local socket, the ww
    /// hub's among them, must also answer the connection's first message within this time, 2 s by default. Raise it for a slow
    /// probe or network, lower it to fail fast. Must not be zero.
    pub fn link_setup_timeout(self, timeout: Duration) -> Self {
        let mut c = self;
        c.link_setup_timeout = Some(timeout);
        c
    }

    /// How long the device may send nothing before the link counts as lost (CLT-123), 10 s by default. A device pings
    /// every 3 s, so the limit must be longer than that.
    ///
    /// `None` turns the limit off, for a program on its own pipes: one that computes on its only thread sends no pings,
    /// and its end closes the pipes. Each request still has its own timeout. On a medium that can lose a device without
    /// telling, such as UDP, a lost device is then never noticed.
    pub fn peer_timeout(self, timeout: Option<Duration>) -> Self {
        let mut c = self;
        c.peer_timeout = Some(timeout);
        c
    }

    /// Report what crosses each link this client opens to a tap of `source` (TR-14): sessions, link events,
    /// messages and frames. The token of a hold (SRV-118) and the id of a program that arms a level (SRV-122) are
    /// zeros in the messages, but not in the frames, see [Tap::wants_frames](ww_tap::Tap::wants_frames).
    pub fn tap(self, source: impl Into<crate::tap::TapSource>) -> Self {
        let mut c = self;
        c.tap = Some(source.into());
        c
    }

    /// A wire line of a user API this host speaks (EVO-28), from a generated client's `Client::client_line()`. The
    /// first call sets the client's version and introspection data, as [ClientConfig::client_version] and
    /// [ClientConfig::introspect_client] do; every later one adds another line of the same API crate. Link setup then
    /// accepts a device on any of these lines and sends it the version of that line's client, so a host bundling
    /// clients of several lines connects once and picks its client by
    /// [DeviceApiInfo::user_api_wire](crate::DeviceApiInfo::user_api_wire) (in [WwClient::from_cmd](crate::WwClient::from_cmd)).
    /// Lines of another API, or two clients of one line, are refused when connecting.
    pub fn speaks(self, line: ClientLine) -> Self {
        let mut c = self;
        if c.client_version.is_none() {
            c.client_version = Some(Box::new(ClientApi::generated(line.version, line.wire)));
            c.introspect_client = Some((line.ww_self_bytes.to_vec(), line.api_hash));
            c.detail_renderer = line.detail;
        } else {
            c.other_lines.push(line);
        }
        c
    }

    pub fn introspect_client(self, ww_self_bytes: &[u8], api_hash: ApiHashPairOwned) -> Self {
        let mut c = self;
        c.introspect_client = Some((ww_self_bytes.to_vec(), api_hash));
        c
    }

    /// Renders the typed details of the common errors the device answers with (API-80): `Display` of
    /// [Error::Common](crate::Error::Common) and [CallError::Common](crate::CallError::Common) prints the detail's
    /// text instead of its bytes. A generated client's config sets the one of its API's `detail` type.
    pub fn detail_renderer(self, renderer: DetailRenderer) -> Self {
        let mut c = self;
        c.detail_renderer = Some(renderer);
        c
    }

    /// Who this client is, sent to the device in link setup (CLT-41) so that its log, a hub or a lock file can say
    /// who connected. Everything not set in `meta` is filled in by the library, see [ClientMeta].
    /// Connections made from clones of this config share `meta`'s instance id.
    pub fn client_meta(self, meta: ClientMeta) -> Self {
        let mut c = self;
        c.client_meta = ClientMetaSetting::On(meta);
        c
    }

    /// Send no [ClientMeta] to the device.
    pub fn no_client_meta(self) -> Self {
        let mut c = self;
        c.client_meta = ClientMetaSetting::Off;
        c
    }

    /// API crate name and version this client was generated from and the wire version of its API root (EVO-25), sent
    /// to the device during link setup. Both sides decide on the wire: a device of the same API on the same wire line
    /// connects whatever its crate version, another API or line is refused ([Error::IncompatibleDeviceProtocol]).
    /// Generated clients set it automatically, if not set, the client is treated as dynamic
    /// (working with the API via introspection) and no version check is performed.
    ///
    /// [Error::IncompatibleDeviceProtocol]: crate::Error::IncompatibleDeviceProtocol
    pub fn client_version(self, version: FullVersionOwned, wire: WireVersion) -> Self {
        let mut c = self;
        c.client_version = Some(Box::new(ClientApi::generated(version, wire)));
        c
    }

    /// Connect for global trait calls only (CLT-10): to any device, whatever its user API and version.
    ///
    /// The user API version check of link setup is skipped (as for a dynamic client) and the device's introspection
    /// isn't downloaded. Calls go through trait clients (`client = "trait_client"`) or
    /// [DynClient::global_attachment](crate::DynClient::global_attachment), with global trait paths the device
    /// resolves itself (API-20), so they work across API versions: reading firmware info or rebooting an old device
    /// into its updater from a newer host. Absolute paths are refused with [Error::AbsolutePathInTraitsOnly](crate::Error::AbsolutePathInTraitsOnly),
    /// since they only make sense for a known API.
    pub fn traits_only(self) -> Self {
        let mut c = self;
        c.traits_only = true;
        c
    }

    /// The resolver the connection finds API snapshots through: what the device and this client leave out of their
    /// introspection data, and a crate's wire version for a global trait path (SRV-53). Its cache root
    /// ([Resolver::cache_root]) also keeps the device's introspection data; a resolver without a cache keeps nothing
    /// on this machine. Default: [Resolver::global], this host's snapshots and cache, and with the `snapshot_fetch`
    /// feature a fetch.
    pub fn resolver(self, resolver: &'static Resolver) -> Self {
        let mut c = self;
        c.resolver = Some(resolver);
        c
    }

    pub fn default_timeout(self, timeout: Duration) -> Self {
        let mut c = self;
        c.default_timeout = Some(timeout);
        c
    }

    /// Priority of requests that don't set their own (`.priority(..)` / `.urgent()` on a prepared call, read,
    /// write or stream open), [Priority::NORMAL](wire_weaver::Priority::NORMAL) by default. An urgent one
    /// ([Priority::is_urgent](wire_weaver::Priority::is_urgent)) leaves at once instead of waiting for the link's
    /// accumulation window, and the device answers it the same way; see `docs/transport/ww_framer.md`.
    pub fn default_priority(self, priority: wire_weaver::Priority) -> Self {
        let mut c = self;
        c.default_priority = Some(priority);
        c
    }

    /// Filter out a device with the specified serial number. Ignoring case.
    pub fn serial_eq(self, serial: String) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::SerialEq { serial });
        f
    }

    /// Filter out a device whose serial number contains the substring. Ignoring case.
    pub fn serial_contains(self, substring: String) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::SerialContains { substring });
        f
    }

    /// Filter out a device with the specified user label. Ignoring case.
    /// User labels are set by the firmware (see [USB transport](https://ww.vhrd.tech/transport/usb/)), `ww list` shows them.
    pub fn user_label_eq(self, user_label: String) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::UserLabelEq { user_label });
        f
    }

    /// Filter out a device whose manufacturer string contains the substring. Ignoring case.
    pub fn manufacturer_contains(self, substring: String) -> Self {
        let mut f = self;
        f.pieces
            .push(ConfigPiece::ManufacturerContains { substring });
        f
    }

    /// Filter out a device whose product string contains the substring. Ignoring case.
    pub fn product_contains(self, substring: String) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::ProductContains { substring });
        f
    }

    /// Filter out a device that implements specified WireWeaver API.
    pub fn implements_api(self, api_gid: String, version_req: VersionReq) -> Self {
        let mut f = self;
        f.pieces.push(ConfigPiece::ImplementsApi {
            api_gid,
            version_req,
        });
        f
    }
}

#[cfg(test)]
mod handover_tests {
    use super::*;
    use crate::{ClientKind, ClientMeta};

    fn offer(kind: ClientKind, f: impl FnOnce(ClientConfig) -> ClientConfig) -> Option<bool> {
        f(ClientConfig::new()
            .hub(HubMode::Auto)
            .client_meta(ClientMeta::new().kind(kind)))
        .validate()
        .unwrap()
        .handover_offer(true)
    }

    #[test]
    fn handover_by_kind_and_setting() {
        let on = cfg!(feature = "hub");
        for kind in [ClientKind::Cli, ClientKind::Notebook, ClientKind::Test] {
            assert_eq!(offer(kind, |c| c), Some(on), "{kind:?}");
        }
        for kind in [ClientKind::Gui, ClientKind::Service] {
            assert_eq!(offer(kind, |c| c), Some(false), "{kind:?}");
            assert_eq!(offer(kind, |c| c.allow_handover(true)), Some(on));
        }
        assert_eq!(
            offer(ClientKind::Cli, |c| c.allow_handover(false)),
            Some(false)
        );
        // nothing to reconnect through, or the hub's own connection
        assert_eq!(
            offer(ClientKind::Cli, |c| c.hub(HubMode::Direct)),
            Some(false)
        );
        assert_eq!(
            offer(ClientKind::Cli, |c| c.hub_reconnect(None)),
            Some(false)
        );
        assert_eq!(
            offer(ClientKind::Cli, |c| c
                .holder_mode(crate::holders::Mode::Hub)),
            None
        );
    }
}

impl ValidatedConfig {
    /// How a direct holder with this config answers a polite handover (CLT-43), for
    /// [holders::claim_offering](crate::holders::claim_offering): `None` listens on no holder socket (the hub's own
    /// connections), `Some(false)` refuses, `Some(true)` hands the device over. `supervised`: the connection reconnects
    /// by itself (`connect()`, not `connect_blocking()`).
    #[cfg_attr(
        not(any(feature = "usb", feature = "local_socket")),
        allow(
            dead_code,
            reason = "only used with the `usb` or `local_socket` features"
        )
    )]
    pub(crate) fn handover_offer(&self, supervised: bool) -> Option<bool> {
        if self.holder_mode == crate::holders::Mode::Hub {
            return None;
        }
        Some(
            cfg!(feature = "hub")
                && self.allow_handover
                && supervised
                && self.hub_reconnect.is_some()
                && self.hub_mode != HubMode::Direct,
        )
    }

    /// Whether a connected USB device is one this config means. Without an explicit VID:PID or path, only a device
    /// reporting a WireWeaver API id is.
    #[cfg(feature = "usb")]
    pub(crate) fn selects_usb(&self, device: &DeviceInfo) -> bool {
        let by_location = self
            .pieces
            .iter()
            .any(|p| matches!(p, ConfigPiece::UsbId(_) | ConfigPiece::UsbPath(_)));
        (by_location || device.api.is_some())
            && device.is_matching(&self.pieces)
            && runs_client_api(Some(&self.client_version), device)
    }

    /// The API a USB device has to report for the generated client, when no filter names it already.
    fn describe_client_api(&self) -> Option<String> {
        let client = &self.client_version;
        let named = self.pieces.iter().any(|p| {
            matches!(p, ConfigPiece::ImplementsApi { api_gid, .. } if *api_gid == client.version.crate_id)
        });
        (self.is_usb() && !client.talks_to_any() && !named)
            .then(|| format!("API = {}", client.version.crate_id))
    }

    /// Human-readable device filters (serial, label, product, API, VID:PID, etc.), for error messages.
    pub(crate) fn describe_filters(&self) -> Vec<String> {
        // filters after RTT pick the probe
        let mut after_rtt = false;
        self.describe_client_api()
            .into_iter()
            .chain(self.pieces.iter().filter_map(|p| {
                let probe = match after_rtt {
                    true => "probe ",
                    false => "",
                };
                after_rtt |= matches!(p, ConfigPiece::Rtt { .. });
                Some(
                    probe.to_string()
                        + &match p {
                            ConfigPiece::UsbId(id) => format!("USB VID:PID = {id}"),
                            ConfigPiece::UsbPath(path) => format!("USB location = {path}"),
                            ConfigPiece::SerialEq { serial } => format!("serial = \"{serial}\""),
                            ConfigPiece::SerialContains { substring } => {
                                format!("serial contains \"{substring}\"")
                            }
                            ConfigPiece::UserLabelEq { user_label } => {
                                format!("label = \"{user_label}\"")
                            }
                            ConfigPiece::ManufacturerContains { substring } => {
                                format!("manufacturer contains \"{substring}\"")
                            }
                            ConfigPiece::ProductContains { substring } => {
                                format!("product contains \"{substring}\"")
                            }
                            ConfigPiece::ImplementsApi {
                                api_gid,
                                version_req,
                            } => format!("API = {api_gid} {version_req}"),
                            ConfigPiece::WebSocketUrl { urls } => {
                                format!("WebSocket URL = {}", urls.join(" or "))
                            }
                            ConfigPiece::WebSocketUrlSource { source } => {
                                format!("WebSocket URL from {source:?}")
                            }
                            ConfigPiece::UdpAddr { addr } => format!("UDP address = {addr}"),
                            #[cfg(feature = "uart")]
                            ConfigPiece::UartPort { path, baud } => {
                                format!("serial port = {path} at {baud}")
                            }
                            #[cfg(feature = "uart")]
                            ConfigPiece::UartStream { opener } => {
                                format!("serial line = {opener:?}")
                            }
                            ConfigPiece::Can { bus, node } => {
                                format!("CAN node {} on {bus}", node.get())
                            }
                            ConfigPiece::TcpAddr { addr } => format!("TCP address = {addr}"),
                            ConfigPiece::Command { program, .. } => format!("command = {program}"),
                            #[cfg(feature = "byte_stream")]
                            ConfigPiece::Stream { opener } => format!("stream = {opener:?}"),
                            ConfigPiece::Service { name } => format!("service = {name}"),
                            // the filters after it pick the probe
                            ConfigPiece::Rtt { target, .. } => format!("RTT to {target}"),
                            _ => return None,
                        },
                )
            }))
            .collect()
    }

    /// This config without `address` in its effective [ClientConfig::websocket_urls] or
    /// [ClientConfig::in_process_paths] list, for the next race of a connect after that address opened and failed
    /// link setup (CLT-80): `None` when no list has it or nothing else is left in its list.
    pub(crate) fn without_address(&self, address: &str) -> Option<ValidatedConfig> {
        let lists = [
            self.last_piece(ConfigPieceDiscriminants::WebSocketUrl),
            self.last_piece(ConfigPieceDiscriminants::InProcessPath),
        ];
        for at in lists.into_iter().flatten() {
            let addresses = match &self.pieces[at] {
                ConfigPiece::WebSocketUrl { urls } => urls,
                ConfigPiece::InProcessPath { paths } => paths,
                _ => unreachable!("last_piece found one of these two kinds"),
            };
            if !addresses.iter().any(|a| a == address) {
                continue;
            }
            let rest: Vec<String> = addresses
                .iter()
                .filter(|a| *a != address)
                .cloned()
                .collect();
            if rest.is_empty() {
                return None;
            }
            let mut config = self.clone();
            config.pieces[at] = match &self.pieces[at] {
                ConfigPiece::WebSocketUrl { .. } => ConfigPiece::WebSocketUrl { urls: rest },
                _ => ConfigPiece::InProcessPath { paths: rest },
            };
            return Some(config);
        }
        None
    }

    /// This config with each [ClientConfig::websocket_urls_from] source asked for its URLs now, as plain
    /// [ClientConfig::websocket_urls]: `None` when it has no source. Each connect attempt starts from it (CLT-82).
    pub(crate) fn with_urls_resolved(&self) -> Option<ValidatedConfig> {
        if !self
            .pieces
            .iter()
            .any(|p| matches!(p, ConfigPiece::WebSocketUrlSource { .. }))
        {
            return None;
        }
        let mut config = self.clone();
        for piece in &mut config.pieces {
            if let ConfigPiece::WebSocketUrlSource { source } = piece {
                *piece = ConfigPiece::WebSocketUrl {
                    urls: source.urls(),
                };
            }
        }
        Some(config)
    }

    /// How long opening a medium may take (CLT-80): [ClientConfig::link_setup_timeout] when set, else `default`, the
    /// transport's own.
    #[cfg_attr(
        not(any(feature = "ws", feature = "in_process", feature = "byte_stream")),
        allow(
            dead_code,
            reason = "only used by the ws, in_process and byte_stream transports"
        )
    )]
    pub(crate) fn open_timeout(&self, default: Duration) -> Duration {
        self.link_setup_timeout_ms
            .map_or(default, |ms| Duration::from_millis(ms.get().into()))
    }

    /// Index of the last piece of `kind`: the one in effect.
    fn last_piece(&self, kind: ConfigPieceDiscriminants) -> Option<usize> {
        self.pieces
            .iter()
            .rposition(|p| ConfigPieceDiscriminants::from(p) == kind)
    }

    /// USB filters select a probe when RTT is used, not a device to connect to over USB
    pub(crate) fn is_usb(&self) -> bool {
        !self.is_rtt()
            && self.is_opted_in(
                &[
                    ConfigPieceDiscriminants::UsbPath,
                    ConfigPieceDiscriminants::UsbId,
                    ConfigPieceDiscriminants::Usb,
                ],
                ConfigPieceDiscriminants::NoWwUsb,
            )
    }

    pub(crate) fn is_rtt(&self) -> bool {
        self.pieces
            .iter()
            .any(|p| matches!(p, ConfigPiece::Rtt { .. }))
    }

    pub(crate) fn is_websocket(&self) -> bool {
        self.is_opted_in(
            &[
                ConfigPieceDiscriminants::WebSocketUrl,
                ConfigPieceDiscriminants::WebSocketUrlSource,
                ConfigPieceDiscriminants::WebSocket,
            ],
            ConfigPieceDiscriminants::NoWebSocket,
        )
    }

    pub(crate) fn is_udp(&self) -> bool {
        self.is_opted_in(
            &[
                ConfigPieceDiscriminants::UdpAddr,
                ConfigPieceDiscriminants::Udp,
            ],
            ConfigPieceDiscriminants::NoUdp,
        )
    }

    pub(crate) fn is_uart(&self) -> bool {
        #[cfg(feature = "uart")]
        let opt_in = [
            ConfigPieceDiscriminants::UartPort,
            ConfigPieceDiscriminants::UartStream,
        ];
        #[cfg(not(feature = "uart"))]
        let opt_in = [];
        self.is_opted_in(&opt_in, ConfigPieceDiscriminants::NoUart)
    }

    pub(crate) fn is_ipc(&self) -> bool {
        self.is_opted_in(
            &[
                ConfigPieceDiscriminants::IpcPath,
                ConfigPieceDiscriminants::HubApi,
                ConfigPieceDiscriminants::HubDevice,
                ConfigPieceDiscriminants::UsbOverIpc,
                ConfigPieceDiscriminants::UsbSimPath,
                ConfigPieceDiscriminants::Ipc,
            ],
            ConfigPieceDiscriminants::NoIpc,
        )
    }

    pub(crate) fn is_byte_stream(&self) -> bool {
        use ConfigPieceDiscriminants::{Command, TcpAddr};
        #[cfg(feature = "byte_stream")]
        let opt_in = [TcpAddr, Command, ConfigPieceDiscriminants::Stream];
        #[cfg(not(feature = "byte_stream"))]
        let opt_in = [TcpAddr, Command];
        self.is_opted_in(&opt_in, ConfigPieceDiscriminants::NoByteStream)
    }

    pub(crate) fn is_can(&self) -> bool {
        self.is_opted_in(
            &[ConfigPieceDiscriminants::Can],
            ConfigPieceDiscriminants::NoCan,
        )
    }

    pub(crate) fn is_in_process(&self) -> bool {
        self.is_opted_in(
            &[ConfigPieceDiscriminants::InProcessPath],
            ConfigPieceDiscriminants::NoInProcess,
        )
    }

    pub(crate) fn interfaces(&self) -> Vec<InterfaceKind> {
        let mut interfaces = vec![];
        if self.is_usb() {
            interfaces.push(InterfaceKind::Usb);
        }
        if self.is_websocket() {
            interfaces.push(InterfaceKind::WebSocket);
        }
        if self.is_udp() {
            interfaces.push(InterfaceKind::Udp);
        }
        if self.is_uart() {
            interfaces.push(InterfaceKind::Uart);
        }
        if self.is_ipc() {
            interfaces.push(InterfaceKind::Ipc);
        }
        if self.is_in_process() {
            interfaces.push(InterfaceKind::InProcess);
        }
        if self.is_rtt() {
            interfaces.push(InterfaceKind::Rtt);
        }
        if self.is_byte_stream() {
            interfaces.push(InterfaceKind::ByteStream);
        }
        if self.is_can() {
            interfaces.push(InterfaceKind::Can);
        }
        interfaces
    }

    fn is_opted_in(
        &self,
        opt_in: &[ConfigPieceDiscriminants],
        opt_out: ConfigPieceDiscriminants,
    ) -> bool {
        let find_rev = |d: &[ConfigPieceDiscriminants]| {
            self.pieces
                .iter()
                .rev()
                .enumerate()
                .find(|(_, p)| d.contains(&ConfigPieceDiscriminants::from(*p)))
                .map(|(idx, _)| idx)
        };
        let opted_out = find_rev(&[opt_out]);
        let opted_in = find_rev(opt_in);
        match (opted_out, opted_in) {
            (None, None) => false,
            (Some(_), None) => false,
            (None, Some(_)) => true,
            (Some(opted_out), Some(opted_in)) => opted_in < opted_out,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Some of the tests may seem silly, but filters can be created in device driver crates
    // and then altered by an end user.
    // Also user may depend on two driver crates, with one using e.g., only WebSocket and the other only USB.
    // In which case two interface features will be enabled and if not for this filter system,
    // it would break the mess with device selection process.
    /// Link setup takes a device on the client's line whatever its revision: on w0, the design line, too, where a
    /// different revision is then checked through the device's introspection data (EVO-41).
    #[test]
    fn any_revision_of_the_line_is_taken() {
        let version = FullVersionOwned::new("test_api".into(), VersionOwned::new(0, 1, 0));
        for (client, device, taken) in [
            ((0, 3), (0, 0), true),
            ((0, 3), (0, 9), true),
            ((0, 3), (1, 0), false),
            ((1, 2), (1, 5), true),
            ((1, 2), (0, 2), false),
        ] {
            let api = ClientApi::generated(version.clone(), WireVersion::new(client.0, client.1));
            let device = WireVersion::new(device.0, device.1);
            assert_eq!(
                api.for_device("test_api", Some(device)).is_some(),
                taken,
                "client {client:?}, device {device}"
            );
        }
    }

    /// The address that failed link setup leaves its list, in whichever list it is; the last one leaves nothing to race.
    #[test]
    fn without_address_leaves_the_rest_to_race() {
        let c = ClientConfig::new()
            .websocket_urls(["ws://a/ww", "ws://b/ww"])
            .in_process_paths(["p", "q"])
            .validate()
            .unwrap();
        let rest = c.without_address("ws://a/ww").expect("b is left");
        assert!(rest.pieces.iter().any(
            |p| matches!(p, ConfigPiece::WebSocketUrl { urls } if urls == &["ws://b/ww".to_owned()])
        ));
        let rest = rest.without_address("q").expect("p is left");
        assert!(rest.pieces.iter().any(
            |p| matches!(p, ConfigPiece::InProcessPath { paths } if paths == &["p".to_owned()])
        ));
        assert!(rest.without_address("ws://b/ww").is_none(), "nothing left");
        assert!(
            c.without_address("ws://other/ww").is_none(),
            "not in a list"
        );
    }

    #[test]
    fn link_setup_timeout_override() {
        let f = ClientConfig::new().usb().validate().unwrap();
        assert_eq!(f.link_setup_timeout_ms, None, "transport's default");
        let f = ClientConfig::new()
            .link_setup_timeout(Duration::from_secs(30))
            .validate()
            .unwrap();
        assert_eq!(f.link_setup_timeout_ms.map(|t| t.get()), Some(30_000));
        assert!(
            ClientConfig::new()
                .link_setup_timeout(Duration::ZERO)
                .validate()
                .is_err()
        );
    }

    #[test]
    fn peer_timeout_override() {
        let checked = |c: ClientConfig| c.validate().map(|f| f.peer_timeout);
        let set = |t| checked(ClientConfig::new().peer_timeout(t));
        assert_eq!(
            checked(ClientConfig::new()).unwrap(),
            Some(ww_client_core::PEER_TIMEOUT)
        );
        assert_eq!(set(None).unwrap(), None);
        let minute = Duration::from_secs(60);
        assert_eq!(set(Some(minute)).unwrap(), Some(Millis::new(60_000)));
        assert!(set(Some(Duration::from_secs(3))).is_err(), "a ping's pause");
    }

    #[test]
    fn rtt() {
        // device driver config (USB VID:PID of the device) re-used over RTT: USB is not tried
        let f = ClientConfig::new()
            .usb_id(UsbId::new(0xc0de, 0xcafe))
            .rtt("RP2040".into(), None)
            .usb_id(UsbId::new(0x1366, 0x0105))
            .validate()
            .unwrap();
        assert!(!f.is_usb());
        assert_eq!(f.interfaces(), vec![InterfaceKind::Rtt]);
    }

    #[test]
    fn usb() {
        let f = ClientConfig::new().validate().unwrap();
        assert!(!f.is_usb()); // unless opted-in, interface is not considered

        let f = ClientConfig::new()
            .usb_id(UsbId::new(0x1, 0x2))
            .usb()
            .validate()
            .unwrap();
        assert_eq!(
            f.pieces,
            vec![ConfigPiece::UsbId(UsbId::new(0x1, 0x2)), ConfigPiece::Usb]
        );
        assert!(f.is_usb());

        let f = ClientConfig::new().usb().validate().unwrap();
        assert_eq!(f.pieces, vec![ConfigPiece::Usb]);
        assert!(f.is_usb());

        let f = ClientConfig::new().usb().no_ww_usb().validate().unwrap();
        assert_eq!(f.pieces, vec![ConfigPiece::Usb, ConfigPiece::NoWwUsb]);
        assert!(!f.is_usb());

        let f = ClientConfig::new()
            .usb()
            .no_ww_usb()
            .usb()
            .validate()
            .unwrap();
        assert_eq!(
            f.pieces,
            vec![ConfigPiece::Usb, ConfigPiece::NoWwUsb, ConfigPiece::Usb]
        );
        assert!(f.is_usb());
    }

    fn device(serial: &str, label: &str, api: Option<(&str, &str)>) -> DeviceInfo {
        DeviceInfo {
            location: "usb 1-2 c0de:cafe".into(),
            manufacturer: "vhrd.tech".into(),
            product: "Blinky board".into(),
            serials: vec![serial.into()],
            user_label: label.into(),
            api: api.map(|(gid, version)| crate::ApiInfo {
                gid: gid.into(),
                version: semver::Version::parse(version).unwrap(),
                signature: ww_version::ApiHashOwned { hash: vec![] },
                short_name: None,
                board: None,
            }),
            usb: Some("usb:c0de:cafe@1-2".parse().unwrap()),
        }
    }

    #[test]
    fn matching_no_filters() {
        assert!(ClientConfig::new().usb().matches(&device("A1", "", None)));
    }

    #[test]
    fn matching_different_kinds_all_required() {
        let d = device("ABC123", "left", Some(("blinky_api", "0.1.2")));
        let c = ClientConfig::new()
            .implements_api("blinky_api".into(), VersionReq::parse("^0.1").unwrap())
            .serial_contains("c12".into());
        assert!(c.matches(&d));
        assert!(!c.clone().user_label_eq("right".into()).matches(&d));
        assert!(c.clone().user_label_eq("LEFT".into()).matches(&d));
        assert!(!c.clone().usb_id(UsbId::new(0x1234, 0xcafe)).matches(&d));
        assert!(c.clone().usb_path("1-2".parse().unwrap()).matches(&d));
        let wrong_version = ClientConfig::new()
            .implements_api("blinky_api".into(), VersionReq::parse("^0.2").unwrap());
        assert!(!wrong_version.matches(&d));
    }

    #[test]
    fn matching_same_kind_any() {
        let d = device("ABC123", "", None);
        let c = ClientConfig::new()
            .serial_eq("xyz".into())
            .serial_eq("abc123".into());
        assert!(c.matches(&d));
        assert!(!ClientConfig::new().serial_eq("abc".into()).matches(&d));
        assert!(
            ClientConfig::new()
                .product_contains("BLINKY".into())
                .matches(&d)
        );
        assert!(
            !ClientConfig::new()
                .manufacturer_contains("acme".into())
                .matches(&d)
        );
    }

    /// A command that lists USB devices and filters them must not act on one when the config names another device.
    #[test]
    fn a_device_key_of_the_hub_matches_no_usb_device() {
        let usb = device("ABC123", "", None);
        let c = ClientConfig::new().hub_device("ipc:/a.sock");
        assert!(!c.matches(&usb));
        let listed = DeviceInfo {
            location: "ipc:/a.sock".into(),
            usb: None,
            ..usb.clone()
        };
        assert!(c.matches(&listed));
        assert!(
            ClientConfig::new()
                .hub_device("usb:c0de:cafe:ABC123")
                .matches(&usb)
        );
    }
}
