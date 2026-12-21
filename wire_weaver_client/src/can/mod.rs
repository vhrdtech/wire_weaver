//! CAN transport: `ww_client_server` to one node of a CAN bus by its node id (TR-6), over the bus link of
//! `ww_link::can`.
//!
//! A [CanBus] owns a [CanInterface] (SocketCAN, a USB adapter, `ww_can_sim` in tests) and is the host's node on that
//! bus, 0x3F unless [CanBusConfig::own] says otherwise. Each device connection reaches one node through it
//! ([ClientConfig::can](crate::ClientConfig::can)) and runs an event loop of its own: the bus receives every frame,
//! keeps the ones to the host, drops repeats, and hands each to the event loop of its source node. A gap in a node's
//! counts drops the split message it was sending in that priority class; the request is answered by its timeout.
//!
//! Frames carry their framer head, priority, destination, source and a count in the 29-bit identifier; a split
//! message has a CRC-16. The bus sends each message's frames together, in the order the event loops wrote them: a
//! node that keeps few priority classes would otherwise see two of the host's messages interleaved in one class.
//! On CAN FD ([CanBusConfig::format]) frames hold up to 64 bytes and carry the heads in band, packed.
//!
//! The hub reaches a node by the key `can:<bus>:<node>`, the node id in decimal.
//!
//! A connection to a bus no [CanBus] is attached as opens the interface the bus name names, with the default
//! [CanBusConfig] and [InFlight], CAN FD where the interface has it, and attaches it; the next connection to a node
//! of that bus shares it:
//!
//! | Bus name | Interface | Feature |
//! |---|---|---|
//! | `gs_usb[:SERIAL][#CHANNEL]@BITRATE[/DATA_BITRATE]` | a gs_usb adapter (`gs_usb::GsUsbConfig`): `gs_usb@500k`, `gs_usb:0035003A#1@1M/5M` (CAN FD) | `gs_usb` |
//! | any other, `can0`, `vcan0` | the SocketCAN interface of that name on Linux, set up and up | `socketcan` |

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use anyhow::bail;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use tracing::{debug, trace};
use wire_weaver::Priority;
use ww_framer::can::CanHeadBits;
use ww_framer::prefix::FrameReport;
use ww_link::can::{
    CLASSIC_FRAME_LEN, CanReceiver, CanTransmitter, Delivery, PRIORITY_LEVELS, TxCounts,
};
use ww_link::{CanFdFraming, CanForm, CanFraming, FramingRxOwned, FramingTxOwned};

pub use in_flight::InFlight;
pub use ww_link::can::{CanNodeId, CanStats};

#[cfg(feature = "gs_usb")]
pub mod gs_usb;
mod in_flight;
#[cfg(all(feature = "socketcan", target_os = "linux"))]
pub mod socketcan;

use crate::config::{ConfigPiece, ValidatedConfig};
use crate::event_loop::DeviceHandle;
use crate::event_loop::command::Command;
use crate::event_loop::transport::{MessageRx, MessageTx, Opened, Selected, Transport};
use ww_tap::Tap;

/// The host's node id unless [CanBusConfig::own] says otherwise: the last node id, so that nodes number from 1.
pub const DEFAULT_HOST_NODE: CanNodeId =
    CanNodeId::new(ww_link::can::LAST_NODE).expect("a node id");

/// Count table entries of the host: every node id.
const SOURCES: usize = ww_link::can::LAST_NODE as usize + 1;

/// The longest data field of a CAN FD frame.
pub const FD_FRAME_LEN: usize = 64;

/// Frames received for one node's event loop and not read yet; more are dropped, and the event loop drops the split
/// messages they were part of.
const NODE_QUEUE_MAX: usize = 1024;

/// Messages written by the event loops and not sent yet; more wait.
const BUS_QUEUE_MAX: usize = 64;

/// The data lengths a DLC stands for, by DLC: classic frames take the first nine, CAN FD frames all of them.
const DLC_LENS: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];

/// The format of a [CanFrame].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CanFormat {
    /// Classic CAN, up to 8 bytes.
    Classic,
    /// CAN FD, up to 64 bytes.
    Fd {
        /// The data field is sent at the data phase bit rate (the BRS bit).
        rate_switch: bool,
    },
}

