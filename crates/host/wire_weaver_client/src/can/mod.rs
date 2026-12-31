//! CAN transport: `ww_client_server` to one node of a CAN bus by its node id (TR-6), over the bus link of
//! `ww_link::can`.
//!
//! A [CanBus] owns a [CanInterface] (SocketCAN, a USB adapter, `ww_can_sim` in tests) and is the host's node on that
//! bus, 0x3F unless [CanBusConfig::own] says otherwise. Each device connection reaches one node through it
//! ([ClientConfig::can](crate::ClientConfig::can)) and runs an event loop of its own. The bus receives every frame,
//! keeps the ones to the host, to every node and to the allocator, drops repeats, and reassembles each source's
//! messages, a slot per priority class. A gap in a source's counts drops the split message it was sending in that
//! class; a request is then answered by its timeout. Data1 messages go to every [ChorusPort] ([CanBus::chorus]):
//! Chorus requests, replies and heartbeats, from node ids and from anonymous sources. The other kinds go to the event
//! loop of their source node, if one is connected.
//!
//! Frames carry their framer head, priority, destination, source and a count in the 29-bit identifier; a split
//! message has a CRC-16. The bus sends the waiting message of the highest priority first, messages of one priority in
//! the order the event loops wrote them, and lets every message go in the end. A one-frame urgent message passes a
//! split one between two of its frames where they are in different priority classes on every node
//! ([may_overtake](ww_link::can::may_overtake)).
//! On CAN FD ([CanBusConfig::format]) frames hold up to 64 bytes and carry the heads in band, packed.
//!
//! The hub reaches a node by the key `can:<bus>:<node>`, the node id in decimal. Programs share a bus through it:
//! [CanBus::open_shared] gives a [CanBus] whose Chorus messages go through the hub when one runs, and the interface
//! itself otherwise.
//!
//! A connection to a bus no [CanBus] is attached as opens the interface the bus name names, with the default
//! [CanBusConfig] and [InFlight], CAN FD where the interface has it, and attaches it; the next connection to a node
//! of that bus shares it:
//!
//! | Bus name | Interface | Feature |
//! |---|---|---|
//! | a prefix registered with a [CanOpener] | what that crate opens: `ww_can@500k` a board serving `ww_can_bus` (ww_stdlib's `ww_can_bridge`) | `can` |
//! | `gs_usb[:SERIAL][#CHANNEL]@BITRATE[/DATA_BITRATE]` | a gs_usb adapter (`gs_usb::GsUsbConfig`): `gs_usb@500k`, `gs_usb:0035003A#1@1M/5M` (CAN FD) | `gs_usb` |
//! | any other, `can0`, `vcan0` | the SocketCAN interface of that name on Linux, set up and up | `socketcan` |
//!
//! [list_adapters] finds the buses this PC can open, with the name of each; a name that opens none is an
//! [UnknownBus], which lists them.

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use anyhow::bail;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::AbortHandle;
use tokio::time::Instant;
use tracing::{debug, trace, warn};
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::UNib32;
use ww_can_schedule::frame_time::DLC_LENS;
use ww_framer::can::CanHeadBits;
use ww_framer::prefix::FrameReport;
use ww_link::can::{
    CLASSIC_FRAME_LEN, CanId, CanReceiver, CanTransmitter, Delivery, PRIORITY_LEVELS, TxCounts,
};
use ww_link::{CanFdFraming, CanForm, CanFraming, FramingRxOwned, FramingTxOwned, Kind};

pub use adapters::{
    AdapterList, AdapterRate, AdapterState, CanAdapter, ListFn, ListFuture, UnknownBus,
    list_adapters, list_adapters_blocking,
};
pub use in_flight::InFlight;
pub use name::{AdapterName, ParseBitRatesError, ParseNameError, parse_bit_rates};
pub use rx_queue::RxQueue;
pub use ww_chorus::ww_chorus_api::{BitRate, BusBitRates, HostId};
use ww_si::origins::UnixMicros;

pub use ww_link::can::{
    ALL, ALLOCATOR, AnonymousId, CanNodeId, CanStats, FIRST_NODE, LAST_NODE, SourceId,
};

mod adapters;
pub mod budget;
pub mod bulk;
pub mod bus_client;
pub mod discovery;
pub mod frame_time;
#[cfg(feature = "gs_usb")]
pub mod gs_usb;
mod in_flight;
mod name;
#[cfg(feature = "hub")]
mod over_hub;
mod presence;
mod rx_queue;
#[cfg(all(feature = "socketcan", target_os = "linux"))]
pub mod socketcan;
pub mod time;
mod tx_queue;

use crate::config::{ConfigPiece, ValidatedConfig};
use crate::event_loop::DeviceHandle;
use crate::event_loop::command::Command;
use crate::event_loop::transport::{FramesOf, MessageRx, MessageTx, Opened, Selected, Transport};
use crate::tap::ClientTap;
use tx_queue::{TxMessage, TxQueue, send_frames};
use ww_tap::{Dir, Tap};

/// The host's node id unless [CanBusConfig::own] says otherwise: the last node id, so that nodes number from 1.
pub const DEFAULT_HOST_NODE: CanNodeId =
    CanNodeId::new(ww_link::can::LAST_NODE).expect("a node id");

/// Count table entries of the host: every node id and anonymous source.
const SOURCES: usize = ww_link::can::LAST_ANONYMOUS as usize + 1;

/// The longest data field of a CAN FD frame.
pub const FD_FRAME_LEN: usize = 64;

/// Messages received for one node's event loop and not read yet; more are dropped.
const NODE_QUEUE_MAX: usize = 1024;

/// Data1 messages a [ChorusPort] has not read yet; it misses the oldest ones past this.
const CHORUS_QUEUE_MAX: usize = 1024;

