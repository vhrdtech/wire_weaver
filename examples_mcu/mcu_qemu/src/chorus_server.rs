//! A joint board on a CAN bus (CBUS-3), shared by `qemu-chorus`, which drives it, and `qemu-flash-chorus-link`, which
//! weighs it: the board of `tests/chorus` on `ww_device::Server` with a scripted CAN driver. Everything big is a
//! `static` set up in place.

use core::cell::{Cell, RefCell};
use core::convert::Infallible;
use core::future::pending;

use static_cell::ConstStaticCell;
use ww_device::can::{CanRx, CanRxFrame, CanSink, CanSource, CanTx, TxStamp};
use ww_device::transport::RxFramer;
use ww_device::{Clock, FramedRx, FramedTx, Instant, LinkConfig, Server};
use ww_link::CanFraming;
use ww_link::can::{CanNodeId, CanSender};
use ww_tap::NoTap;

#[path = "../../../tests/chorus/src/joint_board.rs"]
#[expect(dead_code, reason = "the tests use more of the board")]
mod joint_board;
pub use joint_board::{JointBoard, api_impl};

/// The longest message in either direction.
pub const MESSAGE_LEN_MAX: usize = 128;
/// Data bytes of a classic CAN frame.
const FRAME_LEN: usize = 8;
/// Frames the script or the board puts on the bus before the other side reads them.
const FRAMES_MAX: usize = 16;
/// Priority classes, each with a slot for a split message.
const LEVELS: usize = 3;
/// Node ids the count table covers.
const SOURCES: usize = 64;

/// One direction of the bus.
pub struct Wire {
    frames: RefCell<[(u32, [u8; FRAME_LEN], usize); FRAMES_MAX]>,
    written: Cell<usize>,
    read: Cell<usize>,
    /// The time on the controller's clock, for its timestamps
    pub now: Cell<u64>,
    marked: Cell<Option<TxStamp>>,
}

impl Wire {
    pub const fn new() -> Self {
        Self {
            frames: RefCell::new([(0, [0; FRAME_LEN], 0); FRAMES_MAX]),
            written: Cell::new(0),
            read: Cell::new(0),
            now: Cell::new(0),
            marked: Cell::new(None),
        }
    }

    fn pop(&self) -> Option<(u32, [u8; FRAME_LEN], usize)> {
        let read = self.read.get();
        (read != self.written.get()).then(|| {
            self.read.set(read + 1);
            self.frames.borrow()[read % FRAMES_MAX]
        })
    }

    /// Frames written and not read yet.
    pub fn waiting(&self) -> usize {
        self.written.get() - self.read.get()
    }
}

impl CanTx for &Wire {
    type Error = Infallible;

    #[inline(never)]
    async fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), Infallible> {
        assert!(self.waiting() < FRAMES_MAX, "nobody reads the bus");
        let written = self.written.get();
        let mut bytes = [0; FRAME_LEN];
        bytes[..data.len()].copy_from_slice(data);
        self.frames.borrow_mut()[written % FRAMES_MAX] = (id, bytes, data.len());
        self.written.set(written + 1);
        if let Some(mark) = mark {
            let started = Instant::from_micros(self.now.get());
            self.marked.set(Some(TxStamp { mark, started }));
        }
        Ok(())
    }

    fn stamps_tx(&self) -> bool {
        cfg!(feature = "chorus-bus-time")
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        self.marked.take()
    }
}

impl CanRx for &Wire {
    type Error = Infallible;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Infallible> {
        let Some((id, data, len)) = self.pop() else {
            return pending().await;
        };
        buf[..len].copy_from_slice(&data[..len]);
        Ok(CanRxFrame {
            id,
            extended: true,
            len,
            stamp: cfg!(feature = "chorus-bus-time").then(|| Instant::from_micros(self.now.get())),
        })
    }

    fn take_rx_overflows(&mut self) -> u32 {
        0
    }
}

/// The board's clock, set by hand.
pub struct ManualClock(pub &'static Cell<u64>);

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        Instant::from_micros(self.0.get())
    }

    async fn wait_until(&self, at: Instant) {
        if self.now() < at {
            pending::<()>().await;
        }
    }
}

/// The receiving side of a node.
pub type Rx = FramedRx<
    'static,
    CanSource<&'static Wire, SOURCES, LEVELS>,
    NoTap,
    RxFramer<'static, CanFraming, CanSender, LEVELS>,
>;
/// The board's sending side.
pub type Tx = FramedTx<'static, CanSink<&'static Wire>>;
/// The board's server for one host with a session, before a node is given to it.
pub type BoardServer = Server<'static, Tx, Rx, ManualClock>;

/// The bus as the board sees it.
pub struct Wires {
    pub to_board: Wire,
    pub from_board: Wire,
}

/// The buffer of an [Rx]: a slot for each priority class and a frame.
pub type Assembly = [u8; LEVELS * MESSAGE_LEN_MAX + FRAME_LEN];

