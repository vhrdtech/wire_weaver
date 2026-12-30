//! A device the hub holds (SRV-29): one `wire_weaver_client` event loop to it, shared by every client's tunnel.
//!
//! Requests go from a client's tunnel straight to the event loop (`Command::Forward`, with a seq of the device's and a
//! tag that says whose they are), answers come back through the device's task, which puts the client's seq back on
//! them. Both hold the device's state while they decide and send, so the device gets commands in the order they were
//! decided. Streams are opened on the device by the first client and closed by the last, their data
//! goes to the clients that opened them; observed properties are merged from every client's settings; introspection
//! is fetched once and answered from the cache after.

use crate::locked::Locked;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tracing::{debug, info, warn};
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver_client::adopt::{HandoverOwned, LinkResidualOwned};
use wire_weaver_client::internal::{
    Adopted, Command, ForwardCheck, ForwardSink, ForwardTag, Forwarded,
};
use wire_weaver_client::ww_client_server::observe::{
    Budget, ObserveEntry, ObserveMode, ObserveRequestOwned,
};
use wire_weaver_client::ww_client_server::{Priority, Request, RequestKindOwned, StreamSideband};
use wire_weaver_client::ww_self::ApiBundleOwned;
use wire_weaver_client::{
    ClientConfig, ClientKind, ClientMeta, Commander, Overrun, UsbDevice, WwClient,
};
use ww_byte_stream::Status;
use ww_device::ww_link::Kind;

use crate::Hub;
use crate::arming::{self, ToClaims, ToldLevel};
use crate::bus::NodeHold;
use crate::claims::{self, Target};
use crate::envelope::{self, Op, Unsolicited};
use crate::forwards::{self, Fetched, ForwardRx, ForwardTx};
use crate::holds::{Acts, Asked, Done, Held, Holds, Listed, NotEnded, Standing};
use crate::tunnel::{Closing, DeviceLinkInfo, TunnelQueue};
use ww_client_server::target::{self, Access, Place, Unplaced};

/// A forwarded request whose answer doesn't come for this long is given up (its seq freed on the device): longer
/// than any client waits, as the hub doesn't know a call's own timeout.
const FORWARD_TIMEOUT: Duration = Duration::from_secs(600);

/// How long a lend waits for the device's event loop to let the device go.
const LEND_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a live move back (CLT-98) waits for the tunnel to forward what its program wrote before it paused.
const GIVE_BACK_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Asks of one client that wait for another client's answer (introspection, the open of one stream): as many as
/// `wire_weaver_client` lets wait itself. A client with more loses its tunnel (SRV-113).
const WAITING_MAX: usize = 1024;

/// The hub itself as the requester of an introspection fetch (for claims): no tunnel has this id.
const HUB_ITSELF: u32 = u32::MAX;

/// Whose the requests are that the hub sends without waiting for an answer: in no tunnel's [direct_tags].
const HUB_OWN: ForwardTag = ForwardTag::Unanswered(0);

/// What a tunnel needs of an open device.
#[derive(Clone)]
pub(crate) struct DeviceHandle {
    pub(crate) tx: mpsc::UnboundedSender<ToDevice>,
    pub(crate) info: Arc<DeviceLinkInfo>,
    pub(crate) device: Arc<Device>,
}

pub(crate) enum ToDevice {
    Join {
        id: u32,
        queue: Arc<TunnelQueue>,
    },
    Leave {
        id: u32,
    },
    /// `Registry::take`: keep it open without clients
    Keep,
    /// The device's API from its introspection data (fetched once, from the cache after), for claims (SRV-34);
    /// `None` when the device has none or it can't be read
    Bundle {
        reply: oneshot::Sender<Option<Arc<ApiBundleOwned>>>,
    },
    /// The hub exits: close the device now
    Close,
    /// Nothing: sent to have the device opened (a lent one returned)
    Open,
    /// Lent to a program outside the hub (SRV-32), or moved into the process of the program behind the tunnels
    /// (CLT-97): close the tunnels and the device, the tunnels told `why`, then answer how the hub held it. A lend
    /// closes the tunnels first, a move the device first, so its program opens it as soon as it hears.
    Lend {
        done: oneshot::Sender<claims::Lend>,
        why: Closing,
    },
    /// Give the device's live link to the program behind tunnel `tunnel` (CLT-98, `Claims::give_live`), once the
    /// tunnel forwarded the `written` messages its program wrote: the event loop pauses and lets go of the device, the
    /// tunnels close, the task ends. Or why it can't, the device going on.
    GiveBack {
        tunnel: u32,
        written: u64,
        done: oneshot::Sender<Result<GivenLink, String>>,
    },
    /// The ids of the device's tunnels, those that joined before this included
    Tunnels {
        reply: oneshot::Sender<Vec<u32>>,
    },
    /// The levels of the device that programs hold (SRV-118) or have armed (SRV-122)
    Levels {
        of: Listed,
        reply: oneshot::Sender<Vec<Held>>,
    },
    /// A person ends the hold `id`: the device hears that its holder is lost
    EndHold {
        id: u32,
        done: oneshot::Sender<Result<(), ww_hub_api::EndHoldErrorOwned>>,
    },
    /// A person stops the program that has armed the level `id`: the device hears it
    Disarm {
        id: u32,
        done: oneshot::Sender<Result<(), ww_hub_api::DisarmErrorOwned>>,
    },
    /// A program arms this level: its calls there through `tunnels` are read (SRV-122). The answer: whether one of them
    /// is open
    Tell {
        tunnels: Vec<u32>,
        level: ToldLevel,
        reply: oneshot::Sender<bool>,
    },
    /// Whether the device is steered changed (SRV-31): its linger is looked at again
    Recheck,
    /// A capture of the device began (SRV-64): its taps (`None` when the host couldn't make them) go on the device's
    /// links, it stays open while recorded
    Capture(
        Arc<dyn crate::HostCapture>,
        Option<wire_weaver_client::tap::TapSource>,
    ),
    /// This capture of the device ended: its taps come off, unless another capture took its place since
    Untap(Arc<dyn crate::HostCapture>),
}

/// A live link given back, see [ToDevice::GiveBack].
pub(crate) struct GivenLink {
    /// `HandoverOwned`, encoded
    pub(crate) handover: Vec<u8>,
    /// The tunnel's requests the device hasn't answered yet
    pub(crate) in_flight: Vec<ww_hub_api::SeqMap>,
}

/// The answer to [ToDevice::GiveBack] once the device's task ended.
fn given_link(
    gave: wire_weaver_client::internal::GaveBack,
    in_flight: Vec<ww_hub_api::SeqMap>,
) -> Result<GivenLink, String> {
    gave.handover
        .encode()
        .map(|handover| GivenLink {
            handover,
            in_flight,
        })
        .map_err(|e| format!("encoding the link: {e}"))
}

/// One slot per device key: whoever opens or closes the device holds it, so a tunnel joins either the running task or
/// a new one, never one that is about to end.
pub(crate) type Slot = Arc<tokio::sync::Mutex<Option<DeviceHandle>>>;

/// The event loop's client handle, nothing generated: the hub never links a device's API.
struct Raw(Commander);

impl WwClient for Raw {
    fn default_config() -> ClientConfig {
        ClientConfig::new()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Raw(cmd))
    }
}

/// Whether the hub knows how to reach a device by `key`'s scheme.
pub(crate) fn has_transport(key: &str) -> bool {
    config_for(key).is_some() || crate::bus::is_board(key)
}

