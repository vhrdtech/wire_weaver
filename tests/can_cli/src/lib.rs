//! A CAN bus that the `ww` binary opens by name, for TEST-48: a [CanOpener](wire_weaver_client::can::CanOpener) of
//! the prefix [PREFIX] puts a joint board of `chorus_node_api` behind an in-process wire. Unlike `ww_can_sim`, the
//! wire runs on the real clock, as the `ww` binary's runtime does.

mod adapter;

pub use adapter::{
    ADAPTER_BOARD, ADAPTER_ENV, BUS_ARG, BUS_CLOSED, BUS_OPENED, HANDOVER_ENV, board_socket,
};

use std::collections::VecDeque;
use std::fs::{File, TryLockError};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use adapter::Adapter;
use chorus::joint_board::JointBoard;
use chorus_node_api::joint_board as board_api;
use tokio::sync::{Notify, mpsc};
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver_client::can::{
    AdapterName, AdapterRate, AdapterState, CanAdapter, CanBus, CanBusConfig, CanFrame,
    CanInterface, ListFuture, OpenFuture,
};
use ww_chorus::discovery::{IdPolicy, KeptId, NodeConfig as DiscoveryNodeConfig, NodeDiscovery};
use ww_chorus::ww_chorus_api::{NodeId, UniqueId};
use ww_chorus::{Node, Table};
use ww_client_server::held::SharedTime;
use ww_device::can::{CanRx, CanRxFrame, CanSink, CanSource, CanTx};
use ww_device::transport::RxFramer;
use ww_device::{Clock, FramedRx, FramedTx, Instant, LinkConfig, Server};
use ww_link::CanFraming;
use ww_link::can::{AnonymousId, CanSender};
use ww_si::Millis;
use ww_si::origins::UnixMicros;
use ww_version::{Version, WireVersion};

/// The bus names this crate opens: `loop@1M`.
pub const PREFIX: &str = "loop";
/// Names the file the interface writes `opened` and `closed` lines to; unset, it writes none. With it, the interface
/// is one program's at a time, as a USB adapter is: another process that opens it is refused.
pub const MARKS_ENV: &str = "WW_LOOP_MARKS";
/// Holds after how many received frames the interface is unplugged: it fails from then on; unset, it never does.
pub const UNPLUG_ENV: &str = "WW_LOOP_UNPLUG_AFTER";
/// The node id the board kept.
pub const BOARD_NODE: u8 = 2;
/// The board's unique id: an STM32's 12-byte id and 4 zero bytes, as the bench boards send it.
pub const BOARD_UID: UniqueId = UniqueId([
    0x1e, 0x00, 0x38, 0x00, 0x0a, 0x50, 0x31, 0x54, 0x48, 0x31, 0x35, 0x20, 0, 0, 0, 0,
]);
/// The board's serial number, as its USB descriptor would have it.
pub const BOARD_SERIAL: &str = "1E0038000A50315448313520";
/// How often the board sends its heartbeat: often, so a short listen hears it.
const HEARTBEAT: Millis<u16> = Millis::new(100);
/// Frames each direction of the wire holds for a slow reader before it loses them.
const WIRE_FRAMES_MAX: usize = 1024;
/// The board's largest message.
const MESSAGE_LEN_MAX: usize = 256;

/// A frame on the wire.
#[derive(Debug)]
struct WireFrame {
    id: u32,
    data: Vec<u8>,
}

/// Set for an interface that takes [SLOW_OPEN] to open, as a board another program has to let go of first.
pub const SLOW_OPEN_ENV: &str = "WW_LOOP_SLOW_OPEN";
/// Longer than the timeout of a request, 1 s.
const SLOW_OPEN: Duration = Duration::from_millis(1200);

/// Opens a bus of this crate: a wire with a board serving on it, its own thread, and the host's interface.
pub fn open(name: String) -> OpenFuture {
    Box::pin(async move {
        AdapterName::parse(PREFIX, &name)?;
        let marks = std::env::var_os(MARKS_ENV).map(PathBuf::from);
        let held = marks.as_deref().map(hold).transpose()?;
        if std::env::var_os(SLOW_OPEN_ENV).is_some() {
            tokio::time::sleep(SLOW_OPEN).await;
        }
        // boxed: a connect is a big future
        let adapter = Box::pin(Adapter::from_env()).await?;
        let (to_board, board_rx) = mpsc::channel(WIRE_FRAMES_MAX);
        let to_host = Arc::new(ToHost::default());
        let board_lost = Arc::new(AtomicU32::new(0));
        let board_rx = BoardRx {
            rx: board_rx,
            lost: board_lost.clone(),
        };
        let host = HostInterface {
            to_board,
            to_host: to_host.clone(),
            board_lost,
            marks,
            held,
            adapter,
            frames_left: frames_left()?.map(AtomicU32::new),
        };
        std::thread::Builder::new()
            .name("loop board".into())
            .spawn(move || board_thread(to_host, board_rx))?;
        host.mark("opened")?;
        CanBus::attach(name, host, CanBusConfig::new())
    })
}