/// What node `own` receives from `wire`.
pub fn receiver(wire: &'static Wire, own: CanNodeId, assembly: &'static mut Assembly) -> Rx {
    Rx::with_slots(
        CanSource::new(wire, own).with_groups(),
        assembly,
        MESSAGE_LEN_MAX,
    )
}

/// The wires of the bus.
pub fn wires() -> &'static Wires {
    static WIRES: ConstStaticCell<Wires> = ConstStaticCell::new(Wires {
        to_board: Wire::new(),
        from_board: Wire::new(),
    });
    WIRES.take()
}

/// The server of the board, node `own` of the bus.
pub fn board_server(wires: &'static Wires, own: CanNodeId, clock: ManualClock) -> BoardServer {
    static FRAME: ConstStaticCell<[u8; FRAME_LEN]> = ConstStaticCell::new([0; FRAME_LEN]);
    static ASSEMBLY: ConstStaticCell<Assembly> =
        ConstStaticCell::new([0; LEVELS * MESSAGE_LEN_MAX + FRAME_LEN]);
    static SCRATCH: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
        ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
    static EVENTS: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
        ConstStaticCell::new([0; MESSAGE_LEN_MAX]);

    let config = LinkConfig::new(
        chorus_node_api::joint_board::JOINT_BOARD_FULL_GID,
        chorus_node_api::joint_board::JOINT_BOARD_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    Server::new(
        config,
        FramedTx::new(CanSink::new(&wires.from_board, own), FRAME.take()),
        receiver(&wires.to_board, own, ASSEMBLY.take()),
        clock,
        SCRATCH.take(),
        EVENTS.take(),
    )
}

/// The board.
pub fn board() -> &'static mut JointBoard {
    static BOARD: ConstStaticCell<JointBoard> = ConstStaticCell::new(JointBoard::new());
    BOARD.take()
}

/// The board's part in discovery (CBUS-2), with the id it has, [own_id], and its place in its leg.
#[cfg(feature = "chorus-discovery")]
pub fn discovery() -> &'static mut ww_chorus::discovery::NodeDiscovery<'static> {
    use wire_weaver::ww_version::{Version, WireVersion};
    use ww_chorus::discovery::{IdPolicy, KeptId, NodeConfig, NodeDiscovery};
    use ww_chorus::ww_chorus_api::{GroupId, Membership, NodeId, Rank, UniqueId};
    static DISCOVERY: ConstStaticCell<NodeDiscovery<'static>> =
        ConstStaticCell::new(NodeDiscovery::new(
            NodeConfig {
                unique_id: UniqueId([0x5a; 16]),
                api_hash: &[0xcd, 0xab, 0x12, 0x34],
                bus_wire: WireVersion::new(1, 0),
                firmware: Version::new(1, 2, 3),
                groups: &[Membership {
                    group: GroupId(1),
                    rank: Rank::new(1),
                }],
                serial: Some("1E0038000A50315448313520"),
                max_node_id: NodeId(wire_weaver::shrink_wrap::UNib32(63)),
                id_policy: IdPolicy::ByOrigin,
                heartbeat_period: ww_si::Millis::new(1000),
                can_run_at: |_| true,
            },
            Some(KeptId::allocated(NodeId(wire_weaver::shrink_wrap::UNib32(
                5,
            )))),
            None,
            1,
        ));
    DISCOVERY.take()
}

/// The board's id on the bus.
pub fn own_id() -> CanNodeId {
    CanNodeId::new(5).expect("a node id")
}

/// The board's shared clock for the bus's time (CBUS-5), which takes each point at once.
#[cfg(feature = "chorus-bus-time")]
pub struct SteeredClock(Cell<Option<ww_chorus::time::Steer>>);

#[cfg(feature = "chorus-bus-time")]
impl ww_chorus::time::BusClock for &'static SteeredClock {
    fn source(&self) -> Option<ww_chorus::time::TimeSource> {
        self.0.get().map(|_| ww_chorus::time::TimeSource::Bus)
    }

    fn shared_at(
        &self,
        local: ww_si::origins::DeviceMicros<u64>,
    ) -> Option<ww_si::origins::UnixMicros<u64>> {
        let steer = self.0.get()?;
        let passed = local.raw() as i64 - steer.local.raw() as i64;
        let shared = steer.shared.raw() as i64 + passed;
        Some(ww_si::origins::UnixMicros::from_raw(shared as u64))
    }

    fn steer(&mut self, steer: ww_chorus::time::Steer) {
        self.0.set(Some(steer));
    }
}

/// The board's part in the bus's time (CBUS-5) and the clock it steers.
#[cfg(feature = "chorus-bus-time")]
pub fn bus_time() -> (
    &'static mut ww_chorus::time::NodeTime,
    &'static SteeredClock,
) {
    use ww_chorus::time::{NodeTime, PERIOD};
    static TIME: ConstStaticCell<NodeTime> = ConstStaticCell::new(NodeTime::new(PERIOD));
    static CLOCK: ConstStaticCell<SteeredClock> =
        ConstStaticCell::new(SteeredClock(Cell::new(None)));
    (TIME.take(), CLOCK.take())
}
