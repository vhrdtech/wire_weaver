//! Two or three buses, and the nodes on them.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::Duration;

use embassy_futures::join::join;
use tokio::sync::{Notify, mpsc};
use wire_weaver::Priority;
use ww_can_sim::{BitRate, Bus, BusConfig, Crystal, Driver, Node, NodeConfig};
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::redundant::{
    BusHealth, CopyWindow, FirstCopy, GoOn, Majority, PassRule, RedundantCan, Stop,
};
use ww_device::can::{CanRx, CanRxFrame, CanTx};
use ww_framer::can::CanHeadBits;
use ww_link::can::{ALL, CanNodeId, CanReceiver, CanTransmitter};
use ww_link::{CanFdFraming, CanForm, CanFraming};

type Can<const BUSES: usize> = RedundantCan<NoopRawMutex, Driver, Crystal, BUSES>;

const M1: NonZeroU32 = NonZeroU32::new(1_000_000).unwrap();
const M2: NonZeroU32 = NonZeroU32::new(2_000_000).unwrap();
pub const WINDOW: CopyWindow = CopyWindow::classic(M1);

/// Runs `test` where nodes can be started.
pub async fn run(test: impl Future<Output = ()>) {
    tokio::task::LocalSet::new().run_until(test).await;
}

pub const fn us(us: u64) -> Duration {
    Duration::from_micros(us)
}

pub const fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// The numbers of buses each test runs with.
pub const COUNTS: [usize; 2] = [2, 3];

pub struct World {
    pub buses: Vec<Bus>,
    pub is_fd: bool,
}

impl World {
    /// Classic buses at 1 Mbit/s.
    pub fn classic(buses: usize) -> Self {
        Self::of(buses, || BusConfig::classic(BitRate::M1), false)
    }

    /// CAN FD buses at 1 and 2 Mbit/s.
    pub fn fd(buses: usize) -> Self {
        Self::of(buses, || BusConfig::fd(BitRate::M1, BitRate::M2), true)
    }

    fn of(buses: usize, config: impl Fn() -> BusConfig, is_fd: bool) -> Self {
        let first = Bus::new(config());
        let more: Vec<_> = (1..buses).map(|_| first.beside(config())).collect();
        World {
            buses: [first].into_iter().chain(more).collect(),
            is_fd,
        }
    }

    pub async fn sleep(&self, time: Duration) {
        self.buses[0].sleep(time).await;
    }

    /// Until nothing waits any more, and every window is over.
    pub async fn settle(&self) {
        self.sleep(ms(20)).await;
    }

    fn driver(&self, node: &Node) -> Driver {
        if self.is_fd {
            Driver::fd(node.clone(), true)
        } else {
            Driver::new(node.clone())
        }
    }
}

/// A received message.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Got {
    pub from: u8,
    pub priority: Priority,
    pub number: u16,
}

/// The number of a message with wrong bytes.
pub const WRONG: u16 = u16::MAX;

/// When a node passes a frame on.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Rule {
    FirstCopy,
    /// A majority, and the last bus alone goes on
    GoOn,
    /// A majority, and the last bus alone passes nothing on
    Stop,
}

/// What a node is like.
#[derive(Copy, Clone, Debug)]
pub struct Setup {
    pub tx_queue: usize,
    pub rx_queue: usize,
    /// Its driver drops the frames that wait when they are cancelled and at bus-off.
    pub cancels: bool,
    /// Its controllers stamp received frames.
    pub stamps: bool,
    /// Its first counts.
    pub first_count: u8,
    pub rule: Rule,
    /// The controller of this bus gives every third frame with a wrong byte.
    pub wrong_on: Option<usize>,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            tx_queue: 3,
            rx_queue: 31,
            cancels: true,
            stamps: true,
            first_count: 0,
            rule: Rule::FirstCopy,
            wrong_on: None,
        }
    }
}

impl Setup {
    pub fn node(&self, bus: &Bus) -> Node {
        bus.attach(NodeConfig {
            mailboxes: self.tx_queue,
            rx_fifo_len: self.rx_queue,
            cancel_at_bus_off: self.cancels,
            ..NodeConfig::default()
        })
    }
}

struct Order {
    priority: Priority,
    number: u16,
    len: usize,
}

