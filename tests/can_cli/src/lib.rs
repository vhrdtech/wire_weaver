//! A CAN bus that the `ww` binary opens by name, for TEST-48: a [CanOpener] of the prefix [PREFIX] puts a joint
//! board of `chorus_node_api` behind an in-process wire. Unlike `ww_can_sim`, the wire runs on the real clock, as
//! the `ww` binary's runtime does.
//!
//! The interface writes `opened` and `closed` lines to the file the environment variable [MARKS_ENV] names, so a
//! test sees from outside the process that `ww` closed the bus.

use std::io::{self, Write as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use chorus::joint_board::JointBoard;
use chorus_node_api::joint_board as board_api;
use tokio::sync::{Mutex, broadcast};
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver_client::can::{CanBus, CanBusConfig, CanFrame, CanInterface, OpenFuture};
use ww_chorus::discovery::{NodeConfig as DiscoveryNodeConfig, NodeDiscovery};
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

/// The bus names this crate opens: `loop`, `loop@1M`.
pub const PREFIX: &str = "loop";
/// Names the file the interface writes `opened` and `closed` lines to; unset, it writes none.
pub const MARKS_ENV: &str = "WW_LOOP_MARKS";
/// The node id the board kept.
pub const BOARD_NODE: u8 = 2;
/// The board's unique id: an STM32's 12-byte id and 4 zero bytes, as the bench boards send it.
pub const BOARD_UID: UniqueId = UniqueId([
    0x1e, 0x00, 0x38, 0x00, 0x0a, 0x50, 0x31, 0x54, 0x48, 0x31, 0x35, 0x20, 0, 0, 0, 0,
]);
/// How often the board sends its heartbeat: often, so a short listen hears it.
const HEARTBEAT: Millis<u16> = Millis::new(100);
/// Frames on the wire that a slow reader may lag behind before it loses them.
const WIRE_FRAMES_MAX: usize = 1024;
/// The board's largest message.
const MESSAGE_LEN_MAX: usize = 256;

/// A frame on the wire, with who sent it: every endpoint hears the others' frames, not its own.
#[derive(Clone, Debug)]
struct WireFrame {
    from: Endpoint,
    id: u32,
    data: Vec<u8>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Endpoint {
    Host,
    Board,
}

/// Opens a bus of this crate: a wire with a board serving on it, its own thread, and the host's interface.
pub fn open(name: String) -> OpenFuture {
    Box::pin(async move {
        let (wire, board_rx) = broadcast::channel(WIRE_FRAMES_MAX);
        let host = HostInterface {
            rx: Mutex::new(wire.subscribe()),
            wire: wire.clone(),
            lost: AtomicU32::new(0),
            marks: std::env::var_os(MARKS_ENV).map(PathBuf::from),
        };
        std::thread::Builder::new()
            .name("loop board".into())
            .spawn(move || board_thread(wire, board_rx))?;
        host.mark("opened")?;
        CanBus::attach(name, host, CanBusConfig::new())
    })
}

/// The host's side of the wire.
struct HostInterface {
    wire: broadcast::Sender<WireFrame>,
    rx: Mutex<broadcast::Receiver<WireFrame>>,
    lost: AtomicU32,
    marks: Option<PathBuf>,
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
            from: Endpoint::Host,
            id: frame.id,
            data: frame.data().to_vec(),
        };
        // nobody listening is a bus without a board: the frame is lost, as on a wire
        _ = self.wire.send(frame);
        Ok(())
    }

    async fn receive(&self) -> io::Result<CanFrame> {
        let mut rx = self.rx.lock().await;
        loop {
            match rx.recv().await {
                Ok(frame) if frame.from == Endpoint::Host => {}
                Ok(frame) => {
                    return CanFrame::new(frame.id, true, &frame.data)
                        .ok_or_else(|| io::Error::other("a frame longer than 8 bytes"));
                }
                Err(broadcast::error::RecvError::Lagged(lost)) => {
                    let lost = u32::try_from(lost).unwrap_or(u32::MAX);
                    self.lost.fetch_add(lost, Ordering::Relaxed);
                }
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(io::Error::other("the wire is gone"));
                }
            }
        }
    }

    fn take_rx_overflows(&self) -> u32 {
        self.lost.swap(0, Ordering::Relaxed)
    }

    fn is_fd(&self) -> bool {
        false
    }

    async fn close(&self) -> io::Result<()> {
        self.mark("closed")
    }
}