/// The longest message the bus reassembles from a source no event loop is connected to: Chorus messages are short.
const UNCONNECTED_MESSAGE_MAX: usize = 1024;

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

    /// Whether the interface tells when a frame it sent started on the wire ([CanInterface::send_marked]): the host can
    /// then give the bus its time ([BusTime](time::BusTime)). False by default.
    fn stamps_tx(&self) -> bool {
        false
    }

    /// [CanInterface::send], in the same queue, and the interface notes when the frame started on the wire under `mark`,
    /// for [CanInterface::take_tx_stamp]. Called only when [CanInterface::stamps_tx].
    fn send_marked(
        &self,
        frame: &CanFrame,
        mark: u8,
    ) -> impl Future<Output = std::io::Result<()>> + Send {
        _ = mark;
        self.send(frame)
    }

    /// The oldest marked frame that went out and wasn't taken yet.
    fn take_tx_stamp(&self) -> Option<TxStamp> {
        None
    }

    /// The next frame from the bus. Must be cancel-safe. An error closes the bus.
    fn receive(&self) -> impl Future<Output = std::io::Result<CanFrame>> + Send;

    /// How many times the controller lost frames to a full receive queue since the last call, at least one frame
    /// each.
    fn take_rx_overflows(&self) -> u32;

    /// Whether the interface sends and receives CAN FD frames.
    fn is_fd(&self) -> bool;

    /// The bit rates the interface was opened with, when [CanInterface::set_bit_rates] can switch it to others and
    /// back; `None` unless it is implemented.
    fn bit_rates(&self) -> Option<BusBitRates> {
        None
    }

    /// Switches the interface to `rates`, now: frames it holds may be lost. Called by [CanBus::set_bit_rates] only when
    /// [CanInterface::bit_rates] says it can, with a data bit rate on a CAN FD interface only.
    fn set_bit_rates(
        &self,
        rates: BusBitRates,
    ) -> impl Future<Output = std::io::Result<()>> + Send {
        _ = rates;
        std::future::ready(Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "the CAN interface can't switch its bit rates",
        )))
    }

    /// Whether [CanInterface::set_bit_rates] to `rates` can work now, changing nothing: a permission it needs, a limit
    /// it knows. A switch of the whole bus asks this before it tells any node.
    fn check_bit_rates(
        &self,
        rates: BusBitRates,
    ) -> impl Future<Output = std::io::Result<()>> + Send {
        _ = rates;
        std::future::ready(Ok(()))
    }

    /// Puts the controller back as the interface found it. Called once, by [CanBus::close], which a program awaits
    /// before it ends. An interface that changed nothing does nothing. A restore in `Drop` alone can't finish when
    /// the program ends right after.
    fn close(&self) -> impl Future<Output = std::io::Result<()>> + Send {
        std::future::ready(Ok(()))
    }
}

/// When a frame of [CanInterface::send_marked] started on the wire.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TxStamp {
    pub mark: u8,
    /// UTC when the start of the frame that was acknowledged left the controller, by the controller's timestamp: µs from
    /// the wire, never a time read by software. The interface knows how its controller's clock runs against UTC.
    pub started: UnixMicros<u64>,
}

/// What a [CanBus] calls on its interface besides sending and receiving, whatever the interface's type.
trait Control: Send + Sync {
    fn stamps_tx(&self) -> bool;

    fn take_tx_stamp(&self) -> Option<TxStamp>;

    fn set(
        &self,
        rates: BusBitRates,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + '_>>;

    fn check(
        &self,
        rates: BusBitRates,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + '_>>;

    fn close(&self) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + '_>>;
}

impl<I: CanInterface> Control for I {
    fn stamps_tx(&self) -> bool {
        CanInterface::stamps_tx(self)
    }

    fn take_tx_stamp(&self) -> Option<TxStamp> {
        CanInterface::take_tx_stamp(self)
    }

    fn set(
        &self,
        rates: BusBitRates,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + '_>> {
        Box::pin(self.set_bit_rates(rates))
    }

    fn check(
        &self,
        rates: BusBitRates,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + '_>> {
        Box::pin(self.check_bit_rates(rates))
    }

    fn close(&self) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + '_>> {
        Box::pin(CanInterface::close(self))
    }
}

/// How a [CanBus] takes part in the bus.
#[derive(Copy, Clone, Debug)]
pub struct CanBusConfig {
    own: CanNodeId,
    first_counts: Option<[u8; PRIORITY_LEVELS]>,
    format: CanFormat,
    host_id: Option<HostId>,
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
            host_id: None,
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

    /// The first transfer count of each priority level, instead of random ones. A node may take the first frame it
    /// hears of a host outside a session for a repeat, when the counts start where they stopped before (tests).
    pub const fn first_counts(mut self, counts: [u8; PRIORITY_LEVELS]) -> Self {
        self.first_counts = Some(counts);
        self
    }

