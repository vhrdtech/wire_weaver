//! Bulk transfers (CBUS-7) from the host to boards on the simulated bus, with lost frames, late boards and slow flash.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use chorus::blocking_board::{BlockingBoard, BlockingJointBoard};
use chorus::joint_board::JointBoard;
use tokio::task::{JoinHandle, LocalSet};
use tokio::time::timeout;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver_client::can::bulk::{
    BulkConfig, BulkData, BulkProgress, BulkSendError, BulkTransfer, CHUNK_CLASSIC, CHUNK_FD,
    NodeStatus,
};
use wire_weaver_client::can::bus_client::BusTarget;
use wire_weaver_client::can::{
    BitRate as HostBitRate, BusBitRates, CanBus, CanBusConfig, CanFormat, CanFrame, CanInterface,
    budget::Share, frame_time,
};
use ww_can_sim::{
    BitRate, Bus, BusConfig, Driver, Event, Fault, Format, Frame, Id, Node as SimNode, NodeConfig,
    NodeKey,
};
use ww_chorus::bulk::{
    BulkError, BulkReceiver, BulkWriter, Check, Crc32, Offer, TransferSeq, Written,
};
use ww_chorus::ww_chorus_api::NodeId;
use ww_chorus::{ChorusMessageOwned, Node};
use ww_device::can::{CanSink, CanSource};
use ww_device::{FramedRx, FramedTx, Server, blocking};
use ww_link::can::{ALL, CanFdFraming};
use ww_link::{CanFraming, FramingRx};
use ww_si::Fixed;
use ww_si::prefix::One;
use ww_si::units::Byte;
use ww_version::GlobalTypeId;

use crate::blocking::{MAILBOXES, SuperLoop};
use crate::bus::{BusClock, HOST, Host, MESSAGE, controller, link_config, node_id, shared_time};
use crate::message::{JOINT, item, read};

/// The trait whose nodes take the image of these tests.
const IMAGE: GlobalTypeId = GlobalTypeId::new(500);
/// Bytes of the image: 313 chunks of 128 bytes, the last one half full.
const IMAGE_LEN: usize = 40_000;
const CHUNKS: u32 = 313;
/// Chunks the flash of a board has a queue for.
const QUEUE: u32 = 4;

fn image() -> Arc<[u8]> {
    (0..IMAGE_LEN).map(|i| (i * 7 + i / 256) as u8).collect()
}

fn data(bytes: Arc<[u8]>) -> BulkData {
    BulkData {
        trait_gid: IMAGE,
        about: b"v2".to_vec(),
        data: bytes,
    }
}

// --8<-- [start:host]
/// Gives the image to every node with the trait, and returns the ones that don't have it now.
async fn update(
    bus: &CanBus,
    image: Arc<[u8]>,
    config: BulkConfig,
) -> Result<BTreeMap<NodeId, NodeStatus>, BulkSendError> {
    let data = BulkData {
        trait_gid: IMAGE,
        about: b"v2".to_vec(),
        data: image,
    };
    let mut transfer = BulkTransfer::new(bus, BusTarget::All, data, config)?;
    let mut nodes = transfer.run().await?.nodes;
    nodes.retain(|_, status| *status != NodeStatus::Done);
    Ok(nodes)
}
// --8<-- [end:host]

/// The flash of a board, for the test to look at.
struct Flash {
    bus: Bus,
    /// The trait whose images it takes
    takes: GlobalTypeId,
    /// How long it takes to write a chunk
    program_time: Duration,
    /// How long it takes to check the whole
    verify_time: Duration,
    /// When it is done with all in its queue
    free_at: Duration,
    bytes: Vec<u8>,
    crc: Crc32,
    chunks: u32,
    begun: u32,
    aborted: u32,
    done_at: Option<Duration>,
}

impl Flash {
    fn new(bus: &Bus) -> Self {
        Flash {
            bus: bus.clone(),
            takes: IMAGE,
            program_time: Duration::ZERO,
            verify_time: Duration::ZERO,
            free_at: Duration::ZERO,
            bytes: Vec::new(),
            crc: Crc32(0),
            chunks: 0,
            begun: 0,
            aborted: 0,
            done_at: None,
        }
    }

    fn slow(bus: &Bus, program_time: Duration) -> Self {
        Flash {
            program_time,
            ..Flash::new(bus)
        }
    }