/// A frame as a [CanInterface] sends and receives it: a data frame, its length one a DLC stands for.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CanFrame {
    /// 11 or 29 bits.
    pub id: u32,
    /// A 29-bit identifier.
    pub extended: bool,
    format: CanFormat,
    len: u8,
    data: [u8; FD_FRAME_LEN],
}

impl CanFrame {
    /// A classic frame with `data`, None when it is longer than [CLASSIC_FRAME_LEN].
    pub fn new(id: u32, extended: bool, data: &[u8]) -> Option<Self> {
        if data.len() > CLASSIC_FRAME_LEN {
            return None;
        }
        Self::with_format(id, extended, CanFormat::Classic, data)
    }

    /// A CAN FD frame with `data`, None when no DLC stands for its length: the sender pads it (`CanFdFraming` does).
    pub fn fd(id: u32, extended: bool, data: &[u8], rate_switch: bool) -> Option<Self> {
        Self::with_format(id, extended, CanFormat::Fd { rate_switch }, data)
    }

    fn with_format(id: u32, extended: bool, format: CanFormat, data: &[u8]) -> Option<Self> {
        let len = u8::try_from(data.len()).ok()?;
        if !DLC_LENS.contains(&len) {
            return None;
        }
        let mut frame = CanFrame {
            id,
            extended,
            format,
            len,
            data: [0; FD_FRAME_LEN],
        };
        frame.data[..data.len()].copy_from_slice(data);
        Some(frame)
    }

    /// The data field.
    pub fn data(&self) -> &[u8] {
        &self.data[..usize::from(self.len)]
    }

    /// Classic or CAN FD.
    pub fn format(&self) -> CanFormat {
        self.format
    }

    /// Whether this is a CAN FD frame.
    pub fn is_fd(&self) -> bool {
        matches!(self.format, CanFormat::Fd { .. })
    }

    /// The DLC field of the data length.
    pub fn dlc(&self) -> u8 {
        let dlc = DLC_LENS.iter().position(|len| *len == self.len);
        let dlc = dlc.expect("the constructors only take lengths of the table");
        u8::try_from(dlc).expect("16 entries")
    }
}

/// The data length of `dlc`, None above 15.
#[cfg(feature = "gs_usb")]
fn dlc_len(dlc: u8) -> Option<u8> {
    DLC_LENS.get(usize::from(dlc)).copied()
}

/// A CAN controller the host sends and receives through, shared by the bus's send and receive tasks.
pub trait CanInterface: Send + Sync + 'static {
    /// Queues `frame`. Frames go on the bus in the order they are queued, never by identifier: a split message's
    /// count wraps from 63 to 0 and would overtake the frames before it. Waits while the controller's queue is full.
    fn send(&self, frame: &CanFrame) -> impl Future<Output = std::io::Result<()>> + Send;

    /// The next frame from the bus. Must be cancel-safe. An error closes the bus.
    fn receive(&self) -> impl Future<Output = std::io::Result<CanFrame>> + Send;

    /// How many times the controller lost frames to a full receive queue since the last call, at least one frame
    /// each.
    fn take_rx_overflows(&self) -> u32;

    /// Whether the interface sends and receives CAN FD frames.
    fn is_fd(&self) -> bool;
}

/// How a [CanBus] takes part in the bus.
#[derive(Copy, Clone, Debug)]
pub struct CanBusConfig {
    own: CanNodeId,
    first_counts: Option<[u8; PRIORITY_LEVELS]>,
    format: CanFormat,
}

impl Default for CanBusConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl CanBusConfig {
    /// The host is node [DEFAULT_HOST_NODE], its counts start at random, classic CAN.
    pub const fn new() -> Self {
        CanBusConfig {
            own: DEFAULT_HOST_NODE,
            first_counts: None,
            format: CanFormat::Classic,
        }
    }

    /// The bus link's frames: classic CAN ([CanFraming]), or packed CAN FD frames of up to 64 bytes
    /// ([CanFdFraming]) on an interface that has CAN FD. The nodes of the bus use the same form.
    pub const fn format(mut self, format: CanFormat) -> Self {
        self.format = format;
        self
    }

    /// The host's node id: the source of its frames, and the destination of the nodes' answers.
    pub const fn own(mut self, own: CanNodeId) -> Self {
        self.own = own;
        self
    }