    /// What tells this host from the others on the bus, instead of a random number. Of two hosts with one node id the
    /// lower one keeps it (tests). Two hosts with the same one don't see each other.
    pub const fn host_id(mut self, host_id: HostId) -> Self {
        self.host_id = Some(host_id);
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
    format: CanFormat,
    routes: Arc<Routes>,
    /// The host as other hosts see it, and what it knows of them
    presence: presence::Presence,
    to_bus: Arc<TxQueue>,
    control: Arc<dyn Control>,
    /// The interface's bit rates now, `None` when it can't switch them
    rates: Arc<Mutex<Option<BusBitRates>>>,
    /// Held while the interface switches its bit rates or closes: one after the other
    switching: Arc<tokio::sync::Mutex<()>>,
    tasks: Vec<AbortHandle>,
    /// [CanBus::close] ran
    closed: AtomicBool,
    /// The hub the bus goes through, not `to_bus`. Such a bus is in neither [BUSES] nor [UNCLOSED]: its interface is
    /// the hub's to put back
    #[cfg(feature = "hub")]
    hub: Option<Arc<over_hub::HubLink>>,
}

impl Shared {
    /// The interface is this process's: it is put back before the process ends.
    fn has_interface(&self) -> bool {
        #[cfg(feature = "hub")]
        {
            self.hub.is_none()
        }
        #[cfg(not(feature = "hub"))]
        {
            true
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        // the last handle went without a close: the interface is put back all the same, in a task [close_all] awaits
        self.routes.close("the bus was dropped".to_owned());
        if !self.has_interface() {
            // the connection to the hub goes with its last handle
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            UNCLOSED.fetch_sub(1, Ordering::AcqRel);
            warn!(
                "CAN bus {}: dropped outside of a tokio runtime, its interface is not closed",
                self.name
            );
            return;
        };
        let control = self.control.clone();
        let switching = self.switching.clone();
        let task = runtime.spawn(async move {
            let _turn = switching.lock().await;
            // spirit-level: allow(lock-held-across) its turn after a switch under way: the interface sees one change at a time
            control.close().await
        });
        CLOSING
            .lock()
            .expect("not poisoned")
            .push((self.name.clone(), task));
        // after the push: [close_all] that saw this bus gone waits for the count, then finds its close
        UNCLOSED.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Buses attached whose close neither ran ([CanBus::close]) nor is in [CLOSING]: one whose last handle is being dropped
/// on another thread counts until its close is queued, so [close_all] doesn't miss it.
static UNCLOSED: AtomicUsize = AtomicUsize::new(0);

// spirit-level: allow(static-interior-mutability) K: closes started by drops, which no handle can reach; the lock covers a push or a take, no I/O and no await
/// The closes of buses whose last handle was dropped without [CanBus::close], by bus name: [close_all] awaits them, and
/// opening that name again waits for its close first.
static CLOSING: Mutex<Vec<(String, tokio::task::JoinHandle<std::io::Result<()>>)>> =
    Mutex::new(Vec::new());

/// Awaits the closes started by drops of the buses `name` picks, logging a failed one; the first failure is returned.
async fn await_closing(name: impl Fn(&str) -> bool) -> std::io::Result<()> {
    let mut result = Ok(());
    loop {
        let closing: Vec<_> = {
            let mut all = CLOSING.lock().expect("not poisoned");
            let (picked, kept) = std::mem::take(&mut *all)
                .into_iter()
                .partition(|(bus, _)| name(bus));
            *all = kept;
            picked
        };
        if closing.is_empty() {
            return result;
        }
        for (bus, task) in closing {
            let closed = task.await.unwrap_or_else(|e| Err(std::io::Error::other(e)));
            if let Err(e) = closed {
                warn!("CAN bus {bus}: {e}");
                if result.is_ok() {
                    result = Err(e);
                }
            }
        }
    }
}

/// Where the receive task puts what it reads, shared with the event loops and the [ChorusPort]s.
struct Routes {
    /// The host's node id: the send and receive tasks follow it
    own: AtomicU8,
    /// The event loop of each node connected to
    nodes: Mutex<HashMap<u8, Route>>,
    /// To every [ChorusPort]; `None` once the bus closed, which ends them
    chorus: Mutex<Option<broadcast::Sender<BusMessage>>>,
    stats: Mutex<CanStats>,
    /// Why the bus closed
    closed: Mutex<Option<String>>,
}

struct Route {
    messages: mpsc::Sender<NodeMessage>,
    /// The connection's tap: the node's frames go to it
    tap: ClientTap,
    /// The connection's longest message
    max_message_len: usize,
    /// Messages were dropped on a full queue
    overrun: Arc<AtomicBool>,
}

impl Routes {
    fn new(own: CanNodeId) -> Self {
        let (chorus, _) = broadcast::channel(CHORUS_QUEUE_MAX);
        Routes {
            own: AtomicU8::new(own.get()),
            nodes: Mutex::default(),
            chorus: Mutex::new(Some(chorus)),
            stats: Mutex::default(),
            closed: Mutex::default(),
        }
    }

    fn own(&self) -> CanNodeId {
        CanNodeId::new(self.own.load(Ordering::Relaxed)).expect("stored from one")
    }

    /// The host is node `own` from now on. With another id its connections end: the nodes know them by the old one.
    fn move_to(&self, own: CanNodeId) {
        if self.own.swap(own.get(), Ordering::Relaxed) == own.get() {
            return;
        }
        self.nodes.lock().expect("not poisoned").clear();
    }

    /// Why a connection got no more messages.
    fn ended(&self) -> String {
        if self.closed.lock().expect("not poisoned").is_some() {
            return self.closed();
        }
        format!(
            "another host or board has this PC's node id on the CAN bus, it is node {} now: connect again",
            self.own().get()
        )
    }

    /// Hands a Data1 message to every port.
    fn publish(&self, message: BusMessage) {
        if let Some(chorus) = &*self.chorus.lock().expect("not poisoned") {
            // no port: nobody listens
            let _ = chorus.send(message);
        }
    }

    /// The Data1 messages from now on; it is closed when the bus is.
    fn subscribe(&self) -> broadcast::Receiver<BusMessage> {
        let chorus = self.chorus.lock().expect("not poisoned");
        match &*chorus {
            Some(chorus) => chorus.subscribe(),
            None => broadcast::channel(1).1,
        }
    }

    /// The longest message of `source` the bus reassembles: its connection's, or [UNCONNECTED_MESSAGE_MAX].
    fn max_message_len(&self, source: u8) -> usize {
        let nodes = self.nodes.lock().expect("not poisoned");
        nodes
            .get(&source)
            .map_or(UNCONNECTED_MESSAGE_MAX, |route| route.max_message_len)
    }

    /// Records a frame of `source` in the tap of its connection, if there is one.
    fn record(&self, source: u8, frame: &CanFrame) {
        // the tap is the program's code: it runs without the lock
        let tap = {
            let nodes = self.nodes.lock().expect("not poisoned");
            nodes.get(&source).map(|route| route.tap.clone())
        };
        if let Some(mut tap) = tap {
            record_frame(&mut tap, Dir::Rx, frame);
        }
    }

    fn deliver(&self, source: u8, kind: u8, message: &[u8]) {
        let nodes = self.nodes.lock().expect("not poisoned");
        let Some(route) = nodes.get(&source) else {
            trace!("CAN message of node {source} nobody is connected to");
            return;
        };
        let message = NodeMessage {
            kind,
            bytes: message.to_vec(),
        };
        if route.messages.try_send(message).is_err() {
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
        // after the reason: a port that ends tells it
        *self.chorus.lock().expect("not poisoned") = None;
    }

    fn closed(&self) -> String {
        let reason = self.closed.lock().expect("not poisoned");
        format!("CAN bus closed: {}", reason.as_deref().unwrap_or("dropped"))
    }
}

/// Records `frame` as [ww_tap::Framer::Can] says: its identifier, then its data field.
fn record_frame(tap: &mut ClientTap, dir: Dir, frame: &CanFrame) {
    if !tap.wants_frames() {
        return;
    }
    let mut bytes = [0u8; ww_tap::CAN_ID_LEN + FD_FRAME_LEN];
    let len = ww_tap::CAN_ID_LEN + frame.data().len();
    bytes[..ww_tap::CAN_ID_LEN].copy_from_slice(&frame.id.to_le_bytes());
    bytes[ww_tap::CAN_ID_LEN..len].copy_from_slice(frame.data());
    tap.frame(dir, &bytes[..len]);
}

/// Who is told when the frames of a message are sent.
#[derive(Default)]
struct Watch {
    /// Of its first frame, see [CanInterface::send_marked]
    mark: Option<u8>,
    /// Every frame is recorded in it
    tap: Option<ClientTap>,
    /// Told when the interface has its last frame
    sent: Option<oneshot::Sender<Instant>>,
}

/// A message for one node's event loop.
struct NodeMessage {
    kind: u8,
    bytes: Vec<u8>,
}

/// A Data1 (Chorus) message the bus received, see [ChorusPort].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusMessage {
    /// Its sender: a node, or a node without a node id (to the allocator only).
    pub source: SourceId,
    /// The 7-bit destination: the host's node id, [ALL] or [ALLOCATOR].
    pub destination: u8,
    pub priority: Priority,
    /// The message, a `ww_chorus::ChorusMessage`.
    pub bytes: Arc<[u8]>,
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
        let rates = Arc::new(Mutex::new(interface.bit_rates()));
        let interface = Arc::new(interface);
        let control: Arc<dyn Control> = interface.clone();
        let routes = Arc::new(Routes::new(config.own));
        let (to_bus, messages) = TxQueue::new();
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
                    config,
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
                    config,
                    routes.clone(),
                )),
            ),
        };
        let shared = Arc::new(Shared {
            name: name.clone(),
            format: config.format,
            routes,
            presence: presence::Presence::new(config.host_id),
            to_bus,
            control,
            rates,
            switching: Arc::default(),
            tasks: vec![send.abort_handle(), receive.abort_handle()],
            closed: AtomicBool::new(false),
            #[cfg(feature = "hub")]
            hub: None,
        });
        buses.insert(name, Arc::downgrade(&shared));
        UNCLOSED.fetch_add(1, Ordering::AcqRel);
        Ok(CanBus { shared })
    }