    fn erase(&mut self, len: u32, crc: Crc32) {
        self.bytes = vec![0xFF; len as usize];
        self.crc = crc;
        self.begun += 1;
    }

    /// The time the chunks in the queue still take.
    fn queued(&self) -> Duration {
        self.free_at.saturating_sub(self.bus.now())
    }

    fn is_full(&self) -> bool {
        self.queued() > self.program_time * (QUEUE - 1)
    }

    fn program(&mut self, offset: u32, data: &[u8]) {
        let place = &mut self.bytes[offset as usize..][..data.len()];
        assert!(place.iter().all(|byte| *byte == 0xFF), "written twice");
        place.copy_from_slice(data);
        self.free_at = self.free_at.max(self.bus.now()) + self.program_time;
        self.chunks += 1;
    }

    fn is_right(&self) -> bool {
        Crc32(ww_crc::CRC32_ISO_HDLC.checksum(&self.bytes)) == self.crc
    }
}

/// Writes the chunks of a transfer to the flash.
struct FlashWriter(Rc<RefCell<Flash>>);

// --8<-- [start:writer]
impl BulkWriter for FlashWriter {
    fn begin(&mut self, offer: &Offer<'_>) -> Result<Fixed<Byte, One, u32>, BulkError> {
        let mut flash = self.0.borrow_mut();
        if offer.trait_gid != flash.takes {
            return Err(BulkError::NotForThisNode);
        }
        flash.erase(offer.size.get(), offer.crc);
        // a board that kept a part of this image over a reboot says how much
        Ok(Fixed::new(0))
    }

    fn write(&mut self, offset: Fixed<Byte, One, u32>, data: &[u8]) -> Written {
        let mut flash = self.0.borrow_mut();
        if flash.is_full() {
            return Written::Busy;
        }
        flash.program(offset.get(), data);
        Written::Taken
    }

    fn check(&mut self) -> Check {
        let mut flash = self.0.borrow_mut();
        if flash.bus.now() < flash.free_at + flash.verify_time {
            Check::Pending
        } else if flash.is_right() {
            flash.done_at = Some(flash.bus.now());
            Check::Done
        } else {
            Check::Failed(BulkError::Checksum)
        }
    }

    fn abort(&mut self) {
        self.0.borrow_mut().aborted += 1;
    }
}
// --8<-- [end:writer]

/// What the boards of a scenario run on.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Served {
    Async,
    Blocking,
    /// The async server on CAN FD
    Fd,
}

/// Runs `scenario` with each kind of boards, on buses of their own.
async fn on_each(scenario: impl AsyncFn(Served)) {
    for served in [Served::Async, Served::Blocking, Served::Fd] {
        println!("boards: {served:?}");
        LocalSet::new().run_until(scenario(served)).await;
    }
}

/// Where a board is: its leg, and its rank there.
type Place = (u8, u8);

fn chorus_node(table: &'static ww_chorus::Table, id: u8, (leg, rank): Place) -> Node<8, 4, 64, 2> {
    let mut node = Node::new(table);
    let group = JointBoard::CHORUS_LEG.at(leg);
    node.join(group, rank).expect("a member of a leg");
    node.join_role(JOINT, id - 1).expect("one role");
    node
}

/// A function that serves a joint board with a [Flash] on the async server, with one form of the link.
macro_rules! serve_async {
    ($name:ident, $framing:ty, $frame_len:literal, $driver:expr) => {
        async fn $name(bus: Bus, sim: SimNode, id: u8, place: Place, flash: Rc<RefCell<Flash>>) {
            let own = node_id(id);
            let driver = || $driver(sim.clone());
            let (mut frame, mut assembly) = ([0; $frame_len], [0; 3 * MESSAGE + $frame_len]);
            let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
            let mut node = chorus_node(JointBoard::CHORUS, id, place);
            let mut receiver = BulkReceiver::<4>::new();
            let sink = CanSink::<_, $framing>::new(driver(), own);
            let source = CanSource::<_, 64, 3, $framing>::new(driver(), own).with_groups();
            let rx: FramedRx<'_, _, _, FramingRx<'_, $framing, _, 3>> =
                FramedRx::with_slots(source, &mut assembly, MESSAGE);
            let mut board = JointBoard::new();
            let mut server = Server::new(
                link_config(),
                FramedTx::new(sink, &mut frame),
                rx,
                BusClock(bus.clone()),
                &mut scratch,
                &mut event_scratch,
            )
            .with_sessions::<0>()
            .with_chorus(&mut node, shared_time(bus.clone()))
            .with_bulk(&mut receiver, FlashWriter(flash));
            loop {
                let ready = server.wait().await;
                server.handle(ready, &mut board).await;
            }
        }
    };
}