/// How the hub reaches the device behind a key: `usb:<vid>:<pid>:<serial>[:<iface>]`,
/// `usb:<vid>:<pid>@<bus>-<ports>[:<iface>]` for a device without a serial number, `rtt:<probe serial>:<chip>`
/// (`holders::key_for`), `usbsim:<socket path>`, a simulated USB device on a local socket (`wire_weaver_client::usb_sim`), `inproc:<path>`, a device served in the hub's own process (`wire_weaver_client::in_process`:
/// tests, simulators hosted with the hub), or `ipc:<socket path>`, a device another process serves on a local socket
/// (`wire_weaver_client::local_socket::device`: a simulator, host-emulated firmware), which outlives the hub, or
/// `can:<bus>:<node>`, a node of a CAN bus attached in the hub's process (`wire_weaver_client::can`), the node id in
/// decimal. A board of a bus by its unique id (`can:<bus>:<32 hex digits>`) becomes such a key when it opens
/// (`bus::opened_as`).
fn config_for(key: &str) -> Option<ClientConfig> {
    let (scheme, rest) = key.split_once(':')?;
    let config = match scheme {
        "inproc" => ClientConfig::new().in_process_path(rest.to_string()),
        "ipc" => ClientConfig::new().ipc_path(rest.to_string()),
        "usbsim" => ClientConfig::new().usb_sim_path(rest.to_string()),
        "can" => {
            let (bus, node) = rest.rsplit_once(':')?;
            let node = wire_weaver_client::can::CanNodeId::new(node.parse().ok()?)?;
            ClientConfig::new().can(bus.to_string(), node)
        }
        "usb" => {
            // a holder's key ends in `:<iface>`, which a path doesn't take and a serial number stops before
            let device: UsbDevice = key
                .parse()
                .ok()
                .or_else(|| key.rsplit_once(':')?.0.parse().ok())?;
            let mut config = ClientConfig::new().usb_id(device.id);
            if let Some(serial) = &device.serial {
                let serial = serial.as_str();
                let serial = serial
                    .split_once(':')
                    .map_or(serial, |(serial, _iface)| serial);
                config = config.serial_eq(serial.to_string());
            }
            if let Some(path) = device.path {
                config = config.usb_path(path);
            }
            config
        }
        "rtt" => {
            // `rtt:<probe serial>:<chip>`; filters after `rtt` pick the probe. Needs `wire_weaver_client`'s `rtt`
            // feature, which `ww` has since TOOL-20: without it the open fails with a message that says so. The key
            // carries no ELF, so the hub scans RAM for the control block.
            let (probe, chip) = rest.split_once(':')?;
            ClientConfig::new()
                .rtt(chip.to_string(), None)
                .serial_eq(probe.to_string())
        }
        _ => return None,
    };
    // what the hub forwards was checked by its clients, and it never calls the device's API itself; it opens its
    // devices itself, never through a hub (CLT-39 would route it to itself); it steers their clocks with a sync of
    // its own (SRV-31), so the connection's own steering (CLT-46) stays off
    Some(
        config
            .traits_only()
            .hub(wire_weaver_client::hub::HubMode::Direct)
            .clock_sync(false)
            .holder_mode(wire_weaver_client::holders::Mode::Hub)
            .client_meta(ClientMeta::new().kind(ClientKind::Hub).program("ww hub")),
    )
}

/// The device behind `key` with the tunnel `id` joined: the task the hub runs for it, or a new one if the hub doesn't
/// hold it yet. The preamble's answer when it can't.
pub(crate) async fn join(
    hub: &Arc<Hub>,
    key: &str,
    id: u32,
    queue: &Arc<TunnelQueue>,
) -> Result<DeviceHandle, Status> {
    let slot = hub.device_slot(key);
    let mut guard = slot.lock().await;
    if let Some(handle) = guard.as_ref()
        && handle
            .tx
            .send(ToDevice::Join {
                id,
                queue: queue.clone(),
            })
            .is_ok()
    {
        return Ok(handle.clone());
    }
    if hub.lent_to(key).is_some() {
        return Err(Status::Lent);
    }
    // spirit-level: allow(lock-held-across) the slot's async lock is held until the device's task is in it, so one task opens a device; the send is an unbounded channel's and never waits
    let handle = open(hub, key, slot.clone()).await?;
    let _ = handle.tx.send(ToDevice::Join {
        id,
        queue: queue.clone(),
    });
    *guard = Some(handle.clone());
    Ok(handle)
}

/// Opens the device and starts its task, which ends after [crate::HubConfig::linger] without tunnels.
pub(crate) async fn open(hub: &Arc<Hub>, key: &str, slot: Slot) -> Result<DeviceHandle, Status> {
    // a node's bus stays until its device's task holds it itself
    let _bus = NodeHold::take(hub, key).await;
    let Some(at) = crate::bus::opened_as(hub, key).await else {
        debug!("ww hub: no board of {key} answers");
        return Err(Status::UnknownDevice);
    };
    let Some(config) = config_for(&at).map(|c| c.resolver(hub.resolver)) else {
        debug!("ww hub: no transport for device key {key:?}");
        return Err(Status::UnknownDevice);
    };
    // recorded from the link's first frame
    let capture = hub.captures.as_ref().and_then(|c| c.of_device(key));
    let config = match capture.as_ref().and_then(|cap| hub.tap_source(cap)) {
        Some(source) => config.tap(source),
        None => config,
    };
    let cmd = match wire_weaver_client::PreparedConnection::<Raw>::new(config)
        .connect()
        .await
    {
        Ok(Raw(cmd)) => cmd,
        Err(e) => {
            let e = format!("{e:#}");
            warn!("ww hub: opening {key} failed: {e}");
            return Err(if e.contains("already open by another") {
                Status::HeldElsewhere
            } else {
                Status::UnknownDevice
            });
        }
    };
    let (router, routes, sink) = wiring();
    cmd.send(Command::ForwardSink {
        sink: Box::new(router),
    })
    .await
    .map_err(|_| Status::UnknownDevice)?;
    start(hub, key, slot, cmd, routes, sink, |state| {
        state.set_capture(capture)
    })
    .await
    .ok_or(Status::UnknownDevice)
}

/// Opens the device going on with a direct holder's live link (CLT-44): the holder's tunnel `tunnel` is joined
/// already, with its streams, observed levels and requests in flight, whose answers go into `queue`.
pub(crate) async fn adopt(
    hub: &Arc<Hub>,
    handover: HandoverOwned,
    slot: Slot,
    tunnel: u32,
    queue: Arc<TunnelQueue>,
) -> Result<DeviceHandle, String> {
    let HandoverOwned {
        key, link, medium, ..
    } = handover;
    let key = key.as_str();
    let config = config_for(key)
        .ok_or_else(|| format!("no transport for {key}"))?
        .resolver(hub.resolver);
    let capture = hub.captures.as_ref().and_then(|c| c.of_device(key));
    let config = match capture.as_ref().and_then(|cap| hub.tap_source(cap)) {
        Some(source) => config.tap(source),
        None => config,
    };
    // the event loop goes on with the link; the medium that opens the device by its key reads what its kind left
    let adopted = Adopted::new(
        &link,
        medium,
        |seq| direct_tag(tunnel, seq),
        FORWARD_TIMEOUT,
    )?;
    // the device answers the program's requests in flight in the first frames: their tunnel and the router are in
    // place before the event loop reads
    let (router, routes, sink) = wiring();
    routes.tunnels.locked().insert(tunnel, queue.clone());
    let cmd = match wire_weaver_client::PreparedConnection::<Raw>::new(config)
        .adopt(adopted, Box::new(router))
        .await
    {
        Ok(Raw(cmd)) => cmd,
        Err(e) => {
            let e = format!("{e:#}");
            warn!("ww hub: adopting {key} failed: {e}");
            return Err(e);
        }
    };
    let LinkResidualOwned {
        streams, observed, ..
    } = link;
    start(hub, key, slot, cmd, routes, sink, move |state| {
        state.set_capture(capture);
        state.tunnels.insert(tunnel, queue);
        for path in streams {
            state.streams.insert(
                path,
                Stream {
                    subs: vec![tunnel],
                    ..Default::default()
                },
            );
        }
        for request in observed {
            if let Op::Observe(path, cfg) = envelope::classify(&request) {
                state.stamp += 1;
                let stamp = state.stamp;
                state
                    .observed
                    .entry(path)
                    .or_default()
                    .apply(tunnel, &cfg, stamp);
            }
        }
    })
    .await
    .ok_or_else(|| "the device's event loop is gone".to_string())
}

/// The [Router] for a device's event loop, the tunnels it routes to, and what it passes to the device's task.
fn wiring() -> (Router, Arc<Routes>, ForwardRx) {
    let (sink_tx, sink) = forwards::queue();
    let routes = Arc::new(Routes::default());
    let router = Router {
        routes: routes.clone(),
        task: sink_tx,
    };
    (router, routes, sink)
}

/// Starts the task of a device opened with `cmd`, whose event loop forwards to the [Router] of `routes` and `sink`
/// ([wiring]), its state set up by `init`.
async fn start(
    hub: &Arc<Hub>,
    key: &str,
    slot: Slot,
    cmd: Commander,
    routes: Arc<Routes>,
    sink: ForwardRx,
    init: impl FnOnce(&mut State),
) -> Option<DeviceHandle> {
    info!(
        "ww hub: opened {key}: {:?}",
        cmd.device_api_info().user_api_version
    );
    crate::can_nodes::opened(hub, key, &cmd.device_api_info());
    let info = Arc::new(DeviceLinkInfo::new(cmd.device_api_info().clone()));
    let (tx, rx) = mpsc::unbounded_channel();
    let mut state = State {
        tunnels: BTreeMap::new(),
        next_tag: 1,
        pending: HashMap::new(),
        streams: HashMap::new(),
        holds: Arc::default(),
        observed: HashMap::new(),
        introspect: Introspect::None,
        api: Arc::default(),
        bundle_waiters: vec![],
        key: key.to_string(),
        resolver: hub.resolver,
        keep: false,
        stamp: 0,
        routes,
        out: vec![],
        capture: None,
    };
    init(&mut state);
    let device = Arc::new(Device {
        holds: state.holds.clone(),
        state: tokio::sync::Mutex::new(state),
        cmd,
        key: key.to_string(),
        hub: hub.clone(),
    });
    let task = Task {
        key: key.to_string(),
        hub: hub.clone(),
        device: device.clone(),
        _bus: NodeHold::take(hub, key).await,
    };
    hub.device_opened(key);
    crate::sync::start(hub, key, device.clone(), &tx);
    tokio::spawn(task.run(rx, sink, slot, tx.clone()));
    Some(DeviceHandle { tx, info, device })
}