    /// The bus attached as `name`, if any.
    pub fn find(name: &str) -> Option<CanBus> {
        let buses = BUSES.lock().expect("not poisoned");
        let shared = buses.get(name)?.upgrade()?;
        Some(CanBus { shared })
    }

    /// The bus attached as `name` in this process, or else the interface `name` names (a registered [CanOpener]'s,
    /// gs_usb or SocketCAN), opened and attached: what a connection to a node of bus `name` does first.
    ///
    /// # Errors
    ///
    /// The interface can't be opened, or `name` names none: [UnknownBus].
    pub async fn open_named(name: &str) -> Result<CanBus, anyhow::Error> {
        find_or_open(name).await
    }

    /// The bus `name` shared with other programs: through the user's ww hub when one runs, which then owns the
    /// interface (CBUS-22), else as [CanBus::open_named] opens it, for this program alone. A bus attached in this
    /// process is taken as it is.
    ///
    /// `WW_HUB` ([HubMode](crate::hub::HubMode)) decides otherwise: `off` never asks the hub, `prefer` starts one, and
    /// `required` fails without. The interface is opened directly too when the hub can't open it or is too old to
    /// share a bus.
    ///
    /// Discovery, bus clients and ports work alike on both. Through the hub, [CanBus::set_bit_rates] and
    /// [BusTime](time::BusTime) fail, because the hub keeps the bit rates and gives the bus its time, and connections to
    /// nodes go by the hub's key, not through this bus. It stays open while the hub restarts.
    ///
    /// # Errors
    ///
    /// The hub refuses this program, or the interface can't be opened: [CanBus::open_named].
    #[cfg(feature = "hub")]
    pub async fn open_shared(name: &str) -> Result<CanBus, anyhow::Error> {
        over_hub::open_shared(name).await
    }

    /// The bus `name`, opened by this program: sharing it needs the `hub` feature.
    ///
    /// # Errors
    ///
    /// Those of [CanBus::open_named].
    #[cfg(not(feature = "hub"))]
    pub async fn open_shared(name: &str) -> Result<CanBus, anyhow::Error> {
        CanBus::open_named(name).await
    }

    /// The bus `name` of the hub that `hub` connects to, as [CanBus::open_shared] through the user's: a hub on another
    /// socket, or one in this process.
    ///
    /// # Errors
    ///
    /// The hub can't be reached, is too old, or doesn't attach this program to the bus.
    ///
    /// # Panics
    ///
    /// Outside of a tokio runtime.
    #[cfg(feature = "hub")]
    pub async fn over_hub(name: &str, hub: crate::ClientConfig) -> Result<CanBus, anyhow::Error> {
        over_hub::over_hub(name, hub).await
    }

    /// The next request id of a bus client on this bus, `None` when the ids are the program's own to choose.
    fn next_request_id(&self) -> Option<UNib32> {
        #[cfg(feature = "hub")]
        {
            self.shared.hub.as_ref().map(|hub| hub.next_request_id())
        }
        #[cfg(not(feature = "hub"))]
        {
            None
        }
    }

    /// The name it was attached as.
    pub fn name(&self) -> &str {
        &self.shared.name
    }

    /// The host's node id on this bus: that of its [CanBusConfig], until another host or a board turns out to have it
    /// ([DiscoveryEvent::OwnNodeMoved](discovery::DiscoveryEvent::OwnNodeMoved)).
    pub fn own(&self) -> CanNodeId {
        self.shared.routes.own()
    }

    /// The bus link's frames, classic or CAN FD.
    pub fn format(&self) -> CanFormat {
        self.shared.format
    }

    /// The bit rates of the host's interface now; `None` when [CanBus::set_bit_rates] can't switch it. Through the ww
    /// hub, those of the hub's interface.
    pub fn bit_rates(&self) -> Option<BusBitRates> {
        *self.shared.rates.lock().expect("not poisoned")
    }

    /// Switches the host's interface to `rates` now, frames it holds may be lost: after the nodes were told to, alone
    /// with one board ([BusDiscovery::set_bit_rate](discovery::BusDiscovery::set_bit_rate)) or the whole bus at once
    /// ([BusDiscovery::switch_bit_rate](discovery::BusDiscovery::switch_bit_rate)). A switch that began runs to its end
    /// even when this future is dropped, and [CanBus::bit_rates] follows it.
    ///
    /// # Errors
    ///
    /// The interface can't switch ([CanBus::bit_rates]), `rates` has a data bit rate on classic CAN or none on
    /// CAN FD (the bus keeps the format it was attached with), or the interface refused or is gone.
    pub async fn set_bit_rates(&self, rates: BusBitRates) -> std::io::Result<()> {
        self.keeps_format(rates)?;
        let turn = self.shared.switching.clone().lock_owned().await;
        debug!("CAN bus {}: switching to {rates:?}", self.shared.name);
        let control = self.shared.control.clone();
        let now = self.shared.rates.clone();
        // a task: the interface may be switched when this future is dropped
        let switched = tokio::spawn(async move {
            let _turn = turn;
            control.set(rates).await?;
            *now.lock().expect("not poisoned") = Some(rates);
            Ok::<(), std::io::Error>(())
        });
        switched.await.map_err(std::io::Error::other)?
    }

    /// Whether [CanBus::set_bit_rates] to `rates` can work now, without changing anything.
    ///
    /// # Errors
    ///
    /// Those of [CanBus::set_bit_rates] that are known before: the interface can't switch, `rates` doesn't keep the
    /// bus's format, or the program may not switch it (a SocketCAN interface needs `CAP_NET_ADMIN`).
    pub async fn check_bit_rates(&self, rates: BusBitRates) -> std::io::Result<()> {
        self.keeps_format(rates)?;
        self.shared.control.check(rates).await
    }