serve_async!(serve_classic, CanFraming, 8, Driver::new);
serve_async!(serve_fd, CanFdFraming, 64, fd_driver);

fn fd_driver(sim: SimNode) -> Driver {
    Driver::fd(sim, true)
}

async fn serve_blocking(bus: Bus, sim: SimNode, id: u8, place: Place, flash: Rc<RefCell<Flash>>) {
    let own = node_id(id);
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MESSAGE + 8]);
    let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
    let mut node = chorus_node(BlockingJointBoard::CHORUS, id, place);
    let mut receiver = BulkReceiver::<4>::new();
    let writer = FlashWriter(flash);
    let shared = shared_time(bus.clone());
    // --8<-- [start:server]
    let mut server = blocking::Server::on_bus::<_, 3>(
        link_config(),
        CanSink::<_, CanFraming>::new(Driver::new(sim.clone()), own),
        CanSource::<(), 64, 3, CanFraming>::new((), own).with_groups(),
        &mut frame,
        &mut assembly,
        &mut scratch,
        &mut event_scratch,
    )
    .with_chorus(&mut node, shared)
    .with_bulk(&mut receiver, writer);
    // --8<-- [end:server]
    let mut turns = SuperLoop::new(Driver::new(sim), BusClock(bus));
    let mut board = BlockingJointBoard::new(JointBoard::new());
    loop {
        turns.turn(&mut server, &mut board, None).await;
    }
}

/// The host's interface.
struct Interface {
    sim: SimNode,
    fd: bool,
}

fn sim_frame(frame: &CanFrame) -> std::io::Result<Frame> {
    let id = Id::extended(frame.id).expect("29 bits");
    let sim = match frame.format() {
        CanFormat::Classic => Frame::classic(id, frame.data()),
        CanFormat::Fd { rate_switch } => Frame::fd(id, frame.data(), rate_switch),
    };
    sim.map_err(std::io::Error::other)
}

impl CanInterface for Interface {
    async fn send(&self, frame: &CanFrame) -> std::io::Result<()> {
        let sent = self.sim.send(sim_frame(frame)?).await;
        sent.map_err(std::io::Error::other)
    }

    async fn receive(&self) -> std::io::Result<CanFrame> {
        let frame = self.sim.recv().await.frame;
        let (id, extended) = (frame.id().raw(), frame.id().is_extended());
        let received = match frame.format() {
            Format::Classic => CanFrame::new(id, extended, frame.data()),
            Format::Fd { rate_switch } => CanFrame::fd(id, extended, frame.data(), rate_switch),
        };
        Ok(received.expect("a length of its format"))
    }

    fn take_rx_overflows(&self) -> u32 {
        0
    }

    fn is_fd(&self) -> bool {
        self.fd
    }
}

struct Board {
    key: NodeKey,
    flash: Rc<RefCell<Flash>>,
    task: JoinHandle<()>,
}

/// A bus with a host and boards.
struct Fleet {
    bus: Bus,
    can: CanBus,
    host: NodeKey,
    served: Served,
    rates: BusBitRates,
    boards: BTreeMap<u8, Board>,
}

impl Fleet {
    /// A bus of 1 Mbit/s, on CAN FD with 5 Mbit/s for the data, and no boards.
    fn new(name: &str, served: Served) -> Self {
        let data = (served == Served::Fd).then_some((BitRate::M5, 5_000_000));
        Self::at(name, served, (BitRate::M1, 1_000_000), data)
    }