/// Tags of plain requests carry whose they are: this bit, the tunnel (31 bits) and the client's seq. Their answers go
/// from the event loop's receive task straight into the client's queue ([Router]), no task in between.
const DIRECT: u64 = 1 << 63;

fn direct_tag(tunnel: u32, seq: u32) -> u64 {
    DIRECT | (u64::from(tunnel & 0x7FFF_FFFF) << 32) | u64::from(seq)
}

/// The tags of a client's own requests: seq 0 for the ones without an answer.
fn direct_tags(tunnel: u32) -> std::ops::RangeInclusive<u64> {
    direct_tag(tunnel, 0)..=direct_tag(tunnel, u32::MAX)
}

/// What [Router] needs to put answers into the clients' queues on its own: a copy of the device's tunnels.
#[derive(Default)]
struct Routes {
    tunnels: Mutex<BTreeMap<u32, Arc<TunnelQueue>>>,
    /// The client whose loopback messages went out last, 0 for none
    loopback_owner: std::sync::atomic::AtomicU32,
    /// Echoes that client asked for and didn't get yet: the device's others go nowhere (SRV-113)
    loopback_owed: std::sync::atomic::AtomicU64,
    /// The device went past a bound: the tunnels hear it as the reason
    overrun: std::sync::atomic::AtomicBool,
    /// The device's capture (SRV-64): told which client each forwarded request is, as it goes out
    capture: std::sync::RwLock<Option<Arc<dyn crate::HostCapture>>>,
    /// While captured: the client and seq of requests forwarded with a counted tag (stream opens, introspection),
    /// until they go out
    tagged: Mutex<HashMap<u64, (u32, u32)>>,
}

impl Routes {
    fn queue(&self, tunnel: u32) -> Option<Arc<TunnelQueue>> {
        self.tunnels.locked().get(&tunnel).cloned()
    }

    /// Client `id` asks the device for `repeat` echoes, in place of whoever asked before.
    fn loopback_asked(&self, id: u32, repeat: u32) {
        if self.loopback_owner.swap(id, Ordering::Relaxed) != id {
            self.loopback_owed.store(0, Ordering::Relaxed);
        }
        self.loopback_owed
            .fetch_add(u64::from(repeat), Ordering::Relaxed);
    }

    /// The queue the next echo of the device goes to, if a client waits for one.
    fn loopback_queue(&self) -> Option<Arc<TunnelQueue>> {
        self.loopback_owed
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |owed| {
                owed.checked_sub(1)
            })
            .ok()?;
        self.queue(self.loopback_owner.load(Ordering::Relaxed))
    }

    fn tagged(&self) -> std::sync::MutexGuard<'_, HashMap<u64, (u32, u32)>> {
        self.tagged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Whether `capture` is the device's capture now: a word about another one (ended since, or replaced) changes
/// nothing.
pub(crate) fn is_current(
    current: &Option<Arc<dyn crate::HostCapture>>,
    capture: &Arc<dyn crate::HostCapture>,
) -> bool {
    current.as_ref().is_some_and(|c| Arc::ptr_eq(c, capture))
}

/// The device's event loop forwards here, on its receive task: answers to plain requests and loopback echoes go
/// into the client's queue right away, the rest (answers the hub looks at, stream data, property updates) to the
/// device's task. Dropped with the event loop, which ends the task's channel: the device is gone.
struct Router {
    routes: Arc<Routes>,
    task: ForwardTx,
}

impl ForwardSink for Router {
    fn sent(&mut self, tag: u64, seq: wire_weaver_client::SeqTy) {
        let capture = self
            .routes
            .capture
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(capture) = capture.as_ref() else {
            return;
        };
        let (client, client_seq) = match tag & DIRECT != 0 {
            true => (((tag >> 32) as u32) & 0x7FFF_FFFF, tag as u32),
            false => match self.routes.tagged().remove(&tag) {
                Some(owner) => owner,
                None => return,
            },
        };
        let map = ww_tap::ClientMap {
            client: UNib32(client),
            client_seq: UNib32(client_seq),
            device_seq: UNib32(seq),
        };
        // on the device's event loop: a host that panics loses this map, never the device
        let _ = crate::captures::host("client_map", || capture.client_map(map));
    }

    fn overrun(&mut self, _: &Overrun) {
        self.routes.overrun.store(true, Ordering::Relaxed);
    }

    fn forward(&mut self, forwarded: Forwarded) -> Result<(), Overrun> {
        match forwarded {
            Forwarded::Reply { tag, event, .. } if tag & DIRECT != 0 => {
                let (tunnel, seq) = (((tag >> 32) as u32) & 0x7FFF_FFFF, tag as u32);
                if let Some(queue) = self.routes.queue(tunnel)
                    && let Some((_, rest)) = envelope::split_seq(&event)
                {
                    queue.push(Kind::Data2, envelope::with_seq(seq, rest));
                }
            }
            // the client times out on its own
            Forwarded::Failed { tag, .. } if tag & DIRECT != 0 => {}
            Forwarded::Loopback(payload) => {
                if let Some(queue) = self.routes.loopback_queue() {
                    queue.push(Kind::DeviceLoopback, payload);
                }
            }
            other => return self.task.push(other),
        }
        Ok(())
    }
}

/// Whose request a forwarded one is, and what the hub does with its answer besides passing it on.
struct Pending {
    tunnel: u32,
    seq: u32,
    purpose: Purpose,
}

enum Purpose {
    /// The client's own: dropped when it leaves with a hold open and the request still waits
    Plain,
    /// Changes what the device sends to all clients: goes out even when its client left
    Shared,
    /// About a hold: the answer says whether it is open
    Hold(Asked),
    /// Opens the stream at the path: the first client's, others are answered with its answer
    StreamOpen(Vec<u32>),
    Introspect,
}

/// A stream at one path, opened on the device.
#[derive(Default)]
struct Stream {
    /// Clients that opened it, in order: the first one's acknowledgements and resend requests go to the device
    subs: Vec<u32>,
    /// The device's answer to the open (after its seq), for the clients that open it later
    opened: Option<Vec<u8>>,
    /// An open is on its way to the device
    opening: bool,
    /// Opens that wait for its answer: client and request
    waiting: Vec<(u32, Vec<u8>)>,
}

/// Observed properties of one trait level: what each client asked for.
#[derive(Default)]
struct Level {
    /// Per client: settings by resource index, with when they were set (the later setting of a property wins)
    entries: BTreeMap<u32, BTreeMap<u32, (u64, ObserveEntry)>>,
    budgets: BTreeMap<u32, Option<Budget>>,
}

impl Level {
    fn apply(&mut self, tunnel: u32, cfg: &ObserveRequestOwned, stamp: u64) {
        let own = self.entries.entry(tunnel).or_default();
        if !cfg.patch {
            own.clear();
        }
        for e in &cfg.entries {
            if matches!(e.mode, ObserveMode::Off) {
                own.remove(&e.index.get().0);
            } else {
                own.insert(e.index.get().0, (stamp, *e));
            }
        }
        if own.is_empty() {
            self.entries.remove(&tunnel);
            self.budgets.remove(&tunnel);
        } else {
            self.budgets.insert(tunnel, cfg.budget);
        }
    }

    fn remove(&mut self, tunnel: u32) -> bool {
        self.budgets.remove(&tunnel);
        self.entries.remove(&tunnel).is_some()
    }

    /// Every client's properties, each with its latest setting, the largest budget asked for.
    fn merged(&self) -> ObserveRequestOwned {
        let mut merged: BTreeMap<u32, (u64, ObserveEntry)> = BTreeMap::new();
        for own in self.entries.values() {
            for (index, (stamp, e)) in own {
                match merged.get(index) {
                    Some((s, _)) if s > stamp => {}
                    _ => {
                        merged.insert(*index, (*stamp, *e));
                    }
                }
            }
        }
        ObserveRequestOwned {
            entries: merged.into_values().map(|(_, e)| e).collect(),
            patch: false,
            budget: self.budgets.values().flatten().copied().max(),
        }
    }

    fn tunnels(&self) -> impl Iterator<Item = u32> + '_ {
        self.entries.keys().copied()
    }
}

/// The device's API, see [State::api].
enum Api {
    /// Decoded, or no introspection data cached to decode
    Known(Option<Arc<ApiBundleOwned>>),
    /// The task that decodes it on a blocking thread
    Decoding(tokio::task::JoinHandle<Option<Arc<ApiBundleOwned>>>),
}