/// Takes the interface whose marks go to `marks` for this process: its lock, which goes with the process too.
fn hold(marks: &Path) -> io::Result<File> {
    let lock = File::create(marks.with_extension("lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::ResourceBusy,
            "the interface is held by another program",
        )),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// What [UNPLUG_ENV] holds.
fn frames_left() -> io::Result<Option<u32>> {
    let Some(text) = std::env::var_os(UNPLUG_ENV) else {
        return Ok(None);
    };
    match text.to_str().and_then(|text| text.parse().ok()) {
        Some(frames) => Ok(Some(frames)),
        None => Err(io::Error::other(format!("{UNPLUG_ENV} is no number"))),
    }
}

/// The one adapter of this crate; leaves no mark, as listing opens nothing.
pub fn list() -> ListFuture {
    Box::pin(async {
        let state = AdapterState::Opens("free".to_owned());
        let adapter = CanAdapter::new(PREFIX, AdapterRate::InName, state);
        Ok(vec![adapter.product("Loop board")])
    })
}

/// The frames the board sent and the host has not read yet: at most [WIRE_FRAMES_MAX], newer ones are lost and
/// counted. A queue with a wake-up rather than a channel, as [CanInterface::receive] takes `&self`.
#[derive(Default)]
struct ToHost {
    frames: std::sync::Mutex<VecDeque<WireFrame>>,
    lost: AtomicU32,
    arrived: Notify,
}

impl ToHost {
    fn push(&self, frame: WireFrame) {
        let mut frames = self.frames.lock().expect("not poisoned");
        if frames.len() < WIRE_FRAMES_MAX {
            frames.push_back(frame);
            drop(frames);
            self.arrived.notify_one();
        } else {
            self.lost.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The next frame, cancel-safe: a frame is taken only when it is returned.
    async fn pop(&self) -> WireFrame {
        loop {
            let arrived = self.arrived.notified();
            if let Some(frame) = self.frames.lock().expect("not poisoned").pop_front() {
                return frame;
            }
            arrived.await;
        }
    }
}

/// The host's side of the wire.
struct HostInterface {
    to_board: mpsc::Sender<WireFrame>,
    to_host: Arc<ToHost>,
    /// Frames the board's side had no room for, the board's to count
    board_lost: Arc<AtomicU32>,
    marks: Option<PathBuf>,
    /// What keeps other processes from opening the interface, see [hold]
    held: Option<File>,
    /// The board whose adapter it is, `None` when it is no device's
    adapter: Option<Adapter>,
    /// Frames to receive until it is unplugged, `None` when it never is
    frames_left: Option<AtomicU32>,
}

impl HostInterface {
    fn mark(&self, line: &str) -> io::Result<()> {
        let Some(path) = &self.marks else {
            return Ok(());
        };
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        writeln!(file, "{line}")
    }
}

impl CanInterface for HostInterface {
    async fn send(&self, frame: &CanFrame) -> io::Result<()> {
        let frame = WireFrame {
            id: frame.id,
            data: frame.data().to_vec(),
        };
        match self.to_board.try_send(frame) {
            // a board gone or behind loses the frame, as on a wire
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.board_lost.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
        }
    }

    async fn receive(&self) -> io::Result<CanFrame> {
        if let Some(left) = &self.frames_left
            && left.load(Ordering::Relaxed) == 0
        {
            return Err(io::Error::other("unplugged"));
        }
        let frame = match &self.adapter {
            None => self.to_host.pop().await,
            Some(adapter) => tokio::select! {
                biased;
                gone = adapter.lost() => return Err(gone),
                frame = self.to_host.pop() => frame,
            },
        };
        if let Some(left) = &self.frames_left {
            left.fetch_sub(1, Ordering::Relaxed);
        }
        CanFrame::new(frame.id, true, &frame.data)
            .ok_or_else(|| io::Error::other("a frame longer than 8 bytes"))
    }

    fn take_rx_overflows(&self) -> u32 {
        self.to_host.lost.swap(0, Ordering::Relaxed)
    }

    fn is_fd(&self) -> bool {
        false
    }

    async fn close(&self) -> io::Result<()> {
        // a board that is gone has nothing to put back
        if let Some(adapter) = &self.adapter
            && let Err(e) = adapter.close().await
        {
            self.mark(&format!("not put back: {e}"))?;
        }
        self.mark("closed")?;
        self.held.as_ref().map_or(Ok(()), File::unlock)
    }
}

/// The board's transmit side.
struct BoardTx(Arc<ToHost>);

impl CanTx for BoardTx {
    type Error = ();

    async fn send(&mut self, id: u32, data: &[u8], _mark: Option<u8>) -> Result<(), ()> {
        self.0.push(WireFrame {
            id,
            data: data.to_vec(),
        });
        Ok(())
    }
}

/// The board's receive side.
struct BoardRx {
    rx: mpsc::Receiver<WireFrame>,
    /// Frames the host sent that found the board's side full
    lost: Arc<AtomicU32>,
}

impl CanRx for BoardRx {
    type Error = ();

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, ()> {
        let frame = self.rx.recv().await.ok_or(())?;
        let len = frame.data.len();
        buf.get_mut(..len).ok_or(())?.copy_from_slice(&frame.data);
        Ok(CanRxFrame {
            id: frame.id,
            extended: true,
            len,
            stamp: None,
        })
    }

    fn take_rx_overflows(&mut self) -> u32 {
        self.lost.swap(0, Ordering::Relaxed)
    }
}

/// The board's clock: the real one, from when it started.
#[derive(Clone)]
struct RealClock(tokio::time::Instant);

impl Clock for RealClock {
    fn now(&self) -> Instant {
        Instant::from_micros(0) + self.0.elapsed()
    }

    async fn wait_until(&self, at: Instant) {
        tokio::time::sleep_until(self.0 + Duration::from_micros(at.as_micros())).await;
    }
}

/// The host's wall clock as the board's shared time.
fn unix_now() -> UnixMicros<u64> {
    let since_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    UnixMicros::from_raw(u64::try_from(since_epoch.as_micros()).unwrap_or(u64::MAX))
}

/// Runs the board until the process ends.
fn board_thread(to_host: Arc<ToHost>, rx: BoardRx) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime for the board");
    runtime.block_on(serve(to_host, rx));
}

type Rx<'a> =
    FramedRx<'a, CanSource<BoardRx, 64, 3>, ww_tap::NoTap, RxFramer<'a, CanFraming, CanSender, 3>>;

/// Serves a joint board that kept node id [BOARD_NODE] and takes part in discovery.
async fn serve(to_host: Arc<ToHost>, rx: BoardRx) {
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MESSAGE_LEN_MAX + 8]);
    let (mut scratch, mut event_scratch) = ([0; MESSAGE_LEN_MAX], [0; MESSAGE_LEN_MAX]);
    let api_hash = chorus::joint_board::api_impl::api_hash();
    let config = LinkConfig::new(
        board_api::JOINT_BOARD_FULL_GID,
        board_api::JOINT_BOARD_WIRE_VERSION,
        api_hash,
        chorus::joint_board::api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let table: &'static Table = JointBoard::CHORUS;
    let mut node = Node::<8, 4, 64, 2>::new(table);
    let shared = || SharedTime::Locked(unix_now());
    let about = DiscoveryNodeConfig {
        unique_id: BOARD_UID,
        api_hash: api_hash.no_docs.hash.as_slice(),
        bus_wire: WireVersion::new(1, 0),
        firmware: Version::new(1, 2, 3),
        groups: &[],
        serial: Some(BOARD_SERIAL),
        max_node_id: NodeId(UNib32(63)),
        id_policy: IdPolicy::ByOrigin,
        heartbeat_period: HEARTBEAT,
        can_run_at: |_| true,
    };
    let kept = KeptId::allocated(NodeId(UNib32(u32::from(BOARD_NODE))));
    let mut discovery = NodeDiscovery::new(about, Some(kept), None, u32::from(BOARD_UID.0[0]));
    let source = CanSource::<_, 64, 3>::unaddressed(rx).with_groups();
    let sink = CanSink::<_, CanFraming>::anonymous(BoardTx(to_host), AnonymousId::from_bits(0));
    let rx: Rx<'_> = Rx::with_slots(source, &mut assembly, MESSAGE_LEN_MAX);
    let mut server = Server::new(
        config,
        FramedTx::new(sink, &mut frame),
        rx,
        RealClock(tokio::time::Instant::now()),
        &mut scratch,
        &mut event_scratch,
    )
    .with_sessions::<1>()
    .with_chorus(&mut node, shared)
    .with_discovery(&mut discovery);
    let mut board = JointBoard::new();
    loop {
        let ready = server.wait().await;
        server.handle(ready, &mut board).await;
        // a board that kept its id is told nothing it must keep
        while server.bus_mut().take_event().is_some() {}
    }
}