    /// Bit rates come as the simulated bus and as the host have them.
    fn at(
        name: &str,
        served: Served,
        nominal: (BitRate, u32),
        data: Option<(BitRate, u32)>,
    ) -> Self {
        let (config, format) = match data {
            Some((data, _)) => (
                BusConfig::fd(nominal.0, data),
                CanFormat::Fd { rate_switch: true },
            ),
            None => (BusConfig::classic(nominal.0), CanFormat::Classic),
        };
        let bus = Bus::new(config);
        let sim = bus.attach(NodeConfig {
            rx_fifo_len: 64,
            ..NodeConfig::default()
        });
        let host = sim.key();
        let rates = BusBitRates {
            nominal: HostBitRate::new(nominal.1),
            data: data.map(|(_, data)| HostBitRate::new(data)),
        };
        // the same frames in every run
        let config = CanBusConfig::new().format(format).first_counts([0; 8]);
        let interface = Interface {
            sim,
            fd: data.is_some(),
        };
        let can = CanBus::attach(format!("bulk {name} {served:?}"), interface, config)
            .expect("a bus of its own");
        Fleet {
            bus,
            can,
            host,
            served,
            rates,
            boards: BTreeMap::new(),
        }
    }

    /// Adds boards with fast flash, three to a leg from node 1 on.
    fn with_boards(mut self, count: u8) -> Self {
        for id in 1..=count {
            self.plug(id, Flash::new(&self.bus));
        }
        self
    }

    fn plug(&mut self, id: u8, flash: Flash) {
        let mailboxes = match self.served {
            Served::Blocking => MAILBOXES,
            Served::Async | Served::Fd => NodeConfig::default().mailboxes,
        };
        let sim = controller(&self.bus, node_id(id), mailboxes);
        let key = sim.key();
        let flash = Rc::new(RefCell::new(flash));
        // the bus API has four legs; more boards than that share the places, which nobody checks here
        let place = ((id - 1) / 3 % 4, (id - 1) % 3);
        let (bus, shown) = (self.bus.clone(), Rc::clone(&flash));
        let task = match self.served {
            Served::Async => tokio::task::spawn_local(serve_classic(bus, sim, id, place, shown)),
            Served::Blocking => {
                tokio::task::spawn_local(serve_blocking(bus, sim, id, place, shown))
            }
            Served::Fd => tokio::task::spawn_local(serve_fd(bus, sim, id, place, shown)),
        };
        self.boards.insert(id, Board { key, flash, task });
    }

    /// Each node loses about one frame of `every`, the host too. The same ones in every run.
    fn lose(&self, every: u64) {
        let mut nodes: Vec<NodeKey> = self.boards.values().map(|board| board.key).collect();
        nodes.push(self.host);
        self.bus.set_faults(move |attempt| {
            let hit = scramble(attempt.number) % every;
            let unlucky = nodes.get(usize::try_from(hit).expect("a small number"))?;
            Some(Fault::Overrun(*unlucky))
        });
    }

    /// Every board there is has to take part.
    fn config(&self) -> BulkConfig {
        let nodes = self.boards.keys().map(|id| node(*id));
        // the same bytes in every run
        BulkConfig::new()
            .expect_only(nodes)
            .bit_rates(self.rates)
            .chunk_size(128)
            .number(TransferSeq::new(1))
    }

    fn transfer(&self, target: BusTarget, config: BulkConfig) -> BulkTransfer {
        BulkTransfer::new(&self.can, target, data(image()), config).expect("it fits the bus")
    }

    fn flash(&self, id: u8) -> std::cell::Ref<'_, Flash> {
        self.boards[&id].flash.borrow()
    }

    /// Board `id` has the image, and wrote each chunk once.
    fn assert_has_image(&self, id: u8) {
        let flash = self.flash(id);
        assert!(flash.bytes[..] == image()[..], "the image of board {id}");
        assert_eq!((flash.begun, flash.chunks), (1, CHUNKS), "board {id}");
    }
}