/// Whether a client's request may go to the device, see [Device::refused].
enum Verdict {
    Go,
    /// Another program's claim refuses it: the answer, with the request's seq
    Refused(u32, Vec<u8>),
    /// The device's API decides it, and its decode runs
    Decode(tokio::task::JoinHandle<Option<Arc<ApiBundleOwned>>>),
}

enum Introspect {
    None,
    /// Asked the device for a client (`requester`, with its seq): the answers so far (after their seq), the request,
    /// and clients that wait. A client asks with seq 0 and takes the stream data at the root path, which carries the
    /// request's seq.
    Fetching {
        events: Fetched,
        request: Vec<u8>,
        requester: (u32, u32),
        waiting: Vec<(u32, u32)>,
    },
    /// Every event of the answer, after its seq
    Cached(Vec<Vec<u8>>),
}

struct State {
    tunnels: BTreeMap<u32, Arc<TunnelQueue>>,
    next_tag: u64,
    pending: HashMap<u64, Pending>,
    streams: HashMap<Vec<u32>, Stream>,
    /// Taken through the hub, ended when their program is gone. Shared with [Device]
    holds: Arc<Mutex<Holds>>,
    observed: HashMap<Vec<u32>, Level>,
    introspect: Introspect,
    /// The device's API decoded from the cached introspection data, once someone needed it (SRV-34), see
    /// [State::api]
    api: Arc<tokio::sync::OnceCell<Option<Arc<ApiBundleOwned>>>>,
    /// Asked for the API while the introspection data is on its way
    bundle_waiters: Vec<oneshot::Sender<Option<Arc<ApiBundleOwned>>>>,
    /// The device's key, for messages
    key: String,
    /// [HubConfig::resolver](crate::HubConfig::resolver), to decode the introspection data with
    resolver: &'static wire_weaver_client::snapshots::Resolver,
    /// `Registry::take`: no linger
    keep: bool,
    /// Orders observe settings
    stamp: u64,
    /// The tunnels again, for [Router]
    routes: Arc<Routes>,
    /// Commands for the event loop, decided with the state held and sent before it is let go: the device gets them
    /// in the order they were decided
    out: Vec<Command>,
    /// The device's capture (SRV-64): tapped, kept open
    capture: Option<Arc<dyn crate::HostCapture>>,
}

/// An open device: its state, shared by its tunnels (requests) and its task (answers, joins and leaves).
pub(crate) struct Device {
    state: tokio::sync::Mutex<State>,
    /// The state's, for a claim: it must not wait for the state, which a request keeps while the device takes nothing.
    /// Taken before the hub's state
    holds: Arc<Mutex<Holds>>,
    pub(crate) cmd: Commander,
    key: String,
    hub: Arc<Hub>,
}

/// The path from the device's root to `place`, `None` for a trait the API in `bundle` doesn't have.
fn path_of(place: &Place, bundle: Option<&ApiBundleOwned>) -> Option<Vec<u32>> {
    match place {
        Place::Absolute(path) => Some(path.clone()),
        Place::Trait(trait_ref, from_trait) => {
            let mut path = bundle?.trait_path(|level, bundle| {
                trait_ref.matches(
                    level.crate_name(bundle).ok(),
                    &level.trait_name,
                    level.compact_id.map(|c| c.0),
                )
            })?;
            path.extend(from_trait);
            Some(path)
        }
    }
}

/// What a request to `place` reaches, `multi`: several resources under it.
fn claims_target(place: &Place, multi: bool, bundle: Option<&ApiBundleOwned>) -> Target {
    match (path_of(place, bundle), multi) {
        (Some(path), false) => Target::At(path),
        (Some(path), true) => Target::Under(path),
        (None, _) => Target::Anywhere,
    }
}

impl Device {
    /// Runs `claim` with the holds a claim has to respect (SRV-118). No request passes meanwhile, so a hold asked for
    /// at the same time comes before the claim or is refused by it.
    pub(crate) fn with_holds<R>(
        &self,
        bundle: Option<&ApiBundleOwned>,
        claim: impl FnOnce(&[Standing]) -> R,
    ) -> R {
        let holds = self.holds.locked();
        claim(&holds.standing(|place| path_of(place, bundle)))
    }

    // spirit-level: allow(lock-held-across) the async state lock keeps requests in seq order into the event loop: seq is assigned and the request sent under one guard
    /// A client's request: forwarded with a seq of the device's, or answered by the hub. Straight from the client's
    /// tunnel to the event loop, no task in between. `last` of what the client wrote at once: the device gets the
    /// batch now, with the flush right behind the request, so the event loop takes both in one go.
    pub(crate) async fn request(&self, id: u32, bytes: Vec<u8>, last: bool) -> Result<(), ()> {
        let mut state = self.state.lock().await;
        let mut decoded = None;
        let mut asked = None;
        loop {
            // no claim comes between the look at the claims and the note of a hold
            let verdict = {
                let mut holds = self.holds.locked();
                let verdict = if let Some(seq) = holds.late_arming(id, &bytes) {
                    Verdict::Refused(seq, arming::late_reply(seq))
                } else if holds.is_pinging(id, &bytes) {
                    Verdict::Go
                } else {
                    self.refused(&state, id, &bytes, holds.arms(id, &bytes), decoded.take())
                };
                if matches!(verdict, Verdict::Go) {
                    asked = holds.sent(id, &bytes);
                }
                verdict
            };
            match verdict {
                Verdict::Go => break,
                Verdict::Refused(seq, reply) => {
                    if seq != 0
                        && let Some(queue) = state.tunnels.get(&id)
                    {
                        queue.push(Kind::Data2, reply);
                    }
                    return Ok(());
                }
                // the lock is let go meanwhile: this tunnel's next request waits for this one, its order holds
                Verdict::Decode(decoding) => {
                    drop(state);
                    decoded = Some(decoding.await.ok().flatten());
                    state = self.state.lock().await;
                }
            }
        }
        state.noted_request(id, bytes, asked)?;
        self.send_out(&mut state, false).await?;
        self.flush_if(last).await
    }

    /// Whether another program's claim refuses a client's request (SRV-34). When the device's API decides it and is
    /// not decoded yet, the verdict is its decode: the caller awaits it without the state lock and asks again with
    /// what it gave in `decoded`. `arms`: the level the request arms.
    fn refused(
        &self,
        state: &State,
        id: u32,
        bytes: &[u8],
        arms: Option<&[u32]>,
        decoded: Option<Option<Arc<ApiBundleOwned>>>,
    ) -> Verdict {
        let owner = {
            let hub = self.hub.state.locked();
            if !hub.claims.any_on(&self.key) || crate::holds::is_holders_own(bytes) {
                return Verdict::Go;
            }
            crate::owner_of(&hub, id)
        };
        let Some((seq, _)) = envelope::split_seq(bytes) else {
            return Verdict::Go;
        };
        let (access, target) = match target::target(bytes) {
            Ok(t) if t.access == Access::Introspect => return Verdict::Go,
            Ok(target::Target {
                access,
                place,
                multi,
                ..
            }) => {
                let bundle = match decoded {
                    Some(bundle) => bundle,
                    None => match state.api() {
                        Api::Known(bundle) => bundle,
                        Api::Decoding(decoding) => return Verdict::Decode(decoding),
                    },
                };
                let target = claims_target(&place, multi, bundle.as_deref());
                let call = Some(&target).filter(|_| access == Access::Call);
                match call.and_then(|call| arming::to_claims(arms, call, bundle.as_deref())) {
                    Some(ToClaims::Own) => return Verdict::Go,
                    Some(ToClaims::Arms(level)) => (access, level),
                    None => (target.access_seen(access, bundle.as_deref()), target),
                }
            }
            // a newer envelope than this build: it can't be placed, so not past a claim
            Err(Unplaced::Unreadable | Unplaced::NoResource) => (Access::Call, Target::Anywhere),
        };
        let by = {
            let mut hub = self.hub.state.locked();
            let expired = hub.claims.expire(Instant::now());
            let by = hub
                .claims
                .refusing(&self.key, &owner, &target, access)
                .map(|c| c.by());
            drop(hub);
            self.hub.claims_released(&expired);
            by
        };
        let Some(by) = by else {
            return Verdict::Go;
        };
        debug!(
            "ww hub: {} refused for client {id}: in use by {by}",
            self.key
        );
        Verdict::Refused(seq, claims::in_use_reply(&by, seq))
    }

    /// The device's API, if its introspection data went through the hub already.
    pub(crate) async fn known_api(&self) -> Option<Arc<ApiBundleOwned>> {
        let api = self.state.lock().await.api();
        match api {
            Api::Known(bundle) => bundle,
            Api::Decoding(decoding) => decoding.await.ok().flatten(),
        }
    }

    // spirit-level: allow(lock-held-across) the async state lock keeps requests in seq order into the event loop: seq is assigned and the request sent under one guard
    pub(crate) async fn loopback(
        &self,
        id: u32,
        repeat: u32,
        seq: u32,
        data: Vec<u8>,
        last: bool,
    ) -> Result<(), ()> {
        let mut state = self.state.lock().await;
        state.routes.loopback_asked(id, repeat);
        state.send(Command::ForwardLoopback { repeat, seq, data })?;
        self.send_out(&mut state, false).await?;
        self.flush_if(last).await
    }