/// The board's transmit side.
struct BoardTx(broadcast::Sender<WireFrame>);

impl CanTx for BoardTx {
    type Error = ();

    async fn send(&mut self, id: u32, data: &[u8]) -> Result<(), ()> {
        let frame = WireFrame {
            from: Endpoint::Board,
            id,
            data: data.to_vec(),
        };
        _ = self.0.send(frame);
        Ok(())
    }
}

/// The board's receive side.
struct BoardRx {
    rx: broadcast::Receiver<WireFrame>,
    lost: u32,
}

impl CanRx for BoardRx {
    type Error = ();

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, ()> {
        loop {
            match self.rx.recv().await {
                Ok(frame) if frame.from == Endpoint::Board => {}
                Ok(frame) => {
                    let len = frame.data.len();
                    buf.get_mut(..len).ok_or(())?.copy_from_slice(&frame.data);
                    return Ok(CanRxFrame {
                        id: frame.id,
                        extended: true,
                        len,
                    });
                }
                Err(broadcast::error::RecvError::Lagged(lost)) => {
                    self.lost = self
                        .lost
                        .saturating_add(u32::try_from(lost).unwrap_or(u32::MAX));
                }
                Err(broadcast::error::RecvError::Closed) => return Err(()),
            }
        }
    }

    fn take_rx_overflows(&mut self) -> u32 {
        std::mem::take(&mut self.lost)
    }
}

/// The board's clock: the real one, from when it started.
#[derive(Clone)]
struct RealClock(tokio::time::Instant);

impl Clock for RealClock {
    fn now(&self) -> Instant {
        Instant::from_micros(micros(self.0.elapsed()))
    }

    async fn wait_until(&self, at: Instant) {
        tokio::time::sleep_until(self.0 + Duration::from_micros(at.as_micros())).await;
    }
}

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// Runs the board until the process ends.
fn board_thread(wire: broadcast::Sender<WireFrame>, rx: broadcast::Receiver<WireFrame>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime for the board");
    runtime.block_on(serve(wire, rx));
}

type Rx<'a> =
    FramedRx<'a, CanSource<BoardRx, 64, 3>, ww_tap::NoTap, RxFramer<'a, CanFraming, CanSender, 3>>;

/// Serves a joint board that kept node id [BOARD_NODE] and takes part in discovery.
async fn serve(wire: broadcast::Sender<WireFrame>, rx: broadcast::Receiver<WireFrame>) {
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
    let shared = || {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        SharedTime::Locked(UnixMicros::from_raw(micros(now)))
    };
    let about = DiscoveryNodeConfig {
        unique_id: BOARD_UID,
        api_hash: api_hash.no_docs.hash.as_slice(),
        bus_wire: WireVersion::new(1, 0),
        firmware: Version::new(1, 2, 3),
        groups: &[],
        max_node_id: NodeId(UNib32(63)),
        heartbeat_period: HEARTBEAT,
        can_run_at: |_| true,
    };
    let kept = NodeId(UNib32(u32::from(BOARD_NODE)));
    let mut discovery = NodeDiscovery::new(about, Some(kept), None, u32::from(BOARD_UID.0[0]));
    let source = CanSource::<_, 64, 3>::unaddressed(BoardRx { rx, lost: 0 }).with_groups();
    let sink = CanSink::<_, CanFraming>::anonymous(BoardTx(wire), AnonymousId::from_bits(0));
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