/// SplitMix64: a number that looks random, the same for the same `n`.
fn scramble(n: u64) -> u64 {
    let z = n.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn node(id: u8) -> NodeId {
    NodeId(UNib32(id.into()))
}

fn assert_verdicts(progress: &BulkProgress, expected: &[(u8, NodeStatus)]) {
    let expected: BTreeMap<_, _> = expected.iter().map(|(id, s)| (node(*id), *s)).collect();
    assert_eq!(progress.nodes, expected);
}

fn sent(progress: &BulkProgress) -> u32 {
    progress.sent.get().0
}

#[tokio::test(start_paused = true)]
async fn an_image_reaches_every_board() {
    on_each(async |served| {
        let fleet = Fleet::new("all", served).with_boards(3);
        let mut transfer = fleet.transfer(BusTarget::All, fleet.config());
        let progress = transfer.run().await.unwrap();
        let done = [1, 2, 3].map(|id| (id, NodeStatus::Done));
        assert_verdicts(&progress, &done);
        assert_eq!(sent(&progress), CHUNKS, "each chunk went out once");
        for id in 1..=3 {
            fleet.assert_has_image(id);
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn only_lost_chunks_go_again() {
    on_each(async |served| {
        let fleet = Fleet::new("loss", served).with_boards(4);
        fleet.lose(400);
        let mut transfer = fleet.transfer(BusTarget::All, fleet.config());
        let progress = transfer.run().await.unwrap();
        assert_verdicts(&progress, &[1, 2, 3, 4].map(|id| (id, NodeStatus::Done)));
        let sent = sent(&progress);
        assert!((CHUNKS + 1..CHUNKS * 2).contains(&sent), "{sent} chunks");
        for id in 1..=4 {
            fleet.assert_has_image(id);
        }
    })
    .await;
}

/// How long a transfer runs before something happens to it: some chunks are out, and more are to come.
const MIDWAY: Duration = Duration::from_millis(600);

/// The share of the bus in the tests that interrupt a transfer: slow enough for [MIDWAY] on CAN FD too.
fn slowly(config: BulkConfig, served: Served) -> BulkConfig {
    match served {
        Served::Async | Served::Blocking => config,
        Served::Fd => config.share(Share::new(100_000)),
    }
}

#[tokio::test(start_paused = true)]
async fn a_late_board_has_its_turn_after_the_others() {
    on_each(async |served| {
        let mut fleet = Fleet::new("late", served).with_boards(2);
        let config = slowly(fleet.config(), served);
        let mut transfer = fleet.transfer(BusTarget::All, config);
        assert!(timeout(MIDWAY, transfer.run()).await.is_err(), "midway");
        fleet.plug(3, Flash::new(&fleet.bus));
        let progress = transfer.run().await.unwrap();
        assert_verdicts(&progress, &[1, 2, 3].map(|id| (id, NodeStatus::Done)));
        for id in 1..=3 {
            fleet.assert_has_image(id);
        }
        assert!(sent(&progress) <= 2 * CHUNKS, "{} chunks", sent(&progress));
        let [first, late] = [1, 3].map(|id| fleet.flash(id).done_at.expect("done"));
        assert!(first < late, "{first:?} and {late:?}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn slow_flash_everywhere_slows_the_transfer() {
    on_each(async |served| {
        let mut fleet = Fleet::new("slow", served);
        for id in 1..=2 {
            fleet.plug(id, Flash::slow(&fleet.bus, Duration::from_millis(20)));
        }
        let mut transfer = fleet.transfer(BusTarget::All, fleet.config());
        let progress = transfer.run().await.unwrap();
        assert_verdicts(&progress, &[1, 2].map(|id| (id, NodeStatus::Done)));
        for id in 1..=2 {
            fleet.assert_has_image(id);
        }
        // at the full speed on CAN FD, more than ten chunks go out for each one the flash takes
        let sent = sent(&progress);
        assert!(sent < 3 * CHUNKS, "{sent} chunks");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn one_board_with_slow_flash_does_not_hold_the_others() {
    on_each(async |served| {
        let mut fleet = Fleet::new("one slow", served).with_boards(3);
        let program_time = Duration::from_millis(20);
        fleet.plug(4, Flash::slow(&fleet.bus, program_time));
        let mut transfer = fleet.transfer(BusTarget::All, fleet.config());
        let progress = transfer.run().await.unwrap();
        assert_verdicts(&progress, &[1, 2, 3, 4].map(|id| (id, NodeStatus::Done)));
        fleet.assert_has_image(4);
        for id in 1..=3 {
            fleet.assert_has_image(id);
            let done = fleet.flash(id).done_at.expect("done");
            assert!(done < program_time * CHUNKS, "board {id} at {done:?}");
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_abort_makes_the_boards_forget() {
    on_each(async |served| {
        let fleet = Fleet::new("abort", served).with_boards(2);
        let config = slowly(fleet.config(), served);
        let mut transfer = fleet.transfer(BusTarget::All, config);
        assert!(timeout(MIDWAY, transfer.run()).await.is_err(), "midway");
        transfer.abort().await.unwrap();
        fleet.bus.sleep(Duration::from_millis(50)).await;
        for id in 1..=2 {
            let flash = fleet.flash(id);
            assert_eq!((flash.begun, flash.aborted), (1, 1), "board {id}");
        }

        // the same image starts from the beginning
        let config = fleet.config().number(TransferSeq::new(2));
        let progress = fleet.transfer(BusTarget::All, config).run().await.unwrap();
        assert_verdicts(&progress, &[1, 2].map(|id| (id, NodeStatus::Done)));
        assert_eq!(sent(&progress), CHUNKS);
        for id in 1..=2 {
            assert_eq!(fleet.flash(id).begun, 2, "board {id}");
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_new_transfer_goes_on_where_the_last_one_stopped() {
    on_each(async |served| {
        let fleet = Fleet::new("resume", served).with_boards(2);
        let config = slowly(fleet.config(), served);
        let mut transfer = fleet.transfer(BusTarget::All, config);
        assert!(timeout(MIDWAY, transfer.run()).await.is_err(), "midway");
        drop(transfer);
        fleet.bus.sleep(Duration::from_secs(60)).await;

        let config = fleet.config().number(TransferSeq::new(2));
        let progress = fleet.transfer(BusTarget::All, config).run().await.unwrap();
        assert_verdicts(&progress, &[1, 2].map(|id| (id, NodeStatus::Done)));
        assert!(sent(&progress) < CHUNKS, "{} chunks", sent(&progress));
        for id in 1..=2 {
            fleet.assert_has_image(id);
        }
    })
    .await;
}

/// The time between two calls of `run` is not the boards' fault: neither for one that checks nor for one still to come.
#[tokio::test(start_paused = true)]
async fn a_pause_counts_against_no_board() {
    on_each(async |served| {
        let mut fleet = Fleet::new("pause", served);
        let mut flash = Flash::new(&fleet.bus);
        flash.verify_time = Duration::from_secs(65);
        fleet.plug(1, flash);
        let config = fleet.config().patience(Duration::from_secs(10));
        let mut transfer = fleet.transfer(BusTarget::All, config);
        let checking = timeout(Duration::from_secs(4), transfer.run()).await;
        assert!(checking.is_err(), "board 1 checks");
        assert_eq!(
            transfer.progress().borrow().nodes[&node(1)],
            NodeStatus::Checking
        );
        fleet.bus.sleep(Duration::from_secs(60)).await;
        let progress = transfer.run().await.unwrap();
        assert_verdicts(&progress, &[(1, NodeStatus::Done)]);

        let mut fleet = Fleet::new("late start", served).with_boards(1);
        let config = fleet.config().expect([node(2)]);
        let mut transfer = fleet.transfer(BusTarget::All, config);
        fleet.bus.sleep(Duration::from_secs(60)).await;
        let waiting = timeout(Duration::from_secs(3), transfer.run()).await;
        assert!(waiting.is_err(), "board 2 is still to come");
        fleet.plug(2, Flash::new(&fleet.bus));
        let progress = transfer.run().await.unwrap();
        assert_verdicts(&progress, &[1, 2].map(|id| (id, NodeStatus::Done)));
    })
    .await;
}

/// Images for two kinds of boards at the same time: each board takes its own and is busy for the other.
#[tokio::test(start_paused = true)]
async fn two_transfers_of_one_host_leave_each_other_alone() {
    on_each(async |served| {
        let mut fleet = Fleet::new("two", served).with_boards(1);
        let mut other = Flash::new(&fleet.bus);
        other.takes = JOINT;
        fleet.plug(2, other);
        let config = || fleet.config().share(Share::new(300_000));
        let mut first = fleet.transfer(BusTarget::All, config());
        let data = BulkData {
            trait_gid: JOINT,
            ..data(image())
        };
        let config = config().number(TransferSeq::new(2));
        let mut second =
            BulkTransfer::new(&fleet.can, BusTarget::All, data, config).expect("it fits the bus");
        let (first, second) = tokio::join!(first.run(), second.run());
        let (done, refused) = (
            NodeStatus::Done,
            NodeStatus::Failed(BulkError::NotForThisNode),
        );
        assert_verdicts(&first.unwrap(), &[(1, done), (2, refused)]);
        assert_verdicts(&second.unwrap(), &[(1, refused), (2, done)]);
        for id in 1..=2 {
            fleet.assert_has_image(id);
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_board_that_leaves_is_silent_and_the_others_finish() {
    on_each(async |served| {
        let fleet = Fleet::new("leaves", served).with_boards(3);
        let config = fleet.config().silent_after(Duration::from_secs(2));
        let mut transfer = fleet.transfer(BusTarget::All, slowly(config, served));
        assert!(timeout(MIDWAY, transfer.run()).await.is_err(), "midway");
        fleet.boards[&2].task.abort();
        let progress = transfer.run().await.unwrap();
        let (done, silent) = (NodeStatus::Done, NodeStatus::Silent);
        assert_verdicts(&progress, &[(1, done), (2, silent), (3, done)]);
        for id in [1, 3] {
            fleet.assert_has_image(id);
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_board_of_another_kind_refuses() {
    on_each(async |served| {
        let mut fleet = Fleet::new("other kind", served).with_boards(1);
        let mut other = Flash::new(&fleet.bus);
        other.takes = JOINT;
        fleet.plug(2, other);
        let config = fleet.config();
        let left = update(&fleet.can, image(), config).await.unwrap();
        let refused = NodeStatus::Failed(BulkError::NotForThisNode);
        assert_eq!(left, BTreeMap::from([(node(2), refused)]));
        fleet.assert_has_image(1);
        assert_eq!(fleet.flash(2).chunks, 0);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_group_gets_it_alone() {
    on_each(async |served| {
        // nodes 1 to 3 are leg 0, the others leg 1; nobody says who has to take part
        let fleet = Fleet::new("group", served).with_boards(5);
        let config = BulkConfig::new().bit_rates(fleet.rates).chunk_size(128);
        let leg = BusTarget::Group(JointBoard::CHORUS_LEG.at(0));
        let progress = fleet.transfer(leg, config).run().await.unwrap();
        assert_verdicts(&progress, &[1, 2, 3].map(|id| (id, NodeStatus::Done)));
        for id in 4..=5 {
            assert_eq!(fleet.flash(id).begun, 0, "board {id}");
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn it_keeps_to_its_share_of_the_bus() {
    on_each(async |served| {
        let fleet = Fleet::new("share", served).with_boards(3);
        let config = fleet.config().share(Share::new(200_000));
        let start = fleet.bus.now();
        let progress = fleet.transfer(BusTarget::All, config).run().await.unwrap();
        assert_eq!(sent(&progress), CHUNKS);
        let time = fleet.bus.now() - start;
        let busy = fleet
            .bus
            .log()
            .into_iter()
            .filter_map(|entry| match entry.event {
                Event::Frame { frame, .. } => Some(frame_time::worst_case(
                    true,
                    frame.data().len(),
                    fleet.rates,
                )),
                _ => None,
            });
        let load = busy.sum::<Duration>().as_secs_f64() / time.as_secs_f64();
        assert!((0.15..0.21).contains(&load), "{load}");
    })
    .await;
}

/// More urgent frames leave the transfer about 5 % of the bus. It waits for each of its messages to go out, so that the
/// boards have the time for their answers, and no healthy one is given up.
#[tokio::test(start_paused = true)]
async fn it_gets_through_beside_other_traffic() {
    const CYCLE: Duration = Duration::from_millis(10);
    on_each(async |served| {
        let fleet = Fleet::new("busy bus", served).with_boards(2);
        let busy = fleet.bus.attach(NodeConfig::default());
        let bus = fleet.bus.clone();
        let traffic = tokio::task::spawn_local(async move {
            let id = Id::standard(1).expect("11 bits");
            let frame = Frame::classic(id, &[0x55; 8]).expect("8 bytes");
            loop {
                let start = bus.now();
                // the last frames wait in the controller still
                while bus.now() < start + CYCLE.mul_f32(0.9) {
                    busy.send(frame).await.expect("a frame for every bus");
                }
                bus.sleep((start + CYCLE).saturating_sub(bus.now())).await;
            }
        });
        let config = fleet.config().silent_after(Duration::from_secs(1));
        let bytes: Arc<[u8]> = Arc::from(&image()[..64 * 128]);
        let mut transfer = BulkTransfer::new(&fleet.can, BusTarget::All, data(bytes), config)
            .expect("it fits the bus");
        let progress = transfer.run().await.unwrap();
        traffic.abort();
        assert_verdicts(&progress, &[1, 2].map(|id| (id, NodeStatus::Done)));
        assert_eq!(sent(&progress), 64, "each chunk went out once");
    })
    .await;
}

/// The boards answer other requests while a transfer has all of the bus it wants.
#[tokio::test(start_paused = true)]
async fn requests_are_answered_meanwhile() {
    // the host of the requests speaks classic CAN
    for served in [Served::Async, Served::Blocking] {
        let scenario = async {
            let fleet = Fleet::new("requests", served).with_boards(3);
            let mut transfer = fleet.transfer(BusTarget::All, fleet.config());
            let mut host = Host::new(&fleet.bus, HOST);
            let asks = async {
                for seq in 1..=20 {
                    let answers = host.ask(ALL, read(seq, item(JOINT, 1))).await;
                    let is_value = |message: &ChorusMessageOwned| matches!(message, ChorusMessageOwned::Value { seq: s, .. } if s.0 == seq);
                    let values = answers.iter().filter(|(_, message)| is_value(message));
                    assert_eq!(values.count(), 3, "request {seq}");
                }
                fleet.bus.now()
            };
            let (asked, progress) = tokio::join!(asks, transfer.run());
            assert_verdicts(
                &progress.unwrap(),
                &[1, 2, 3].map(|id| (id, NodeStatus::Done)),
            );
            let done = fleet.flash(1).done_at.expect("done");
            assert!(asked < done, "the requests came during the transfer");
        };
        LocalSet::new().run_until(scenario).await;
    }
}

/// A row of the table in the docs: 32 KiB to `boards` boards that lose one frame in `loss`.
async fn row(served: Served, boards: u8, loss: Option<u64>) -> String {
    let data_rate = (served == Served::Fd).then_some((BitRate::M2, 2_000_000));
    let name = format!("numbers {boards} {loss:?}");
    let nominal = (BitRate::K500, 500_000);
    let fleet = Fleet::at(&name, served, nominal, data_rate).with_boards(boards);
    if let Some(every) = loss {
        fleet.lose(every);
    }
    let chunk_size = match served {
        Served::Fd => CHUNK_FD,
        Served::Async | Served::Blocking => CHUNK_CLASSIC,
    };
    let bytes: Arc<[u8]> = (0..32 * 1024_u32)
        .map(|i| scramble(i.into()) as u8)
        .collect();
    let config = fleet.config().chunk_size(chunk_size);
    let start = fleet.bus.now();
    let mut transfer = BulkTransfer::new(&fleet.can, BusTarget::All, data(bytes), config)
        .expect("it fits the bus");
    let progress = transfer.run().await.expect("the bus stays open");
    let time = fleet.bus.now() - start;
    let done = |status: &NodeStatus| *status == NodeStatus::Done;
    assert!(progress.nodes.values().all(done), "{:?}", progress.nodes);
    assert_eq!(progress.nodes.len(), usize::from(boards));

    let loss = loss.map_or("none".to_owned(), |every| format!("1 in {every}"));
    let chunks = progress.chunks.get().0;
    let again = sent(&progress) - chunks;
    format!(
        "| {boards} | {loss} | {:.1} s | {chunks} | {again} |",
        time.as_secs_f64()
    )
}

/// Classic CAN and CAN FD each in a test of its own: 20 boards take every frame.
async fn table(served: Served) -> String {
    let mut table = "| Boards | Frames each loses | Time | Chunks | Sent again |\n".to_owned();
    table.push_str("|---|---|---|---|---|\n");
    for (boards, loss) in [(1, None), (20, None), (1, Some(2000)), (20, Some(2000))] {
        let row = LocalSet::new().run_until(row(served, boards, loss)).await;
        writeln!(table, "{row}").expect("a string takes it");
    }
    table
}

#[tokio::test(start_paused = true)]
async fn book_output_bulk_classic() {
    let table = table(Served::Async).await;
    book_outputs::check("chorus/bulk_classic.md", &table);
}

#[tokio::test(start_paused = true)]
async fn book_output_bulk_fd() {
    let table = table(Served::Fd).await;
    book_outputs::check("chorus/bulk_fd.md", &table);
}