    /// The client flushed: so does the hub.
    async fn flush_if(&self, last: bool) -> Result<(), ()> {
        match last {
            true => self.cmd.send(Command::ForwardFlush).await.map_err(|_| ()),
            false => Ok(()),
        }
    }

    /// Hands what `state` queued to the event loop. Forwarded requests wait there for a flush: a client's for the
    /// end of its batch (`last`), the hub's own (`flush`) go out at once.
    async fn send_out(&self, state: &mut State, flush: bool) -> Result<(), ()> {
        let sent = !state.out.is_empty();
        for cmd in state.out.drain(..) {
            self.cmd.send(cmd).await.map_err(|_| ())?;
        }
        if flush && sent {
            self.cmd.send(Command::ForwardFlush).await.map_err(|_| ())?;
        }
        Ok(())
    }
}

/// The task of an open device: answers and events from the event loop, tunnels joining and leaving, linger.
struct Task {
    key: String,
    hub: Arc<Hub>,
    device: Arc<Device>,
    /// A node's bus, let go after the device is closed
    _bus: Option<NodeHold>,
}

impl Task {
    async fn run(
        self,
        mut rx: mpsc::UnboundedReceiver<ToDevice>,
        mut sink: ForwardRx,
        slot: Slot,
        tx: mpsc::UnboundedSender<ToDevice>,
    ) {
        drop(tx);
        // read without the state's lock: a request that the device doesn't take holds it
        let routes = self.device.state.lock().await.routes.clone();
        let mut idle_since = Some(Instant::now());
        // the slot no longer names this task
        let mut released = false;
        // the registry knows that the device is closed
        let mut told = false;
        let mut keep = false;
        // lent out (SRV-32): who waits for the device to be closed
        let mut lend = None;
        // given back live (CLT-98): to whom, and the event loop's answer
        let mut given = None;
        loop {
            // a steered device lingers longer (SRV-31), maybe forever
            let linger = self.hub.linger_for(&self.key);
            let linger_at = idle_since
                .filter(|_| !keep)
                .and_then(|t| linger.map(|l| t + l));
            let timer = async {
                match linger_at {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                msg = rx.recv() => {
                    let Some(msg) = msg else { break };
                    if let ToDevice::Lend { done, why } = msg {
                        // the hub took the handle out of the slot already
                        released = true;
                        rx.close();
                        lend = Some((done, why));
                        break;
                    }
                    if let ToDevice::GiveBack { tunnel, written, done } = msg {
                        match self.give_back(tunnel, written).await {
                            Ok(gave) => {
                                // the hub takes the handle out of the slot once answered
                                released = true;
                                rx.close();
                                given = Some((done, tunnel, gave));
                                break;
                            }
                            Err(why) => _ = done.send(Err(why)),
                        }
                        continue;
                    }
                    let mut state = self.device.state.lock().await;
                    if let ToDevice::Leave { id } = &msg
                        && self.hub.is_exiting()
                    {
                        // its program goes on through the next hub: a restart or a handover ends no hold
                        state.holds.locked().handed_on(*id);
                    }
                    let r = state.on_message(msg);
                    if self.device.send_out(&mut state, true).await.is_err() || r.is_err() {
                        break;
                    }
                    let tunnels = state.tunnels.len();
                    // recorded: open while the capture lasts
                    keep = state.keep || state.capture.is_some();
                    drop(state);
                    self.hub.tunnels_changed(&self.key, tunnels);
                    idle_since = match tunnels == 0 {
                        true => idle_since.or(Some(Instant::now())),
                        false => None,
                    };
                }
                fwd = sink.recv() => match fwd {
                    Some(fwd) => {
                        let mut state = self.device.state.lock().await;
                        if let Err(overrun) = state.on_forwarded(fwd) {
                            warn!("ww hub: {}: the device {overrun}, closing it", self.key);
                            routes.overrun.store(true, Ordering::Relaxed);
                            break;
                        }
                        if self.device.send_out(&mut state, true).await.is_err() {
                            break;
                        }
                    }
                    None => {
                        info!("ww hub: {} is gone", self.key);
                        break;
                    }
                },
                _ = timer => {
                    // nobody may join while it closes: a tunnel waiting for the slot opens it anew after
                    let mut guard = slot.lock().await;
                    if !rx.is_empty() {
                        continue;
                    }
                    rx.close();
                    released = true;
                    debug!("ww hub: closing {} after {linger:?} without clients", self.key);
                    // the slot is free once the device is: an open before that meets the hub's own hold on it
                    self.let_go().await;
                    // told while the slot is taken: after it, this would strike out the next open
                    self.hub.device_closed(&self.key);
                    told = true;
                    *guard = None;
                    break;
                }
            }
        }
        // the device is gone, or closed: tunnels that joined meanwhile learn it too
        let overrun = routes.overrun.load(Ordering::Relaxed);
        if !released {
            let mut guard = slot.lock().await;
            if overrun {
                // the hub's own bound: the event loop still runs
                // spirit-level: allow(lock-held-across) the slot is held until the device is closed, so the next tunnel opens it anew; the wait has a timeout
                self.let_go().await;
            }
            *guard = None;
            rx.close();
        }
        let why = match given {
            Some(_) => Some(Closing::Moved),
            None => match &lend {
                Some((_, why)) => Some(*why),
                None => overrun.then_some(Closing::Overrun),
            },
        };
        // answers the event loop routed before it gave the link: the program reads them before the tunnel's end
        let in_flight = match &given {
            Some((_, tunnel, gave)) => self.routed(&mut sink, *tunnel, &gave.forwards).await,
            None => vec![],
        };
        // a move closes the device first: its program opens it when its tunnel closes
        if why == Some(Closing::Moved) && given.is_none() {
            self.let_go().await;
        }
        let close = |queue: &TunnelQueue| match why {
            Some(why) => queue.close_for(why),
            None => queue.close(),
        };
        while let Ok(msg) = rx.try_recv() {
            match msg {
                ToDevice::Join { queue, .. } => close(&queue),
                // a lend that came after another close: the device is closed
                ToDevice::Lend { done, .. } => _ = done.send(claims::Lend::default()),
                ToDevice::GiveBack { done, .. } => _ = done.send(Err("the device closed".into())),
                _ => {}
            }
        }
        for queue in routes.tunnels.locked().values() {
            close(queue);
        }
        if let Some((done, _, gave)) = given {
            self.hub.device_closed(&self.key);
            _ = done.send(given_link(gave, in_flight));
            return;
        }
        if let Some((done, why)) = lend {
            if why == Closing::Lent {
                // the other program opens the device right after
                self.let_go().await;
            }
            self.hub.device_closed(&self.key);
            let _ = done.send(claims::Lend { reopen: true, keep });
            return;
        }
        if !told {
            self.hub.device_closed(&self.key);
        }
    }

    /// Routes the answers the event loop received before it gave the link (CLT-98), so the program reads them before
    /// its tunnel's end, and gives which of `forwards` are tunnel `tunnel`'s.
    async fn routed(
        &self,
        sink: &mut ForwardRx,
        tunnel: u32,
        forwards: &[(u32, u64)],
    ) -> Vec<ww_hub_api::SeqMap> {
        let mut state = self.device.state.lock().await;
        while let Some(fwd) = sink.try_recv() {
            // no introspection data is on its way (`give_back`), all that can go past a bound here
            if state.on_forwarded(fwd).is_err() {
                break;
            }
        }
        state.in_flight_of(tunnel, forwards)
    }

    /// Gives the live link (CLT-98) once tunnel `tunnel` forwarded the `written` messages its program wrote: the
    /// event loop pauses, lets go of the device and exits.
    async fn give_back(
        &self,
        tunnel: u32,
        written: u64,
    ) -> Result<wire_weaver_client::internal::GaveBack, String> {
        let state = self.device.state.lock().await;
        let queue = state.tunnels.get(&tunnel).cloned();
        let fetching = matches!(state.introspect, Introspect::Fetching { .. });
        drop(state);
        let Some(queue) = queue else {
            return Err(format!("no tunnel {tunnel}"));
        };
        if fetching {
            return Err("the device's introspection data is on its way".into());
        }
        let mut handed = queue.handed();
        let waited =
            tokio::time::timeout(GIVE_BACK_READ_TIMEOUT, handed.wait_for(|n| *n >= written))
                .await
                .map(|r| r.map(drop));
        match waited {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(format!("the tunnel closed: {e}")),
            Err(e) => {
                return Err(format!(
                    "the tunnel read {} of {written} messages: {e}",
                    *handed.borrow()
                ));
            }
        }
        let (done_tx, gave) = oneshot::channel();
        self.device
            .cmd
            .send(Command::GiveBack { done_tx })
            .await
            .map_err(|e| format!("the device's event loop is gone: {e}"))?;
        gave.await
            .map_err(|e| format!("the device's event loop is gone: {e}"))?
    }

    /// Ends the device's event loop and waits until it let the device go, for the next one to open it.
    async fn let_go(&self) {
        let (cmd, closed) =
            Command::disconnect_and_exit(wire_weaver::DisconnectReason::RequestByUser);
        // a device that reads nothing may leave no room for the command either
        let closing = async {
            if self.device.cmd.send(cmd).await.is_ok() {
                _ = closed.await;
            }
        };
        if tokio::time::timeout(LEND_CLOSE_TIMEOUT, closing)
            .await
            .is_err()
        {
            warn!(
                "ww hub: {} not closed within {LEND_CLOSE_TIMEOUT:?}",
                self.key
            );
        }
    }
}

/// Decodes a device's introspection data `bytes` on a blocking thread.
async fn decode(
    bytes: Vec<u8>,
    resolver: &'static wire_weaver_client::snapshots::Resolver,
    key: String,
) -> Option<Arc<ApiBundleOwned>> {
    let decoded = tokio::task::spawn_blocking(move || {
        wire_weaver_client::decode_introspection(&bytes, resolver)
    })
    .await;
    match decoded {
        Ok(Ok(bundle)) => bundle.map(Arc::new),
        Ok(Err(e)) => {
            warn!("ww hub: introspection data of {key}: {e:#}");
            None
        }
        Err(e) => {
            warn!("ww hub: introspection data of {key} not decoded: {e}");
            None
        }
    }
}

impl State {
    fn on_message(&mut self, msg: ToDevice) -> Result<(), ()> {
        match msg {
            ToDevice::Join { id, queue } => {
                self.tunnels.insert(id, queue.clone());
                self.routes.tunnels.locked().insert(id, queue);
            }
            ToDevice::Leave { id } => self.leave(id)?,
            ToDevice::Keep => self.keep = true,
            ToDevice::Open => {}
            // taken by the task itself
            ToDevice::Lend { done, .. } => _ = done.send(claims::Lend::default()),
            ToDevice::GiveBack { done, .. } => _ = done.send(Err("taken by the task".into())),
            ToDevice::Tunnels { reply } => _ = reply.send(self.tunnels.keys().copied().collect()),
            ToDevice::Bundle { reply } => match &self.introspect {
                Introspect::Cached(_) => self.answer_api(vec![reply]),
                Introspect::Fetching { .. } => self.bundle_waiters.push(reply),
                Introspect::None => {
                    self.bundle_waiters.push(reply);
                    let request =
                        envelope::request(&[], Priority::NORMAL, RequestKindOwned::Introspect)
                            .and_then(|r| envelope::split_seq(&r).map(|(_, rest)| rest.to_vec()))
                            .unwrap_or_default();
                    // asked with seq 0: the data comes as stream data at the root path, to nobody's tunnel
                    self.introspect = Introspect::Fetching {
                        events: Fetched::default(),
                        request: request.clone(),
                        requester: (HUB_ITSELF, 0),
                        waiting: vec![],
                    };
                    self.forward(HUB_ITSELF, 0, &request, Purpose::Introspect)?;
                }
            },
            ToDevice::Levels { of, reply } => _ = reply.send(self.holds.locked().open(of)),
            ToDevice::EndHold { id, done } => {
                self.end_level(Listed::Held, id, Done::Hold(done))?;
            }
            ToDevice::Disarm { id, done } => {
                self.end_level(Listed::Armed, id, Done::Arming(done))?;
            }
            ToDevice::Tell {
                tunnels,
                level,
                reply,
            } => {
                let open = tunnels.into_iter();
                let open: Vec<u32> = open.filter(|id| self.tunnels.contains_key(id)).collect();
                let mut holds = self.holds.locked();
                for tunnel in &open {
                    holds.tell(*tunnel, level.clone());
                }
                _ = reply.send(!open.is_empty());
            }
            ToDevice::Recheck => {}
            ToDevice::Capture(capture, tap) => {
                if !is_current(&self.capture, &capture) {
                    self.set_capture(Some(capture));
                    self.send(Command::SetTap { tap })?;
                }
            }
            ToDevice::Untap(ended) => {
                if is_current(&self.capture, &ended) {
                    self.set_capture(None);
                    self.send(Command::SetTap { tap: None })?;
                }
            }
            ToDevice::Close => {
                let _ = self.send(
                    Command::disconnect_and_exit(wire_weaver::DisconnectReason::RequestByUser).0,
                );
                return Err(());
            }
        }
        Ok(())
    }