    /// The interface can switch, and `rates` keep the bus's format.
    fn keeps_format(&self, rates: BusBitRates) -> std::io::Result<()> {
        check_rates(self.shared.format, rates)?;
        if self.bit_rates().is_none() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                format!(
                    "the interface of CAN bus {} can't switch its bit rates",
                    self.shared.name
                ),
            ));
        }
        Ok(())
    }

    /// Closes the bus for every holder of it, then awaits the interface's [CanInterface::close], which puts the
    /// controller back as it found it. The bus's tasks stop, connections to its nodes end, and its name is free for
    /// another [CanBus::attach]. A program closes its buses before it ends ([close_all]): dropping the last holder
    /// starts the same close in a task, which [close_all] awaits. Closing again does nothing.
    ///
    /// # Errors
    ///
    /// The interface failed to put the controller back.
    pub async fn close(&self) -> std::io::Result<()> {
        if self.shared.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        if self.shared.has_interface() {
            UNCLOSED.fetch_sub(1, Ordering::AcqRel);
        }
        self.shared.routes.close("closed by the host".to_owned());
        for task in &self.shared.tasks {
            task.abort();
        }
        {
            let mut buses = BUSES.lock().expect("not poisoned");
            let ours = buses
                .get(&self.shared.name)
                .is_some_and(|bus| std::ptr::eq(bus.as_ptr(), Arc::as_ptr(&self.shared)));
            if ours {
                buses.remove(&self.shared.name);
            }
        }
        let _turn = self.shared.switching.lock().await;
        debug!("CAN bus {}: closing its interface", self.shared.name);
        // spirit-level: allow(lock-held-across) its turn after a switch under way: the interface sees one change at a time
        self.shared.control.close().await
    }

    /// Why the bus is closed, `None` while it works: its interface failed, or [Self::close] ran.
    pub fn closed(&self) -> Option<String> {
        let reason = self.shared.routes.closed.lock().expect("not poisoned");
        reason.clone()
    }

    /// What the bus dropped so far, frames the controller lost included.
    pub fn stats(&self) -> CanStats {
        *self.shared.routes.stats.lock().expect("not poisoned")
    }

    /// A port for Chorus messages on this bus: it receives every Data1 message from now on and sends from the host's
    /// node id.
    pub fn chorus(&self) -> ChorusPort {
        ChorusPort {
            bus: self.clone(),
            messages: self.shared.routes.subscribe(),
            framer: TxFramer::new(self.shared.format),
        }
    }

    /// Hands the frames of `message` (of kind `kind`) to the bus, for `destination`, once the host's node id is its own.
    async fn send(
        &self,
        framer: &mut TxFramer,
        destination: u8,
        kind: u8,
        priority: Priority,
        message: &[u8],
        watch: Watch,
    ) -> Result<(), String> {
        #[cfg(feature = "hub")]
        if let Some(hub) = &self.shared.hub {
            if self.closed().is_some() {
                return Err(self.shared.routes.closed());
            }
            if kind != Kind::Data1 as u8 {
                return Err(format!(
                    "CAN bus {} goes through the ww hub: connect to a node by the hub's key",
                    self.shared.name
                ));
            }
            hub.send(destination, priority, message).await?;
            // that it waits in the hub's queue is all this program learns
            watch.sent();
            return Ok(());
        }
        self.shared.presence.may_send().await;
        self.send_at_once(framer, destination, kind, priority, message, watch)
            .await
    }

    /// [Self::send] on the bus's own interface without the wait: for what settles the node id.
    async fn send_at_once(
        &self,
        framer: &mut TxFramer,
        destination: u8,
        kind: u8,
        priority: Priority,
        message: &[u8],
        watch: Watch,
    ) -> Result<(), String> {
        let frames = framer.frames(kind, message)?;
        let message = TxMessage {
            destination,
            priority,
            keeps_order: opens_or_closes(kind),
            watch,
            frames,
        };
        let shared = &self.shared;
        shared
            .to_bus
            .send(message)
            .await
            .map_err(|_| shared.routes.closed())
    }

    /// The halves of an event loop that talks to `node`; the frames of both go to `tap`, after the session's record.
    fn open(
        &self,
        node: CanNodeId,
        max_message_len: usize,
        mut tap: ClientTap,
    ) -> Result<(CanTx, CanRx), String> {
        if node == self.own() {
            return Err(format!("node {} is the host itself", node.get()));
        }
        let (messages_tx, messages) = mpsc::channel(NODE_QUEUE_MAX);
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
            // nothing refuses the connection any more, and none of the node's frames comes in before the insert
            let (fd, frame_len) = match self.shared.format {
                CanFormat::Classic => (false, CanFraming::FRAME_LEN),
                CanFormat::Fd { .. } => (true, CanFdFraming::FRAME_LEN),
            };
            tap.session(&crate::tap::host_session(
                ww_tap::Medium::Can,
                ww_tap::Framer::Can { fd },
                ww_tap::CAN_ID_LEN + frame_len,
                &key(&self.shared.name, node),
            ));
            nodes.insert(
                node.get(),
                Route {
                    messages: messages_tx,
                    tap: tap.clone(),
                    max_message_len,
                    overrun: overrun.clone(),
                },
            );
        }
        let tx = CanTx {
            bus: self.clone(),
            node,
            framer: TxFramer::new(self.shared.format),
            tap,
        };
        let rx = CanRx {
            bus: self.clone(),
            node,
            messages,
            overrun,
            current: None,
        };
        Ok((tx, rx))
    }
}

/// A random number below `end`, another one at each call and in each process.
fn random_below(end: u32) -> u32 {
    let random = RandomState::new().hash_one(end) % u64::from(end);
    u32::try_from(random).expect("below `end`")
}

/// Random first counts, so that a host that starts again is not taken for a repeat of its last frames.
fn random_counts() -> [u8; PRIORITY_LEVELS] {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u8(0);
    hasher.finish().to_le_bytes()
}

/// Messages that open or close a connection: one sent out of turn would let requests of one session into another.
fn opens_or_closes(kind: u8) -> bool {
    [Kind::Nop, Kind::Hello, Kind::LinkSetup, Kind::Disconnect]
        .into_iter()
        .any(|k| k as u8 == kind)
}

async fn receive_frames<I: CanInterface, F: CanForm>(
    interface: Arc<I>,
    config: CanBusConfig,
    routes: Arc<Routes>,
) {
    let mut receiver = CanReceiver::<SOURCES, PRIORITY_LEVELS, F>::new(config.own).with_allocator();
    let mut assemblies = HashMap::new();
    loop {
        let frame = match interface.receive().await {
            Ok(frame) => frame,
            Err(e) => {
                routes.close(format!("receive: {e}"));
                return;
            }
        };
        receiver.set_own(Some(routes.own()));
        receiver.count_rx_lost(interface.take_rx_overflows());
        trace!("rx CAN {:08X}#{:02x?}", frame.id, frame.data());
        if let Some(delivery) = receiver.receive(frame.id, frame.extended, frame.data()) {
            let sender = delivery.sender;
            let source = sender.source;
            let mut has_hello = false;
            routes.record(source.get(), &frame);
            let max_message_len = routes.max_message_len(source.get());
            let assembly = assemblies
                .entry(source.get())
                .or_insert_with(|| Assembly::new(config.format, max_message_len));
            if assembly.max_message_len != max_message_len {
                // a connection opened or closed: messages being assembled are dropped
                *assembly = Assembly::new(config.format, max_message_len);
            }
            assembly.take(delivery, &frame, |kind, message| {
                has_hello |= kind == Kind::Hello as u8;
                if kind == Kind::Data1 as u8 {
                    let id = CanId::from_raw(frame.id).expect("the receiver took it");
                    routes.publish(BusMessage {
                        source,
                        destination: id.destination,
                        priority: id.priority,
                        bytes: message.into(),
                    });
                } else if ww_link::sender_of(kind, message) == Some(ww_link::Role::Host) {
                    trace!(
                        "CAN message of kind {kind} of node {} as a host, for a server",
                        source.get()
                    );
                } else {
                    routes.deliver(source.get(), kind, message);
                }
            });
            if has_hello {
                receiver.session_started(sender);
            }
        }
        *routes.stats.lock().expect("not poisoned") = receiver.stats();
    }
}