/// A node on all buses, or on bus 0 only. It is switched off when dropped.
pub struct Station {
    pub id: u8,
    /// Its controller on each bus.
    pub nodes: Vec<Node>,
    health: Option<Health>,
    got: Rc<RefCell<Vec<Got>>>,
    orders: mpsc::UnboundedSender<Order>,
    /// Sends that failed
    pub failed: Rc<Cell<usize>>,
    /// Sends that ended, and the longest one
    pub done: Rc<Cell<(usize, Duration)>>,
    /// Reads nothing while set
    pub stalled: Rc<Cell<bool>>,
    awake: Rc<Notify>,
    /// Frames its bus link receiver found missing before a frame, or repeated
    pub link: Rc<Cell<(u32, u32)>>,
    task: Task,
}

impl Drop for Station {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// What the tasks of a station share with the test.
#[derive(Clone)]
struct Shared {
    got: Rc<RefCell<Vec<Got>>>,
    failed: Rc<Cell<usize>>,
    done: Rc<Cell<(usize, Duration)>>,
    stalled: Rc<Cell<bool>>,
    awake: Rc<Notify>,
    link: Rc<Cell<(u32, u32)>>,
}

/// The bytes of a message after its number.
const FILL: u8 = 0xA5;

/// A driver whose controller may damage received bytes after it checked the CRC.
struct Receiver {
    driver: Driver,
    is_faulty: bool,
    frames: usize,
}

impl CanRx for Receiver {
    type Error = std::convert::Infallible;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Self::Error> {
        let frame = self.driver.receive(buf).await?;
        self.frames += 1;
        if self.is_faulty && self.frames.is_multiple_of(3) {
            buf[self.frames % frame.len] ^= 1 << (self.frames % 8);
        }
        Ok(frame)
    }

    fn take_rx_overflows(&mut self) -> u32 {
        self.driver.take_rx_overflows()
    }
}

async fn receive<F: CanForm>(own: u8, mut rx: impl CanRx, shared: Shared) {
    let own = CanNodeId::new(own).unwrap();
    let mut link = CanReceiver::<64, 8, F>::new(own);
    let mut buf = [0; 64];
    loop {
        while shared.stalled.get() {
            shared.awake.notified().await;
        }
        let Ok(frame) = rx.receive(&mut buf).await else {
            panic!("a simulated driver doesn't fail");
        };
        if let Some(delivery) = link.receive(frame.id, frame.extended, frame.len, frame.heard()) {
            let is_right = buf[2..frame.len].iter().all(|byte| *byte == FILL);
            shared.got.borrow_mut().push(Got {
                from: delivery.sender.source.get(),
                priority: delivery.priority,
                number: match is_right {
                    true => u16::from_le_bytes([buf[0], buf[1]]),
                    false => WRONG,
                },
            });
        }
        let stats = link.stats();
        shared.link.set((stats.gaps, stats.duplicates));
    }
}

async fn send<F: CanForm>(
    own: u8,
    first_count: u8,
    mut tx: impl CanTx,
    mut orders: mpsc::UnboundedReceiver<Order>,
    shared: Shared,
) {
    let own = CanNodeId::new(own).unwrap();
    let counts = ww_link::can::TxCounts::starting_at([first_count; 8]);
    let mut link = CanTransmitter::<F>::with_counts(own, counts);
    while let Some(order) = orders.recv().await {
        let mut data = [FILL; 64];
        data[..2].copy_from_slice(&order.number.to_le_bytes());
        let id = link.next_id(ALL, CanHeadBits::default(), order.priority);
        let started = tokio::time::Instant::now();
        if tx
            .send(id.to_raw(), &data[..order.len], None)
            .await
            .is_err()
        {
            shared.failed.set(shared.failed.get() + 1);
        }
        let (count, longest) = shared.done.get();
        shared.done.set((count + 1, longest.max(started.elapsed())));
    }
}

impl Station {
    /// A node on all buses.
    pub fn new(world: &World, id: u8, setup: Setup) -> Self {
        Self::on(world, id, setup, world.buses.len())
    }

    /// A node on bus 0 only, without anything of redundancy.
    pub fn single(world: &World, id: u8, setup: Setup) -> Self {
        Self::on(world, id, setup, 1)
    }