    /// The first transfer count of each priority level, instead of random ones. A node may take the first frame of a
    /// host whose counts start where they stopped before for a repeat (tests).
    pub const fn first_counts(mut self, counts: [u8; PRIORITY_LEVELS]) -> Self {
        self.first_counts = Some(counts);
        self
    }
}

/// A CAN bus the host is a node of, see the [module docs](self). Clones are handles to the same bus; it is closed
/// once every handle and every connection through it is dropped.
#[derive(Clone)]
pub struct CanBus {
    shared: Arc<Shared>,
}

struct Shared {
    name: String,
    own: CanNodeId,
    format: CanFormat,
    routes: Arc<Routes>,
    to_bus: mpsc::Sender<TxMessage>,
    tasks: [AbortHandle; 2],
}

impl Drop for Shared {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Where the receive task puts what it reads, shared with the event loops.
#[derive(Default)]
struct Routes {
    /// The event loop of each node connected to
    nodes: Mutex<HashMap<u8, Route>>,
    stats: Mutex<CanStats>,
    /// Why the bus closed
    closed: Mutex<Option<String>>,
}

struct Route {
    frames: mpsc::Sender<NodeFrame>,
    /// Frames were dropped on a full queue: the event loop drops the split messages it is assembling
    overrun: Arc<AtomicBool>,
}

impl Routes {
    fn deliver(&self, delivery: Delivery, frame: &CanFrame) {
        let nodes = self.nodes.lock().expect("not poisoned");
        let Some(route) = nodes.get(&delivery.sender.source.get()) else {
            trace!(
                "CAN frame of node {} nobody is connected to",
                delivery.sender.source.get()
            );
            return;
        };
        let node_frame = NodeFrame {
            class: delivery.sender.class,
            head: delivery.head,
            gap: delivery.gap,
            len: frame.len,
            data: frame.data,
        };
        if route.frames.try_send(node_frame).is_err() {
            route.overrun.store(true, Ordering::Relaxed);
        }
    }

    fn close(&self, reason: String) {
        debug!("CAN bus closed: {reason}");
        self.closed
            .lock()
            .expect("not poisoned")
            .get_or_insert(reason);
        self.nodes.lock().expect("not poisoned").clear();
    }

    fn closed(&self) -> String {
        let reason = self.closed.lock().expect("not poisoned");
        format!("CAN bus closed: {}", reason.as_deref().unwrap_or("dropped"))
    }
}

/// A frame for one node's event loop.
struct NodeFrame {
    class: u8,
    head: CanHeadBits,
    gap: bool,
    len: u8,
    data: [u8; FD_FRAME_LEN],
}

/// A message's frames, sent together.
struct TxMessage {
    destination: CanNodeId,
    priority: Priority,
    frames: Vec<(CanHeadBits, CanFrame)>,
}

// spirit-level: allow(static-interior-mutability) K: a name registry that sync callers (ClientConfig::can) reach; the lock covers a map lookup or insert, no I/O and no await
/// The buses attached in this process, by name: [CanBus::attach] adds one, [ClientConfig::can](crate::ClientConfig::can)
/// finds it. Owned by this module; an entry goes with the bus's last handle.
static BUSES: Mutex<BTreeMap<String, Weak<Shared>>> = Mutex::new(BTreeMap::new());

impl CanBus {
    /// Attaches `interface` as the bus `name`, for connections to its nodes ([ClientConfig::can](crate::ClientConfig::can)).
    /// Its send and receive tasks run on the current tokio runtime until the bus is closed.
    ///
    /// # Errors
    ///
    /// Another bus of this process is attached as `name`, or `config` asks for CAN FD on a classic interface.
    ///
    /// # Panics
    ///
    /// Outside of a tokio runtime.
    pub fn attach(
        name: impl Into<String>,
        interface: impl CanInterface,
        config: CanBusConfig,
    ) -> Result<CanBus, anyhow::Error> {
        let name = name.into();
        if config.format != CanFormat::Classic && !interface.is_fd() {
            bail!("CAN bus {name}: CAN FD asked for, the interface sends classic frames only");
        }
        let mut buses = BUSES.lock().expect("not poisoned");
        buses.retain(|_, bus| bus.strong_count() > 0);
        if buses.contains_key(&name) {
            bail!("a CAN bus is attached as {name} already");
        }
        let interface = Arc::new(interface);
        let routes = Arc::new(Routes::default());
        let (to_bus, messages) = mpsc::channel(BUS_QUEUE_MAX);
        let counts = TxCounts::starting_at(config.first_counts.unwrap_or_else(random_counts));
        let (send, receive) = match config.format {
            CanFormat::Classic => (
                tokio::spawn(send_frames(
                    interface.clone(),
                    messages,
                    CanTransmitter::<CanFraming>::with_counts(config.own, counts),
                    routes.clone(),
                )),
                tokio::spawn(receive_frames::<_, CanFraming>(
                    interface,
                    config.own,
                    routes.clone(),
                )),
            ),
            CanFormat::Fd { .. } => (
                tokio::spawn(send_frames(
                    interface.clone(),
                    messages,
                    CanTransmitter::<CanFdFraming>::with_counts(config.own, counts),
                    routes.clone(),
                )),
                tokio::spawn(receive_frames::<_, CanFdFraming>(
                    interface,
                    config.own,
                    routes.clone(),
                )),
            ),
        };
        let shared = Arc::new(Shared {
            name: name.clone(),
            own: config.own,
            format: config.format,
            routes,
            to_bus,
            tasks: [send.abort_handle(), receive.abort_handle()],
        });
        buses.insert(name, Arc::downgrade(&shared));
        Ok(CanBus { shared })
    }