/// The messages of one source being reassembled, a slot per priority class.
struct Assembly {
    max_message_len: usize,
    framer: RxFramer,
}

impl Assembly {
    fn new(format: CanFormat, max_message_len: usize) -> Self {
        Assembly {
            max_message_len,
            framer: RxFramer::new(format, max_message_len),
        }
    }

    /// Takes a frame in and hands each message it completes to `complete`, with its kind.
    fn take(&mut self, delivery: Delivery, frame: &CanFrame, mut complete: impl FnMut(u8, &[u8])) {
        if delivery.gap {
            self.framer.abort(delivery.sender.class);
        }
        match self
            .framer
            .stage_with(delivery.sender.class, delivery.head, frame.data())
        {
            Ok(report) => crate::framing::log_report(report),
            Err(()) => {
                debug!("CAN frame larger than the staging area");
                return;
            }
        }
        loop {
            self.framer.reassemble();
            let Some((kind, message)) = self.framer.message() else {
                return;
            };
            complete(kind, message);
        }
    }
}

/// The bus and node of the last [ConfigPiece::Can] of `c`.
fn can_piece(c: &ValidatedConfig) -> Option<(String, CanNodeId)> {
    c.pieces.iter().rev().find_map(|p| match p {
        ConfigPiece::Can { bus, node } => Some((bus.clone(), *node)),
        _ => None,
    })
}

/// Selects the node of a [ConfigPiece::Can] on a bus attached in this process, or opened by its name, and starts its
/// event loop.
pub(crate) async fn try_connect(
    c: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected, anyhow::Error> {
    let Some((name, node)) = can_piece(c) else {
        return Ok(Selected::NotFound { unmatched: vec![] });
    };
    #[cfg(feature = "hub")]
    if let Some(tunnel) = over_hub::open_node(c.hub_mode, &name, node).await? {
        return start_tunnel(tunnel, &name, node, cmd_rx);
    }
    let bus = find_or_open(&name).await?;
    start_node(bus, &name, node, cmd_rx)
}

/// [try_connect] for `connect_blocking()`: a registered interface ([CanOpener]) opens on a multi-thread runtime only,
/// which runs its I/O while this thread waits.
pub(crate) fn try_connect_blocking(
    c: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected, anyhow::Error> {
    let Some((name, node)) = can_piece(c) else {
        return Ok(Selected::NotFound { unmatched: vec![] });
    };
    #[cfg(feature = "hub")]
    {
        let runtime = tokio::runtime::Handle::current();
        if runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
            let through_hub = over_hub::open_node(c.hub_mode, &name, node);
            if let Some(tunnel) = runtime.block_on(through_hub)? {
                return start_tunnel(tunnel, &name, node, cmd_rx);
            }
        } else if c.hub_mode == crate::hub::HubMode::Required {
            bail!("connect_blocking() reaches the ww hub on a multi-thread tokio runtime only");
        }
    }
    let bus = match CanBus::find(&name) {
        Some(bus) => bus,
        None if opener(&name)?.is_some() => {
            let runtime = tokio::runtime::Handle::current();
            if runtime.runtime_flavor() != tokio::runtime::RuntimeFlavor::MultiThread {
                bail!(
                    "connect_blocking() opens the CAN bus {name} on a multi-thread tokio runtime only"
                );
            }
            runtime.block_on(find_or_open(&name))?
        }
        None => found_or(&name, open_builtin(&name))
            .map_err(|e| UnknownBus::explain(&name, e, list_adapters_blocking()))?,
    };
    start_node(bus, &name, node, cmd_rx)
}

/// Starts the event loop of `node` on `tunnel`, the hub's connection to it.
#[cfg(feature = "hub")]
fn start_tunnel(
    tunnel: Box<crate::local_socket::Tunnel>,
    name: &str,
    node: CanNodeId,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected, anyhow::Error> {
    let Some(cmd_rx) = cmd_rx.take() else {
        bail!("Internal error: cmd_rx is None");
    };
    let mut info = device_info(name, node);
    info.location = format!("{} through the ww hub", info.location);
    tokio::spawn(crate::local_socket::worker(cmd_rx));
    Ok(Selected::Device {
        info: Box::new(info),
        handle: tunnel,
        via_hub: true,
    })
}

/// Starts the event loop of `node` on `bus`.
fn start_node(
    bus: CanBus,
    name: &str,
    node: CanNodeId,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected, anyhow::Error> {
    let Some(cmd_rx) = cmd_rx.take() else {
        bail!("Internal error: cmd_rx is None");
    };
    let info = device_info(name, node);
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

/// Closes every bus attached in this process ([CanBus::close]) and awaits the closes of those dropped without one:
/// what a program awaits before it ends, so each interface puts its controller back.
///
/// # Errors
///
/// The first interface that failed to put its controller back; the others are closed all the same.
pub async fn close_all() -> std::io::Result<()> {
    let mut result = Ok(());
    loop {
        let buses: Vec<CanBus> = {
            let buses = BUSES.lock().expect("not poisoned");
            buses
                .values()
                .filter_map(Weak::upgrade)
                .map(|shared| CanBus { shared })
                .collect()
        };
        for bus in buses {
            if let Err(e) = bus.close().await {
                tracing::warn!("CAN bus {}: {e}", bus.name());
                if result.is_ok() {
                    result = Err(e);
                }
            }
        }
        let dropped = await_closing(|_| true).await;
        if result.is_ok() {
            result = dropped;
        }
        if UNCLOSED.load(Ordering::Acquire) == 0 {
            return result;
        }
        // a bus's last handle is being dropped on another thread: its close is queued in a moment
        tokio::task::yield_now().await;
    }
}

/// What a gs_usb adapter's bus name starts with ([gs_usb]).
const GS_USB_PREFIX: &str = "gs_usb";

tokio::task_local! {
    /// The buses whose [CanOpener] runs in this task, the innermost last.
    static OPENING: Vec<String>;
}

/// The bus whose [CanOpener] runs in this task.
#[cfg(feature = "hub")]
pub(crate) fn opening() -> Option<String> {
    OPENING.try_with(|buses| buses.last().cloned()).ok()?
}

/// The bus attached as `name`, or else the interface `name` names, opened and attached: the next connection to a
/// node of that bus shares it.
async fn find_or_open(name: &str) -> Result<CanBus, anyhow::Error> {
    if let Some(bus) = CanBus::find(name) {
        return Ok(bus);
    }
    let mut opening = OPENING.try_with(Clone::clone).unwrap_or_default();
    if opening.iter().any(|outer| outer == name) {
        bail!("the adapter of CAN bus {name} is a node of the same bus");
    }
    opening.push(name.to_owned());
    // a bus of this name dropped a moment ago puts its interface back before it is opened again
    if let Err(e) = await_closing(|bus| bus == name).await {
        debug!("CAN bus {name}: closing its last opening failed: {e}");
    }
    let opened = match opener(name)? {
        Some(opener) => OPENING.scope(opening, opener.open(name)).await,
        None => open_builtin(name),
    };
    match found_or(name, opened) {
        Ok(bus) => Ok(bus),
        Err(e) => Err(UnknownBus::explain(name, e, list_adapters().await)),
    }
}

/// `opened`, or the bus another connection opened meanwhile: it holds the adapter or the name.
fn found_or(name: &str, opened: Result<CanBus, anyhow::Error>) -> Result<CanBus, anyhow::Error> {
    opened.or_else(|e| CanBus::find(name).ok_or(e))
}

/// What an [OpenFn] returns: the bus it attached.
pub type OpenFuture = Pin<Box<dyn Future<Output = Result<CanBus, anyhow::Error>> + Send>>;

/// What [CanOpener::new] takes: opens the interface a bus name names and attaches it as that name.
pub type OpenFn = fn(String) -> OpenFuture;

/// A kind of CAN interface another crate opens by bus name, registered with `inventory::submit!` (TR-38). A connection
/// to a bus no [CanBus] is attached as, whose name is the prefix or starts with it and one of `:`, `#` and `@`, runs
/// its [OpenFn]; registered prefixes come before the built-in gs_usb and SocketCAN names. Its [ListFn] finds the
/// adapters there are for [list_adapters].
///
/// ```ignore
/// inventory::submit! {
///     wire_weaver_client::can::CanOpener::new(ww_can_bridge::PREFIX, ww_can_bridge::open, ww_can_bridge::list)
/// }
/// ```
pub struct CanOpener {
    prefix: &'static str,
    open: OpenFn,
    list: ListFn,
}

inventory::collect!(CanOpener);

impl CanOpener {
    /// Bus names that are `prefix` or start with it and one of `:`, `#` and `@` are opened with `open`, which
    /// attaches the interface it opens as the name it is given ([CanBus::attach]). `list` names the adapters such
    /// names open now, without opening one.
    pub const fn new(prefix: &'static str, open: OpenFn, list: ListFn) -> Self {
        CanOpener { prefix, open, list }
    }

    /// The start of the bus names it opens.
    pub fn prefix(&self) -> &'static str {
        self.prefix
    }

    /// Whether it opens the bus `name`.
    fn opens(&self, name: &str) -> bool {
        name.strip_prefix(self.prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '#', '@']))
    }

    /// Opens the interface `name` names and checks it was attached as `name`.
    async fn open(&self, name: &str) -> Result<CanBus, anyhow::Error> {
        let bus = (self.open)(name.to_owned()).await?;
        if bus.name() != name {
            bail!(
                "the {} opener attached the CAN bus {name} as {}",
                self.prefix,
                bus.name()
            );
        }
        Ok(bus)
    }
}

/// The registered [CanOpener] of the bus `name`, if any.
///
/// # Errors
///
/// Two openers of different crates take the name.
fn opener(name: &str) -> Result<Option<&'static CanOpener>, anyhow::Error> {
    let mut openers = inventory::iter::<CanOpener>
        .into_iter()
        .filter(|o| o.opens(name));
    let first = openers.next();
    if let (Some(first), Some(second)) = (first, openers.next()) {
        bail!(
            "two CAN openers take the bus name {name}: {} and {}",
            first.prefix,
            second.prefix
        );
    }
    Ok(first)
}