    /// The device's capture from now on (SRV-64), for the [Router] too.
    /// A lock poisoned by a panic elsewhere is taken as it is: the capture is one value, always whole.
    fn set_capture(&mut self, capture: Option<Arc<dyn crate::HostCapture>>) {
        *self
            .routes
            .capture
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = capture.clone();
        if capture.is_none() {
            self.routes.tagged().clear();
        }
        self.capture = capture;
    }

    /// Queues a command for the event loop, sent by whoever holds the state.
    fn send(&mut self, cmd: Command) -> Result<(), ()> {
        self.out.push(cmd);
        Ok(())
    }

    /// A person ends the level `id` of a list, see [Holds::end].
    fn end_level(&mut self, of: Listed, id: u32, done: Done) -> Result<(), ()> {
        let end = self.holds.locked().end(of, id);
        let Some((end, protocol)) = end else {
            done.tell(Err(NotEnded::UnknownId));
            return Ok(());
        };
        // in line with the program's requests: it lives, and they are not dropped
        let rest = envelope::split_seq(&end).map(|(_, rest)| rest.to_vec());
        let asked = Purpose::Hold(Asked::ByHub { id, protocol, done });
        self.forward(HUB_ITSELF, 1, &rest.unwrap_or_default(), asked)
    }

    /// A client's request that no claim has to be asked about.
    fn request(&mut self, id: u32, bytes: Vec<u8>) -> Result<(), ()> {
        let asked = self.holds.locked().sent(id, &bytes);
        self.noted_request(id, bytes, asked)
    }

    /// A client's request: forwarded with a seq of the device's, or answered by the hub. `asked`: what [Holds::sent]
    /// said of it.
    fn noted_request(&mut self, id: u32, bytes: Vec<u8>, asked: Option<Asked>) -> Result<(), ()> {
        let Some((seq, rest)) = envelope::split_seq(&bytes) else {
            return Ok(());
        };
        let check = match &asked {
            Some(_) => None,
            None => self.hold_check(id, seq, &bytes),
        };
        let own = match asked {
            Some(asked) => Purpose::Hold(asked),
            None => Purpose::Plain,
        };
        match envelope::classify(&bytes) {
            Op::StreamOpen(path) => self.stream_open(id, seq, bytes, path),
            Op::StreamClose(path) => {
                let forward = match self.streams.get_mut(&path) {
                    // not opened through the hub's accounting (e.g. by a trait path): as it is
                    None => true,
                    Some(stream) => {
                        stream.subs.retain(|t| *t != id);
                        let last =
                            stream.subs.is_empty() && !stream.opening && stream.waiting.is_empty();
                        if last {
                            self.streams.remove(&path);
                        }
                        last
                    }
                };
                if forward {
                    self.forward(id, seq, rest, Purpose::Shared)
                } else {
                    self.answer_written(id, seq);
                    Ok(())
                }
            }
            Op::StreamSideband(path) => match self.streams.get(&path) {
                // acknowledgements, resends and credit of a shared stream are the first client's
                Some(stream) if stream.subs.first().is_some_and(|t| *t != id) => {
                    self.answer_written(id, seq);
                    Ok(())
                }
                _ => self.forward(id, seq, rest, Purpose::Plain),
            },
            Op::Observe(path, cfg) => {
                self.stamp += 1;
                let level = self.observed.entry(path.clone()).or_default();
                level.apply(id, &cfg, self.stamp);
                let merged = level.merged();
                if level.entries.is_empty() {
                    self.observed.remove(&path);
                }
                let priority = Request::peek_priority(&bytes).unwrap_or_default();
                match envelope::request(
                    &path,
                    priority,
                    RequestKindOwned::Observe {
                        cfg: Box::new(merged),
                    },
                ) {
                    // the device answers what it grants for all of them
                    Some(req) => {
                        let rest = envelope::split_seq(&req).map(|(_, r)| r.to_vec());
                        self.forward(id, seq, &rest.unwrap_or_default(), Purpose::Shared)
                    }
                    None => self.forward(id, seq, rest, Purpose::Shared),
                }
            }
            Op::Introspect => match &mut self.introspect {
                Introspect::Cached(events) => {
                    if let Some(queue) = self.tunnels.get(&id) {
                        for e in events {
                            queue.push(Kind::Data2, envelope::with_seq(seq, e));
                        }
                    }
                    Ok(())
                }
                Introspect::Fetching { waiting, .. } => {
                    if waiting.iter().filter(|(t, _)| *t == id).count() < WAITING_MAX {
                        waiting.push((id, seq));
                    } else {
                        self.cut(id);
                    }
                    Ok(())
                }
                Introspect::None => {
                    self.introspect = Introspect::Fetching {
                        events: Fetched::default(),
                        request: rest.to_vec(),
                        requester: (id, seq),
                        waiting: vec![],
                    };
                    self.forward(id, seq, rest, Purpose::Introspect)
                }
            },
            Op::Other => self.forward_checked(id, seq, rest, own, check),
        }
    }