    /// The bus attached as `name`, if any.
    pub fn find(name: &str) -> Option<CanBus> {
        let buses = BUSES.lock().expect("not poisoned");
        let shared = buses.get(name)?.upgrade()?;
        Some(CanBus { shared })
    }

    /// The name it was attached as.
    pub fn name(&self) -> &str {
        &self.shared.name
    }

    /// The host's node id on this bus.
    pub fn own(&self) -> CanNodeId {
        self.shared.own
    }

    /// The bus link's frames, classic or CAN FD.
    pub fn format(&self) -> CanFormat {
        self.shared.format
    }

    /// What the bus dropped so far, frames the controller lost included.
    pub fn stats(&self) -> CanStats {
        *self.shared.routes.stats.lock().expect("not poisoned")
    }

    /// The halves of an event loop that talks to `node`.
    fn open(&self, node: CanNodeId, max_message_len: usize) -> Result<(CanTx, CanRx), String> {
        if node == self.shared.own {
            return Err(format!("node {} is the host itself", node.get()));
        }
        let (frames_tx, frames) = mpsc::channel(NODE_QUEUE_MAX);
        let overrun = Arc::new(AtomicBool::new(false));
        {
            let mut nodes = self.shared.routes.nodes.lock().expect("not poisoned");
            if self
                .shared
                .routes
                .closed
                .lock()
                .expect("not poisoned")
                .is_some()
            {
                return Err(self.shared.routes.closed());
            }
            if nodes.contains_key(&node.get()) {
                return Err(format!(
                    "node {} of CAN bus {} is connected to already",
                    node.get(),
                    self.shared.name
                ));
            }
            nodes.insert(
                node.get(),
                Route {
                    frames: frames_tx,
                    overrun: overrun.clone(),
                },
            );
        }
        let tx = CanTx {
            bus: self.clone(),
            node,
            framer: TxFramer::new(self.shared.format),
        };
        let rx = CanRx {
            bus: self.clone(),
            node,
            frames,
            overrun,
            framer: RxFramer::new(self.shared.format, max_message_len),
        };
        Ok((tx, rx))
    }
}

/// Random first counts, so that a host that starts again is not taken for a repeat of its last frames.
fn random_counts() -> [u8; PRIORITY_LEVELS] {
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u8(0);
    hasher.finish().to_le_bytes()
}

async fn send_frames<I: CanInterface, F: CanForm>(
    interface: Arc<I>,
    mut messages: mpsc::Receiver<TxMessage>,
    mut transmitter: CanTransmitter<F>,
    routes: Arc<Routes>,
) {
    while let Some(message) = messages.recv().await {
        for (head, mut frame) in message.frames {
            let id = transmitter.next_id(message.destination.get(), head, message.priority);
            frame.id = id.to_raw();
            trace!("tx CAN {:08X}#{:02x?}", frame.id, frame.data());
            if let Err(e) = interface.send(&frame).await {
                routes.close(format!("send: {e}"));
                return;
            }
        }
    }
}

async fn receive_frames<I: CanInterface, F: CanForm>(
    interface: Arc<I>,
    own: CanNodeId,
    routes: Arc<Routes>,
) {
    let mut receiver = CanReceiver::<SOURCES, PRIORITY_LEVELS, F>::new(own);
    loop {
        let frame = match interface.receive().await {
            Ok(frame) => frame,
            Err(e) => {
                routes.close(format!("receive: {e}"));
                return;
            }
        };
        receiver.count_rx_lost(interface.take_rx_overflows());
        trace!("rx CAN {:08X}#{:02x?}", frame.id, frame.data());
        if let Some(delivery) = receiver.receive(frame.id, frame.extended, frame.data().len()) {
            routes.deliver(delivery, &frame);
        }
        *routes.stats.lock().expect("not poisoned") = receiver.stats();
    }
}

/// Selects the node of a [ConfigPiece::Can] on a bus attached in this process and starts its event loop.
pub(crate) fn try_connect(
    c: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected, anyhow::Error> {
    let Some((name, node)) = c.pieces.iter().rev().find_map(|p| match p {
        ConfigPiece::Can { bus, node } => Some((bus.clone(), *node)),
        _ => None,
    }) else {
        return Ok(Selected::NotFound { unmatched: vec![] });
    };
    let bus = find_or_open(&name)?;
    let Some(cmd_rx) = cmd_rx.take() else {
        bail!("Internal error: cmd_rx is None");
    };
    let info = device_info(&name, node);
    tokio::spawn(async move {
        debug!("can worker started");
        crate::event_loop::core::worker(cmd_rx, CanTransport).await;
        debug!("can worker exited");
    });
    Ok(Selected::Device {
        info: Box::new(info),
        handle: Box::new(NodeHandle { bus, node }),
        via_hub: false,
    })
}

/// What a gs_usb adapter's bus name starts with ([gs_usb]).
const GS_USB_PREFIX: &str = "gs_usb";

/// The bus attached as `name`, or else the interface `name` names, opened and attached with the default
/// [CanBusConfig]: the next connection to a node of that bus shares it.
fn find_or_open(name: &str) -> Result<CanBus, anyhow::Error> {
    if let Some(bus) = CanBus::find(name) {
        return Ok(bus);
    }
    match open_and_attach(name) {
        Ok(bus) => Ok(bus),
        // another connection opened it meanwhile, and holds the adapter or the name
        Err(e) => CanBus::find(name).ok_or(e),
    }
}

/// Opens the interface `name` names (see the [module docs](self)) and attaches it as `name`.
fn open_and_attach(name: &str) -> Result<CanBus, anyhow::Error> {
    if name.starts_with(GS_USB_PREFIX) {
        #[cfg(feature = "gs_usb")]
        {
            let config: gs_usb::GsUsbConfig = name.parse()?;
            let adapter = gs_usb::GsUsb::open(&config)?;
            let config = CanBusConfig::new().format(format_of(&adapter));
            return CanBus::attach(name, adapter, config);
        }
        #[cfg(not(feature = "gs_usb"))]
        bail!(
            "no CAN bus is attached as {name}, and opening a gs_usb adapter needs the gs_usb feature"
        );
    }
    #[cfg(all(feature = "socketcan", target_os = "linux"))]
    {
        let socket = socketcan::SocketCan::open(name, InFlight::new())?;
        let config = CanBusConfig::new().format(format_of(&socket));
        CanBus::attach(name, socket, config)
    }
    #[cfg(not(all(feature = "socketcan", target_os = "linux")))]
    bail!(
        "no CAN bus is attached as {name} (CanBus::attach), and opening a SocketCAN interface needs Linux and the \
         socketcan feature"
    )
}

/// CAN FD with a rate switch on an interface that has it, classic CAN otherwise.
#[cfg(any(feature = "gs_usb", all(feature = "socketcan", target_os = "linux")))]
fn format_of(interface: &impl CanInterface) -> CanFormat {
    if interface.is_fd() {
        CanFormat::Fd { rate_switch: true }
    } else {
        CanFormat::Classic
    }
}

/// The hub's key of `node` on the bus `name`.
pub(crate) fn key(name: &str, node: CanNodeId) -> String {
    format!("can:{name}:{}", node.get())
}

fn device_info(name: &str, node: CanNodeId) -> crate::DeviceInfo {
    crate::DeviceInfo {
        location: key(name, node),
        manufacturer: String::new(),
        product: String::new(),
        serials: vec![],
        user_label: String::new(),
        api: None,
        usb: None,
    }
}

/// The handle [CanTransport] connects to.
pub(crate) struct NodeHandle {
    bus: CanBus,
    node: CanNodeId,
}

pub(crate) struct CanTransport;

impl Transport for CanTransport {
    type Tx = CanTx;
    type Rx = CanRx;

    fn link_setup_timeout(&self) -> std::time::Duration {
        crate::event_loop::transport::link_setup_timeout::CAN
    }

    async fn connect(
        &mut self,
        handle: DeviceHandle,
        tap: crate::tap::ClientTap,
        max_message_len: usize,
    ) -> Result<Opened<CanTx, CanRx>, String> {
        let to = handle
            .downcast::<NodeHandle>()
            .map_err(|_| "expected a CAN node".to_string())?;
        let (tx, rx) = to.bus.open(to.node, max_message_len)?;
        let peer = key(to.bus.name(), to.node);
        let mut tap = tap;
        // TODO(TR-36): frames are not recorded, the tap has no CAN medium and framer
        let frame_len = match to.bus.format() {
            CanFormat::Classic => CanFraming::FRAME_LEN,
            CanFormat::Fd { .. } => CanFdFraming::FRAME_LEN,
        };
        tap.session(&crate::tap::host_session(
            ww_tap::Medium::Other,
            ww_tap::Framer::None,
            frame_len,
            &peer,
        ));
        Ok(Opened { tx, rx })
    }
}

/// The tx half of a connection to one node: frames each message and hands its frames to the bus.
pub(crate) struct CanTx {
    bus: CanBus,
    node: CanNodeId,
    framer: TxFramer,
}

/// The framer of one form of the bus link's frames.
enum TxFramer {
    Classic(FramingTxOwned<CanFraming>),
    Fd {
        framer: FramingTxOwned<CanFdFraming>,
        rate_switch: bool,
    },
}

impl TxFramer {
    fn new(format: CanFormat) -> Self {
        match format {
            CanFormat::Classic => {
                TxFramer::Classic(FramingTxOwned::<CanFraming>::new(CanFraming::FRAME_LEN))
            }
            CanFormat::Fd { rate_switch } => TxFramer::Fd {
                framer: FramingTxOwned::<CanFdFraming>::new(CanFdFraming::FRAME_LEN),
                rate_switch,
            },
        }
    }

    fn write(&mut self, kind: u8, message: &[u8]) -> Result<bool, ()> {
        match self {
            TxFramer::Classic(framer) => framer.write(kind, message),
            TxFramer::Fd { framer, .. } => framer.write(kind, message),
        }
    }

    /// The frame the framer filled, and the head bits of its identifier.
    fn flush_frame(&mut self) -> Option<(CanHeadBits, CanFrame)> {
        match self {
            TxFramer::Classic(framer) => {
                let (len, head) = framer.flush_frame()?;
                let frame = CanFrame::new(0, true, &framer.buf()[..len]).expect("a classic frame");
                Some((head, frame))
            }
            TxFramer::Fd {
                framer,
                rate_switch,
            } => {
                let (len, ()) = framer.flush_frame()?;
                let data = &framer.buf()[..len];
                let head = CanFdFraming::id_head(data, ());
                let frame = CanFrame::fd(0, true, data, *rate_switch)
                    .expect("the framer pads a frame to a DLC length");
                Some((head, frame))
            }
        }
    }
}

impl CanTx {
    fn take_frame(&mut self, frames: &mut Vec<(CanHeadBits, CanFrame)>) -> Result<(), String> {
        let frame = self
            .framer
            .flush_frame()
            .ok_or("framing error: cannot progress")?;
        frames.push(frame);
        Ok(())
    }
}

impl MessageTx for CanTx {
    async fn write_message(
        &mut self,
        kind: u8,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), String> {
        let mut frames = Vec::with_capacity(message.len() / CLASSIC_FRAME_LEN + 2);
        loop {
            match self.framer.write(kind, message) {
                Ok(true) => break,
                // a frame holds one piece: the next one goes into a frame of its own
                Ok(false) => self.take_frame(&mut frames)?,
                Err(()) => {
                    return Err(format!(
                        "framing error: message too big ({})",
                        message.len()
                    ));
                }
            }
        }
        self.take_frame(&mut frames)?;
        let message = TxMessage {
            destination: self.node,
            priority,
            frames,
        };
        let shared = &self.bus.shared;
        shared
            .to_bus
            .send(message)
            .await
            .map_err(|_| shared.routes.closed())
    }

    /// Every message is handed to the bus whole when it is written.
    async fn flush(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// The rx half of a connection to one node: reassembles its messages, one slot per priority class.
pub(crate) struct CanRx {
    bus: CanBus,
    node: CanNodeId,
    frames: mpsc::Receiver<NodeFrame>,
    overrun: Arc<AtomicBool>,
    framer: RxFramer,
}

/// The deframer of one form of the bus link's frames, a slot per priority class.
enum RxFramer {
    Classic(FramingRxOwned<CanFraming, u8, PRIORITY_LEVELS>),
    Fd(FramingRxOwned<CanFdFraming, u8, PRIORITY_LEVELS>),
}

impl RxFramer {
    fn new(format: CanFormat, max_message_len: usize) -> Self {
        match format {
            CanFormat::Classic => RxFramer::Classic(FramingRxOwned::<
                CanFraming,
                u8,
                PRIORITY_LEVELS,
            >::with_slots(
                max_message_len, CanFraming::FRAME_LEN
            )),
            CanFormat::Fd { .. } => RxFramer::Fd(
                FramingRxOwned::<CanFdFraming, u8, PRIORITY_LEVELS>::with_slots(
                    max_message_len,
                    CanFdFraming::FRAME_LEN,
                ),
            ),
        }
    }

    fn reassemble(&mut self) {
        match self {
            RxFramer::Classic(framer) => framer.reassemble(),
            RxFramer::Fd(framer) => framer.reassemble(),
        }
    }

    fn message(&self) -> Option<(u8, &[u8])> {
        match self {
            RxFramer::Classic(framer) => framer.message(),
            RxFramer::Fd(framer) => framer.message(),
        }
    }

    fn reset(&mut self) {
        match self {
            RxFramer::Classic(framer) => framer.reset(),
            RxFramer::Fd(framer) => framer.reset(),
        }
    }

    fn abort(&mut self, class: u8) {
        match self {
            RxFramer::Classic(framer) => framer.abort(class),
            RxFramer::Fd(framer) => framer.abort(class),
        };
    }

    fn stage_with(&mut self, class: u8, head: CanHeadBits, data: &[u8]) -> Result<FrameReport, ()> {
        match self {
            RxFramer::Classic(framer) => {
                framer.stage_with(class, CanFraming::out_of_band(head), data)
            }
            // the heads are in the frame
            RxFramer::Fd(framer) => framer.stage_with(class, (), data),
        }
    }
}

impl Drop for CanRx {
    fn drop(&mut self) {
        let mut nodes = self.bus.shared.routes.nodes.lock().expect("not poisoned");
        // the route is this connection's while its queue is: a later connection to the node has a queue of its own
        if nodes
            .get(&self.node.get())
            .is_some_and(|route| Arc::ptr_eq(&route.overrun, &self.overrun))
        {
            nodes.remove(&self.node.get());
        }
    }
}

impl MessageRx for CanRx {
    /// Cancel-safe: the messages being assembled live in the framer, the only await is the queue's `recv`.
    async fn read_message(&mut self) -> Result<(u8, &[u8]), String> {
        loop {
            self.framer.reassemble();
            if self.framer.message().is_some() {
                break;
            }
            let frame = self
                .frames
                .recv()
                .await
                .ok_or_else(|| self.bus.shared.routes.closed())?;
            if self.overrun.swap(false, Ordering::Relaxed) {
                debug!(
                    "CAN node {}: frames dropped on a full queue",
                    self.node.get()
                );
                self.framer.reset();
            }
            if frame.gap {
                self.framer.abort(frame.class);
            }
            let data = &frame.data[..usize::from(frame.len)];
            match self.framer.stage_with(frame.class, frame.head, data) {
                Ok(report) => crate::framing::log_report(report),
                Err(()) => return Err("out of staging area, this is a bug".into()),
            }
        }
        Ok(self.framer.message().expect("checked above"))
    }
}

#[cfg(test)]
mod tests;