/// Opens the interface `name` names (gs_usb or SocketCAN, see the [module docs](self)) with the default
/// [CanBusConfig] and [InFlight], and attaches it as `name`.
fn open_builtin(name: &str) -> Result<CanBus, anyhow::Error> {
    if name.starts_with(GS_USB_PREFIX) {
        #[cfg(feature = "gs_usb")]
        {
            let config: gs_usb::GsUsbConfig = name.parse()?;
            let adapter = gs_usb::GsUsb::open(&config)?;
            let config = CanBusConfig::new().format(format_of(&adapter));
            return CanBus::attach(name, adapter, config);
        }
        #[cfg(not(feature = "gs_usb"))]
        bail!("this program was built without gs_usb adapters");
    }
    #[cfg(all(feature = "socketcan", target_os = "linux"))]
    {
        let socket = socketcan::SocketCan::open(name, InFlight::new())?;
        let config = CanBusConfig::new().format(format_of(&socket));
        CanBus::attach(name, socket, config)
    }
    #[cfg(not(all(feature = "socketcan", target_os = "linux")))]
    bail!("no adapter this program opens has this name")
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

/// `rates` keep the bus's format: a data bit rate on CAN FD only.
fn check_rates(format: CanFormat, rates: BusBitRates) -> std::io::Result<()> {
    match (format, rates.data) {
        (CanFormat::Classic, None) | (CanFormat::Fd { .. }, Some(_)) => Ok(()),
        (CanFormat::Classic, Some(_)) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a data bit rate on a classic CAN bus: the bus keeps the format it was attached with",
        )),
        (CanFormat::Fd { .. }, None) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "no data bit rate on a CAN FD bus: the bus keeps the format it was attached with",
        )),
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
        tap: ClientTap,
        max_message_len: usize,
    ) -> Result<Opened<CanTx, CanRx>, String> {
        let to = handle
            .downcast::<NodeHandle>()
            .map_err(|_| "expected a CAN node".to_string())?;
        // the node would take it for the connection of another host with the same node id
        to.bus.shared.presence.may_send().await;
        let (tx, rx) = to.bus.open(to.node, max_message_len, tap)?;
        Ok(Opened { tx, rx })
    }
}

/// The tx half of a connection to one node: frames each message and hands its frames to the bus.
pub(crate) struct CanTx {
    bus: CanBus,
    node: CanNodeId,
    framer: TxFramer,
    tap: ClientTap,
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