    /// Whether a call or write of client `id` may still go out when its turn comes, see [Holds::check].
    fn hold_check(&self, id: u32, seq: u32, bytes: &[u8]) -> Option<ForwardCheck> {
        let holds = self.holds.locked();
        if holds.is_empty() {
            return None;
        }
        let queue = self.tunnels.get(&id)?;
        let asked = target::target(bytes).ok()?;
        let bundle = self.api.get().cloned().flatten();
        let bundle = bundle.as_deref();
        let target = claims_target(&asked.place, asked.multi, bundle);
        let access = target.access_seen(asked.access, bundle);
        if !matches!(access, Access::Call | Access::Write) {
            return None;
        }
        let acts = Acts::of(bytes, path_of(&asked.place, bundle));
        holds.check((id, seq), queue, acts, |level| path_of(level, bundle))
    }

    fn stream_open(&mut self, id: u32, seq: u32, bytes: Vec<u8>, path: Vec<u32>) -> Result<(), ()> {
        let stream = self.streams.entry(path.clone()).or_default();
        let alone = stream.subs.iter().all(|t| *t == id);
        if alone || (stream.opened.is_none() && !stream.opening) {
            // the first, or the only one (a reopen, a resume): the device's own
            if !stream.subs.contains(&id) {
                stream.subs.push(id);
            }
            stream.opening = true;
            let rest = envelope::split_seq(&bytes).map(|(_, r)| r.to_vec());
            return self.forward(
                id,
                seq,
                &rest.unwrap_or_default(),
                Purpose::StreamOpen(path),
            );
        }
        if stream.opening {
            if stream.waiting.iter().filter(|(t, _)| *t == id).count() < WAITING_MAX {
                stream.waiting.push((id, bytes));
            } else {
                self.cut(id);
            }
            return Ok(());
        }
        if !stream.subs.contains(&id) {
            stream.subs.push(id);
        }
        if let (Some(opened), Some(queue)) = (&stream.opened, self.tunnels.get(&id))
            && seq != 0
        {
            queue.push(Kind::Data2, envelope::with_seq(seq, opened));
        }
        Ok(())
    }

    /// The device's API, decoded from the cached introspection data on first use. The decode reads snapshots
    /// (files, a scan of `CARGO_HOME`), so it runs on a blocking thread: the hub's thread goes on with every device
    /// meanwhile. It runs once, for everyone who asks while it runs.
    fn api(&self) -> Api {
        let Introspect::Cached(events) = &self.introspect else {
            return Api::Known(None);
        };
        if let Some(bundle) = self.api.get() {
            return Api::Known(bundle.clone());
        }
        let (api, bytes) = (self.api.clone(), envelope::introspection_bytes(events));
        let (resolver, key) = (self.resolver, self.key.clone());
        Api::Decoding(tokio::spawn(async move {
            api.get_or_init(|| decode(bytes, resolver, key))
                .await
                .clone()
        }))
    }

    /// Answers each of `replies` with the device's API once it is decoded.
    fn answer_api(&self, replies: Vec<oneshot::Sender<Option<Arc<ApiBundleOwned>>>>) {
        match self.api() {
            Api::Known(bundle) => {
                for reply in replies {
                    let _ = reply.send(bundle.clone());
                }
            }
            Api::Decoding(decoding) => {
                tokio::spawn(async move {
                    let bundle = decoding.await.ok().flatten();
                    for reply in replies {
                        let _ = reply.send(bundle.clone());
                    }
                });
            }
        }
    }

    /// Client `id` asked more than the hub keeps waiting.
    fn cut(&self, id: u32) {
        if let Some(queue) = self.tunnels.get(&id) {
            queue.cut("too many of its requests wait for one answer");
        }
    }

    fn answer_written(&self, id: u32, seq: u32) {
        if seq != 0
            && let Some(queue) = self.tunnels.get(&id)
        {
            queue.push(Kind::Data2, envelope::written(seq));
        }
    }

    /// Sends `rest` (a request after its seq) to the device; its answers come back with a tag that says whose.
    fn forward(&mut self, id: u32, seq: u32, rest: &[u8], purpose: Purpose) -> Result<(), ()> {
        self.forward_checked(id, seq, rest, purpose, None)
    }

    /// [forward](Self::forward) for a request that `check` can still refuse as it goes out.
    fn forward_checked(
        &mut self,
        id: u32,
        seq: u32,
        rest: &[u8],
        purpose: Purpose,
        check: Option<ForwardCheck>,
    ) -> Result<(), ()> {
        let tag = match (seq, purpose) {
            // a hold its program ended is ended, also when the program leaves right after
            (0, Purpose::Shared | Purpose::Hold(Asked::End(_))) => HUB_OWN,
            (0, _) if id == HUB_ITSELF => HUB_OWN,
            (0, _) => ForwardTag::Unanswered(direct_tag(id, 0)),
            (_, Purpose::Plain) => ForwardTag::Answered(direct_tag(id, seq)),
            (_, purpose) => {
                let tag = self.next_tag;
                self.next_tag += 1;
                if self.capture.is_some() && id != HUB_ITSELF {
                    self.routes.tagged().insert(tag, (id, seq));
                }
                self.pending.insert(
                    tag,
                    Pending {
                        tunnel: id,
                        seq,
                        purpose,
                    },
                );
                ForwardTag::Answered(tag)
            }
        };
        self.send(Command::Forward {
            bytes: envelope::with_placeholder(rest),
            tag,
            timeout: FORWARD_TIMEOUT,
            check,
        })
    }

    /// Sends a request of the hub's own, with a seq placeholder in front, whose answer nobody waits for.
    fn send_own(&mut self, bytes: Vec<u8>) -> Result<(), ()> {
        self.send(Command::Forward {
            bytes,
            tag: HUB_OWN,
            timeout: FORWARD_TIMEOUT,
            check: None,
        })
    }

    /// Drops the requests of client `id` that didn't go out yet, except the ones that end a hold. A stream it was to
    /// open is opened for the next one that waits for it.
    fn drop_queued(&mut self, id: u32) -> Result<(), ()> {
        self.send(Command::ForwardGone {
            tags: direct_tags(id),
        })?;
        let goes = |p: &Pending| {
            let hold = matches!(p.purpose, Purpose::Hold(Asked::Take(..) | Asked::Feed(..)));
            p.tunnel == id && (hold || matches!(p.purpose, Purpose::StreamOpen(_)))
        };
        let tags = self.pending.iter().filter(|(_, p)| goes(p));
        let tags: Vec<u64> = tags.map(|(tag, _)| *tag).collect();
        for tag in tags {
            self.send(Command::ForwardGone { tags: tag..=tag })?;
        }
        Ok(())
    }