    fn on(world: &World, id: u8, setup: Setup, buses: usize) -> Self {
        let nodes: Vec<_> = (world.buses[..buses].iter())
            .map(|bus| setup.node(bus))
            .collect();
        let shared = Shared {
            got: Rc::default(),
            failed: Rc::default(),
            done: Rc::default(),
            stalled: Rc::default(),
            awake: Rc::default(),
            link: Rc::default(),
        };
        let (orders, taken) = mpsc::unbounded_channel();
        let halves = Halves {
            is_fd: world.is_fd,
            id,
            first_count: setup.first_count,
            orders: taken,
            shared: shared.clone(),
            wrong_on: setup.wrong_on,
        };
        let crystal = Crystal::new(&world.buses[0], ms(7), 0);
        let driver = |node: &Node| {
            let driver = world.driver(node);
            let driver = match setup.stamps {
                true => driver.with_crystal(crystal.clone()),
                false => driver,
            };
            match setup.cancels {
                true => driver,
                false => driver.keeping_stale_frames(),
            }
        };
        let (task, health) = match &nodes[..] {
            [node] => {
                let (tx, rx) = (driver(node), driver(node));
                (tokio::task::spawn_local(halves.run(tx, rx)), None)
            }
            [a, b] => redundant::<2, FirstCopy>([a, b], driver, crystal.clone(), halves),
            [a, b, c] => {
                let redundant = match setup.rule {
                    Rule::FirstCopy => redundant::<3, FirstCopy>,
                    Rule::GoOn => redundant::<3, Majority<GoOn>>,
                    Rule::Stop => redundant::<3, Majority<Stop>>,
                };
                redundant([a, b, c], driver, crystal.clone(), halves)
            }
            _ => panic!("1 to 3 buses"),
        };
        Station {
            id,
            nodes,
            health,
            got: shared.got,
            orders,
            failed: shared.failed,
            done: shared.done,
            stalled: shared.stalled,
            awake: shared.awake,
            link: shared.link,
            task,
        }
    }

    /// Queues a message for sending, `len` bytes long.
    pub fn say_with(&self, number: u16, priority: Priority, len: usize) {
        let order = Order {
            priority,
            number,
            len,
        };
        self.orders.send(order).expect("the node runs");
    }

    pub fn say(&self, number: u16) {
        self.say_with(number, Priority::NORMAL, 8);
    }

    pub fn wake(&self) {
        self.stalled.set(false);
        self.awake.notify_one();
    }

    /// The numbers of the messages it got from `other`, in order.
    pub fn heard(&self, other: &Station) -> Vec<u16> {
        self.heard_at(other, None)
    }

    pub fn heard_at(&self, other: &Station, priority: Option<Priority>) -> Vec<u16> {
        let got = self.got.borrow();
        got.iter()
            .filter(|got| got.from == other.id && priority.is_none_or(|p| p == got.priority))
            .map(|got| got.number)
            .collect()
    }

    /// Forgets the messages it got.
    pub fn forget(&self) {
        self.got.borrow_mut().clear();
    }

    /// What it knows of each bus.
    pub fn health(&self) -> Vec<BusHealth> {
        self.health.as_ref().expect("a node on all buses")()
    }
}

/// What the tasks of a station run with.
struct Halves {
    is_fd: bool,
    id: u8,
    first_count: u8,
    orders: mpsc::UnboundedReceiver<Order>,
    shared: Shared,
    wrong_on: Option<usize>,
}

impl Halves {
    async fn run(self, tx: impl CanTx, rx: impl CanRx) {
        if self.is_fd {
            self.run_as::<CanFdFraming>(tx, rx).await;
        } else {
            self.run_as::<CanFraming>(tx, rx).await;
        }
    }

    async fn run_as<F: CanForm>(self, tx: impl CanTx, rx: impl CanRx) {
        let shared = self.shared.clone();
        let sending = send::<F>(self.id, self.first_count, tx, self.orders, self.shared);
        join(sending, receive::<F>(self.id, rx, shared)).await;
    }
}

type Task = tokio::task::JoinHandle<()>;
type Health = Box<dyn Fn() -> Vec<BusHealth>>;

/// Starts a node on `BUSES` buses.
fn redundant<const BUSES: usize, V: PassRule + 'static>(
    nodes: [&Node; BUSES],
    driver: impl Fn(&Node) -> Driver,
    crystal: Crystal,
    halves: Halves,
) -> (Task, Option<Health>) {
    let window = match halves.is_fd {
        true => CopyWindow::fd(M1, M2),
        false => WINDOW,
    };
    let can = Rc::new(Can::new(nodes.map(&driver), crystal, window));
    let receivers = std::array::from_fn(|bus| Receiver {
        driver: driver(nodes[bus]),
        is_faulty: halves.wrong_on == Some(bus),
        frames: 0,
    });
    let kept = can.clone();
    let task = tokio::task::spawn_local(async move {
        let (tx, rx) = can.split_voting::<V, _, 63, 64>(receivers);
        halves.run(tx, rx).await;
    });
    (task, Some(Box::new(move || kept.health().to_vec())))
}