    /// The frames of `message`, each with the head bits of its identifier.
    fn frames(&mut self, kind: u8, message: &[u8]) -> Result<Vec<(CanHeadBits, CanFrame)>, String> {
        let mut frames = Vec::with_capacity(message.len() / CLASSIC_FRAME_LEN + 2);
        loop {
            match self.write(kind, message) {
                Ok(true) => break,
                // a frame holds one piece: the next one goes into a frame of its own
                Ok(false) => {
                    frames.push(self.flush_frame().ok_or("framing error: cannot progress")?)
                }
                Err(()) => {
                    return Err(format!(
                        "framing error: message too big ({})",
                        message.len()
                    ));
                }
            }
        }
        frames.push(self.flush_frame().ok_or("framing error: cannot progress")?);
        Ok(frames)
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

/// The frames `request` takes on a bus of `format`.
fn frames_of(format: CanFormat, request: &[u8]) -> usize {
    let frames = TxFramer::new(format).frames(ww_link::Kind::Data0 as u8, request);
    // one that can't be framed fails when it is sent
    frames.map_or(0, |frames| frames.len())
}

impl MessageTx for CanTx {
    async fn write_message(
        &mut self,
        kind: u8,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), String> {
        let watch = Watch {
            tap: Some(self.tap.clone()),
            ..Watch::default()
        };
        self.bus
            .send(
                &mut self.framer,
                self.node.get(),
                kind,
                priority,
                message,
                watch,
            )
            .await
    }

    fn frames_of(&self) -> Option<FramesOf> {
        let count: FramesOf = match self.framer {
            TxFramer::Classic(_) => |request| frames_of(CanFormat::Classic, request),
            TxFramer::Fd { .. } => |request| {
                let format = CanFormat::Fd { rate_switch: false };
                frames_of(format, request)
            },
        };
        Some(count)
    }

    /// Every message is handed to the bus whole when it is written.
    async fn flush(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// The rx half of a connection to one node: the messages the bus reassembled from it.
pub(crate) struct CanRx {
    bus: CanBus,
    node: CanNodeId,
    messages: mpsc::Receiver<NodeMessage>,
    overrun: Arc<AtomicBool>,
    /// The message `read_message` returned last
    current: Option<NodeMessage>,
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
    /// Cancel-safe: the only await is the queue's `recv`.
    async fn read_message(&mut self) -> Result<(u8, &[u8]), String> {
        let message = self
            .messages
            .recv()
            .await
            .ok_or_else(|| self.bus.shared.routes.ended())?;
        if self.overrun.swap(false, Ordering::Relaxed) {
            debug!(
                "CAN node {}: messages dropped on a full queue",
                self.node.get()
            );
        }
        let message = self.current.insert(message);
        Ok((message.kind, &message.bytes))
    }
}

/// Chorus messages on a [CanBus]: every Data1 message the bus receives from the moment the port is made, and Data1
/// messages from the host to any destination. Each port gets every message; one that falls 1024
/// messages behind misses the oldest ones.
pub struct ChorusPort {
    bus: CanBus,
    messages: broadcast::Receiver<BusMessage>,
    framer: TxFramer,
}

/// A message on its way out, from [ChorusPort::send_tracked]. Dropped, the message goes out all the same.
#[must_use = "it tells when the message was sent; `ChorusPort::send` is for one that nobody waits for"]
pub struct SendTicket {
    bus: CanBus,
    sent: oneshot::Receiver<Instant>,
}

impl std::fmt::Debug for SendTicket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendTicket")
            .field("bus", &self.bus.name())
            .finish_non_exhaustive()
    }
}

impl SendTicket {
    /// Waits until the message's last frame was handed to the bus's interface, and returns when that was. The frame
    /// may not be on the wire yet: the interface and its controller have queues of their own, on SocketCAN the
    /// kernel's.
    ///
    /// On a bus that goes through the ww hub ([CanBus::open_shared]) it is when the hub took the message into its own
    /// queue, which the messages of all programs share.
    ///
    /// # Errors
    ///
    /// The bus closed before that.
    pub async fn sent(self) -> Result<Instant, String> {
        self.sent.await.map_err(|_| self.bus.shared.routes.closed())
    }
}

/// Why [ChorusPort::recv] returned no message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChorusRecvError {
    /// The port fell behind and missed this many messages; the next call returns the oldest one it kept.
    #[error("missed {0} Chorus messages")]
    Missed(u64),
    /// The bus is closed.
    #[error("{0}")]
    Closed(String),
}

impl ChorusPort {
    /// The next Data1 message. Cancel-safe.
    ///
    /// # Errors
    ///
    /// The port fell behind, or the bus is closed.
    pub async fn recv(&mut self) -> Result<BusMessage, ChorusRecvError> {
        match self.messages.recv().await {
            Ok(message) => Ok(message),
            Err(broadcast::error::RecvError::Lagged(missed)) => {
                Err(ChorusRecvError::Missed(missed))
            }
            Err(broadcast::error::RecvError::Closed) => {
                Err(ChorusRecvError::Closed(self.bus.shared.routes.closed()))
            }
        }
    }

    /// Sends `message` as Data1 from the host's node id to `destination` (7 bits: a node id, a group, [ALLOCATOR] or
    /// [ALL]).
    ///
    /// While a [BusDiscovery](discovery::BusDiscovery) that announces the host starts, a message waits until no other
    /// host has the node id: about 100 ms.
    ///
    /// # Errors
    ///
    /// The message is too long for the framer, or the bus is closed.
    pub async fn send(
        &mut self,
        destination: u8,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), String> {
        let kind = Kind::Data1 as u8;
        let watch = Watch::default();
        self.bus
            .send(
                &mut self.framer,
                destination,
                kind,
                priority,
                message,
                watch,
            )
            .await
    }

    /// [Self::send], also while the host's node id may be another's: for what settles that. Only on a bus with an
    /// interface of its own.
    async fn send_at_once(
        &mut self,
        destination: u8,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), String> {
        let kind = Kind::Data1 as u8;
        let watch = Watch::default();
        self.bus
            .send_at_once(
                &mut self.framer,
                destination,
                kind,
                priority,
                message,
                watch,
            )
            .await
    }

    /// [Self::send], and the ticket tells when the message left the bus's queue, where those of a higher priority go
    /// ahead of it: for a sender that paces itself or waits for an answer.
    ///
    /// # Errors
    ///
    /// Those of [Self::send].
    pub async fn send_tracked(
        &mut self,
        destination: u8,
        priority: Priority,
        message: &[u8],
    ) -> Result<SendTicket, String> {
        let (sent_tx, sent) = oneshot::channel();
        let watch = Watch {
            sent: Some(sent_tx),
            ..Watch::default()
        };
        let kind = Kind::Data1 as u8;
        self.bus
            .send(
                &mut self.framer,
                destination,
                kind,
                priority,
                message,
                watch,
            )
            .await?;
        Ok(SendTicket {
            bus: self.bus.clone(),
            sent,
        })
    }

    /// [Self::send], and the interface notes when the message's first frame started on the wire under `mark`: only on
    /// one that can ([CanInterface::stamps_tx]).
    async fn send_marked(
        &mut self,
        destination: u8,
        priority: Priority,
        message: &[u8],
        mark: u8,
    ) -> Result<(), String> {
        let kind = Kind::Data1 as u8;
        let watch = Watch {
            mark: Some(mark),
            ..Watch::default()
        };
        self.bus
            .send(
                &mut self.framer,
                destination,
                kind,
                priority,
                message,
                watch,
            )
            .await
    }

    /// The bus it is a port of.
    pub fn bus(&self) -> &CanBus {
        &self.bus
    }
}

#[cfg(test)]
mod tests;