    fn leave(&mut self, id: u32) -> Result<(), ()> {
        self.tunnels.remove(&id);
        self.routes.tunnels.locked().remove(&id);
        _ = self.routes.loopback_owner.compare_exchange(
            id,
            0,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
        let bundle = self.api.get().cloned().flatten();
        let path_of = |place: &Place| path_of(place, bundle.as_deref());
        let lost = self.holds.locked().left(id, path_of);
        if !lost.is_empty() {
            // first: a queued "on" would run after the safe state
            self.drop_queued(id)?;
        }
        for end in lost {
            self.send_own(end)?;
        }
        let mut close = vec![];
        self.streams.retain(|path, stream| {
            stream.subs.retain(|t| *t != id);
            stream.waiting.retain(|(t, _)| *t != id);
            let last = stream.subs.is_empty() && !stream.opening && stream.waiting.is_empty();
            if last {
                close.push(path.clone());
            }
            !last
        });
        // nobody else reads them: closed on the device as the client would have
        for path in close {
            if let Some(req) = envelope::request(
                &path,
                Priority::NORMAL,
                RequestKindOwned::StreamSideband {
                    sideband: StreamSideband::Close,
                },
            ) {
                self.send_own(req)?;
            }
        }
        let mut changed = vec![];
        self.observed.retain(|path, level| {
            if level.remove(id) {
                changed.push((path.clone(), level.merged()));
            }
            !level.entries.is_empty()
        });
        for (path, merged) in changed {
            if let Some(req) = envelope::request(
                &path,
                Priority::NORMAL,
                RequestKindOwned::Observe {
                    cfg: Box::new(merged),
                },
            ) {
                self.send_own(req)?;
            }
        }
        if let Introspect::Fetching {
            waiting, requester, ..
        } = &mut self.introspect
        {
            waiting.retain(|(t, _)| *t != id);
            if requester.0 == id {
                // the next one waiting asks again
                self.introspected(None);
            }
        }
        Ok(())
    }

    /// An error when the device sent more than the hub keeps of it.
    fn on_forwarded(&mut self, fwd: Forwarded) -> Result<(), Overrun> {
        match fwd {
            Forwarded::Reply { tag, event, last } => return self.reply(tag, event, last),
            Forwarded::Event(event) => return self.fan_out(event),
            // the router's
            Forwarded::Loopback(_) => {}
            Forwarded::Failed { tag, error } => {
                // a request that failed before it went out was never mapped
                self.routes.tagged().remove(&tag);
                let Some(pending) = self.pending.remove(&tag) else {
                    return Ok(());
                };
                debug!(
                    "ww hub: request of tunnel {} failed: {error}",
                    pending.tunnel
                );
                // the client times out on its own; what waited on it is tried again
                match pending.purpose {
                    Purpose::Plain | Purpose::Shared => {}
                    Purpose::Hold(asked) => {
                        let here = self.tunnels.contains_key(&pending.tunnel);
                        self.holds.locked().unanswered(asked, here);
                    }
                    Purpose::StreamOpen(path) => self.opened(pending.tunnel, path, None),
                    Purpose::Introspect => self.introspected(None),
                }
            }
        }
        Ok(())
    }

    /// Which of `forwards` (device seq, tag), the event loop's requests in flight, are tunnel `tunnel`'s, by the
    /// seq it sent them with (CLT-98).
    fn in_flight_of(&self, tunnel: u32, forwards: &[(u32, u64)]) -> Vec<ww_hub_api::SeqMap> {
        forwards
            .iter()
            .filter_map(|(device, tag)| {
                let seq = match tag & DIRECT != 0 {
                    true => (((tag >> 32) as u32 & 0x7FFF_FFFF) == tunnel).then_some(*tag as u32),
                    false => self
                        .pending
                        .get(tag)
                        .filter(|p| p.tunnel == tunnel && !matches!(p.purpose, Purpose::Introspect))
                        .map(|p| p.seq),
                }?;
                Some(ww_hub_api::SeqMap {
                    device: UNib32(*device),
                    tunnel: UNib32(seq),
                })
            })
            .collect()
    }

    fn reply(&mut self, tag: u64, event: Vec<u8>, last: bool) -> Result<(), Overrun> {
        let Some(pending) = self.pending.get(&tag) else {
            return Ok(());
        };
        let (tunnel, seq) = (pending.tunnel, pending.seq);
        let introspect = matches!(pending.purpose, Purpose::Introspect);
        let Some((_, rest)) = envelope::split_seq(&event) else {
            return Ok(());
        };
        if introspect && let Introspect::Fetching { events, .. } = &mut self.introspect {
            events.push(rest)?;
        }
        if let Some(queue) = self.tunnels.get(&tunnel) {
            queue.push(Kind::Data2, envelope::with_seq(seq, rest));
        }
        if !last {
            return Ok(());
        }
        let Some(pending) = self.pending.remove(&tag) else {
            return Ok(());
        };
        match pending.purpose {
            Purpose::Plain | Purpose::Shared => {}
            Purpose::Hold(asked) => {
                let here = self.tunnels.contains_key(&tunnel);
                self.hold_answered(asked, &event, here);
            }
            Purpose::StreamOpen(path) => {
                let opened = envelope::is_ok(&event).then(|| rest.to_vec());
                self.opened(tunnel, path, opened);
            }
            Purpose::Introspect => self.introspected(Some(())),
        }
        Ok(())
    }

    fn hold_answered(&mut self, asked: Asked, event: &[u8], here: bool) {
        let mut holds = self.holds.locked();
        let more = holds.answered(asked, event, here);
        let needs_api = holds.needs_api();
        drop(holds);
        if needs_api {
            // decoded by the time a program leaves, which can't wait for it
            drop(self.api());
        }
        if let Some((request, asked)) = more {
            let rest = envelope::split_seq(&request).map(|(_, rest)| rest.to_vec());
            let rest = rest.unwrap_or_default();
            // only queued here: an event loop that is gone is noticed when it is sent
            _ = self.forward(HUB_ITSELF, 1, &rest, Purpose::Hold(asked));
        }
    }

    /// The device answered a stream open of `tunnel` (`None`: with an error, or not at all).
    fn opened(&mut self, tunnel: u32, path: Vec<u32>, opened: Option<Vec<u8>>) {
        let Some(stream) = self.streams.get_mut(&path) else {
            return;
        };
        stream.opening = false;
        let waiting = std::mem::take(&mut stream.waiting);
        match opened {
            Some(opened) => stream.opened = Some(opened),
            None => {
                stream.subs.retain(|t| *t != tunnel);
                if stream.subs.is_empty() {
                    stream.opened = None;
                }
            }
        }
        if stream.subs.is_empty() && waiting.is_empty() {
            self.streams.remove(&path);
        }
        // answered from the cache, or the next one opens it
        for (t, bytes) in waiting {
            if self.request(t, bytes).is_err() {
                return;
            }
        }
    }

    /// The introspection fetch ended: cached for everyone after, or tried again for the next one waiting.
    fn introspected(&mut self, done: Option<()>) {
        let Introspect::Fetching {
            events,
            request,
            waiting,
            ..
        } = std::mem::replace(&mut self.introspect, Introspect::None)
        else {
            return;
        };
        match done {
            Some(()) => {
                let events = events.into_events();
                for (t, seq) in &waiting {
                    if let Some(queue) = self.tunnels.get(t) {
                        for e in &events {
                            queue.push(Kind::Data2, envelope::with_seq(*seq, e));
                        }
                    }
                }
                self.introspect = Introspect::Cached(events);
                if !self.bundle_waiters.is_empty() {
                    let waiters = std::mem::take(&mut self.bundle_waiters);
                    self.answer_api(waiters);
                }
            }
            None => {
                let mut waiting = waiting.into_iter();
                if let Some((t, seq)) = waiting.next() {
                    self.introspect = Introspect::Fetching {
                        events: Fetched::default(),
                        request: request.clone(),
                        requester: (t, seq),
                        waiting: waiting.collect(),
                    };
                    let _ = self.forward(t, seq, &request, Purpose::Introspect);
                } else {
                    // nobody left to ask for it: claims go without the API
                    for reply in self.bundle_waiters.drain(..) {
                        let _ = reply.send(None);
                    }
                }
            }
        }
    }

    /// An event nobody asked for (seq 0): to the clients of its stream or observed level, to all when none is known.
    fn fan_out(&mut self, event: Vec<u8>) -> Result<(), Overrun> {
        let class = envelope::classify_event(&event);
        // introspection data asked for with seq 0, at the root path
        if let Introspect::Fetching {
            events, requester, ..
        } = &mut self.introspect
            && let Unsolicited::Data(path) | Unsolicited::Sideband { path, .. } = &class
            && path.is_empty()
        {
            if let Some((_, rest)) = envelope::split_seq(&event) {
                events.push(rest)?;
            }
            if let Some(queue) = self.tunnels.get(&requester.0) {
                queue.push(Kind::Data2, event);
            }
            if matches!(class, Unsolicited::Sideband { .. }) {
                self.introspected(Some(()));
            }
            return Ok(());
        }
        let (targets, data): (Option<Vec<u32>>, bool) = match class {
            Unsolicited::Data(path) => (self.streams.get(&path).map(|s| s.subs.clone()), true),
            Unsolicited::Sideband { path, close } => {
                let subs = match close {
                    // the device ended it: the next open goes to the device again
                    true => self.streams.remove(&path).map(|s| s.subs),
                    false => self.streams.get(&path).map(|s| s.subs.clone()),
                };
                (subs, false)
            }
            Unsolicited::PropertyUpdate(path) => (
                self.observed.get(&path).map(|l| l.tunnels().collect()),
                true,
            ),
            Unsolicited::Other => (None, false),
        };
        let send = |queue: &TunnelQueue, bytes: Vec<u8>| match data {
            true => queue.push_data(bytes),
            false => queue.push(Kind::Data2, bytes),
        };
        match targets {
            Some(targets) => {
                let mut targets = targets
                    .iter()
                    .filter_map(|t| self.tunnels.get(t))
                    .peekable();
                while let Some(queue) = targets.next() {
                    match targets.peek() {
                        Some(_) => send(queue, event.clone()),
                        None => {
                            send(queue, event);
                            break;
                        }
                    }
                }
            }
            // e.g. property changes sent by hand as stream data: whoever listens takes them
            None => {
                for queue in self.tunnels.values() {
                    send(queue, event.clone());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod arming_tests;

#[cfg(test)]
mod bounds_tests;

#[cfg(test)]
mod capture_tests;

#[cfg(test)]
mod hold_tests;

#[cfg(test)]
mod key_tests;
