//! The bus's own time (CBUS-5): boards with drifting crystals on the simulated bus, none of them connected to a host.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use chorus::blocking_board::{BlockingBoard, BlockingJointBoard, OwnedJointBoard};
use chorus::joint_board::JointBoard;
use chorus_bus_api::JointTorque;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver_client::can::discovery::{
    BusDiscovery, DiscoveryConfig, SharedClock, SwitchOutcome,
};
use wire_weaver_client::can::time::BusTime;
use wire_weaver_client::can::{CanBus, CanBusConfig};
use ww_can_sim::{
    BitRate, Bus, BusConfig, Crystal, Driver, Fault, Node as SimNode, NodeConfig,
};
use ww_chorus::Node;
use ww_chorus::discovery::{Event, KeptId, NodeDiscovery};
use ww_chorus::time::{BusClock, NodeTime, PERIOD, Steer, TimeSource};
use ww_chorus::ww_chorus_api::{BusBitRates, NodeId};
use ww_client_server::held::SharedTime;
use ww_device::can::{CanSink, CanSource};
use ww_device::{Clock, FramedTx, Server, blocking};
use ww_link::CanFraming;
use ww_link::can::{ALL, AnonymousId};
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Ppb};

use crate::blocking::{MAILBOXES, Sink, Source, SuperLoop};
use crate::bus::{
    EPOCH, HOST, Host, HostInterface, MESSAGE, Rx, Served, Switches, discovery_about,
    discovery_uid, link_config, micros, node_id, on_each,
};
use crate::message::{JOINT, at, item, step, torques, write_each};

/// A board's shared clock, as its firmware would have it: here it takes each point at once instead of slewing.
#[derive(Clone)]
struct Shared {
    crystal: Crystal,
    line: Rc<Cell<Option<(TimeSource, Steer)>>>,
}

impl Shared {
    fn now(&self) -> SharedTime {
        let local = DeviceMicros::from_raw(self.crystal.now().as_micros());
        match self.shared_at(local) {
            Some(shared) => SharedTime::Locked(shared),
            None => SharedTime::Free,
        }
    }

    /// How far it is from UTC, in µs. `None` without the time.
    fn off(&self, bus: &Bus) -> Option<i64> {
        let SharedTime::Locked(shared) = self.now() else {
            return None;
        };
        Some(shared.raw() as i64 - (EPOCH + micros(bus.now())) as i64)
    }
}

// --8<-- [start:clock]
impl BusClock for Shared {
    fn source(&self) -> Option<TimeSource> {
        self.line.get().map(|(source, _)| source)
    }

    fn shared_at(&self, local: DeviceMicros<u64>) -> Option<UnixMicros<u64>> {
        let (_, line) = self.line.get()?;
        let passed = i128::from(local.raw()) - i128::from(line.local.raw());
        let passed = passed * (1_000_000_000 + i128::from(line.rate.get())) / 1_000_000_000;
        let shared = i128::from(line.shared.raw()) + passed;
        Some(UnixMicros::from_raw(u64::try_from(shared).expect("UTC")))
    }

    fn steer(&mut self, steer: Steer) {
        self.line.set(Some((TimeSource::Bus, steer)));
    }
}
// --8<-- [end:clock]

/// What a test sees of a board.
#[derive(Clone)]
pub(crate) struct Board {
    bus: Bus,
    clock: Shared,
    events: Rc<RefCell<Vec<Event>>>,
    /// When it took its torque, µs since the bus was made
    torque_at: Rc<Cell<u64>>,
    follows: Rc<Cell<Option<NodeId>>>,
}

impl Board {
    /// Tells the test what torque the board applies by now and whose time it follows.
    fn show(&self, torque: JointTorque, follows: Option<NodeId>) {
        if torque.get() != 0 && self.torque_at.get() == 0 {
            self.torque_at.set(micros(self.bus.now()));
        }
        self.follows.set(follows);
    }
}

/// Plugs in joint `id - 1` as node `id`, `cable` along the bus with a crystal `ppb` fast. With `discovery` it joins the
/// bus with that id fixed, else it just has it.
pub(crate) fn plug(
    served: Served,
    bus: &Bus,
    id: u8,
    ppb: i32,
    cable: Duration,
    discovery: bool,
) -> Board {
    let boot = Duration::from_millis(u64::from(id) * 777);
    let board = Board {
        bus: bus.clone(),
        clock: Shared {
            crystal: Crystal::new(bus, boot, ppb),
            line: Rc::default(),
        },
        events: Rc::default(),
        torque_at: Rc::default(),
        follows: Rc::default(),
    };
    let shown = board.clone();
    let mailboxes = match served {
        Served::Async => NodeConfig::default().mailboxes,
        Served::Blocking | Served::Owned => MAILBOXES,
    };
    let sim = bus.attach(NodeConfig {
        mailboxes,
        rx_fifo_len: 32,
        cable,
        ..NodeConfig::default()
    });
    match served {
        Served::Async => tokio::task::spawn_local(serve(sim, id, discovery, shown)),
        Served::Blocking => {
            let board = serve_blocking::<BlockingJointBoard>(sim, id, discovery, shown);
            tokio::task::spawn_local(board)
        }
        Served::Owned => {
            let board = serve_blocking::<OwnedJointBoard>(sim, id, discovery, shown);
            tokio::task::spawn_local(board)
        }
    };
    board
}

async fn serve(sim: SimNode, id: u8, discover: bool, shown: Board) {
    let driver = || Driver::new(sim.clone()).with_crystal(shown.clock.crystal.clone());
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MESSAGE + 8]);
    let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
    let mut node = Node::<8, 4, 64, 2>::new(JointBoard::CHORUS);
    node.join_role(JOINT, id - 1).expect("one role");
    let clock = shown.clock.clone();
    let shared = move || clock.now();
    let mut time = NodeTime::new(PERIOD);
    let mut board = JointBoard::new();
    let (sink, source) = match discover {
        true => (
            CanSink::<_, CanFraming>::anonymous(driver(), AnonymousId::from_bits(0)),
            CanSource::unaddressed(driver()).with_groups(),
        ),
        false => (
            CanSink::new(driver(), node_id(id)),
            CanSource::new(driver(), node_id(id)).with_groups(),
        ),
    };
    let config = link_config();
    // --8<-- [start:time]
    let server = Server::new(
        config,
        FramedTx::new(sink, &mut frame),
        Rx::with_slots(source, &mut assembly, MESSAGE),
        shown.clock.crystal.clone(),
        &mut scratch,
        &mut event_scratch,
    )
    .with_sessions::<0>()
    .with_chorus(&mut node, shared)
    .with_time(&mut time, shown.clock.clone());
    // --8<-- [end:time]
    if !discover {
        let mut server = server;
        loop {
            let ready = server.wait().await;
            server.handle(ready, &mut board).await;
            shown.show(board.torque, server.bus_mut().time().follows());
        }
    }
    let mut discovery = fixed_id(id);
    let mut server = server.with_discovery(&mut discovery);
    loop {
        let ready = server.wait().await;
        server.handle(ready, &mut board).await;
        while let Some(event) = server.bus_mut().take_event() {
            shown.events.borrow_mut().push(event);
        }
        shown.show(board.torque, server.bus_mut().time().follows());
    }
}

/// The part in discovery of the board whose node id is set to `id`.
fn fixed_id(id: u8) -> NodeDiscovery<'static> {
    let kept = Some(KeptId::set(NodeId(UNib32(id.into()))));
    NodeDiscovery::new(discovery_about(discovery_uid(id)), kept, None, id.into())
}

/// [serve] on the blocking server.
async fn serve_blocking<B: BlockingBoard>(sim: SimNode, id: u8, discover: bool, shown: Board) {
    let driver = || Driver::new(sim.clone()).with_crystal(shown.clock.crystal.clone());
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MESSAGE + 8]);
    let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
    let mut node = Node::<8, 4, 64, 2>::new(B::CHORUS);
    node.join_role(JOINT, id - 1).expect("one role");
    let clock = shown.clock.clone();
    let shared = move || clock.now();
    let mut time = NodeTime::new(PERIOD);
    let mut board = B::new(JointBoard::new());
    let (sink, source): (Sink, Source) = match discover {
        true => (
            CanSink::anonymous(driver(), AnonymousId::from_bits(0)),
            CanSource::unaddressed(()).with_groups(),
        ),
        false => (
            CanSink::new(driver(), node_id(id)),
            CanSource::new((), node_id(id)).with_groups(),
        ),
    };
    let server = blocking::Server::on_bus::<_, 3>(
        link_config(),
        sink,
        source,
        &mut frame,
        &mut assembly,
        &mut scratch,
        &mut event_scratch,
    )
    .with_chorus(&mut node, shared)
    .with_time(&mut time, shown.clock.clone());
    let mut turns = SuperLoop::new(driver(), shown.clock.crystal.clone());
    if !discover {
        let mut server = server;
        loop {
            turns.turn(&mut server, &mut board, None).await;
            shown.show(board.joint().torque, server.bus_mut().time().follows());
        }
    }
    let mut discovery = fixed_id(id);
    let mut server = server.with_discovery(&mut discovery);
    loop {
        turns.turn(&mut server, &mut board, None).await;
        while let Some(event) = server.bus_mut().take_event() {
            shown.events.borrow_mut().push(event);
        }
        shown.show(board.joint().torque, server.bus_mut().time().follows());
    }
}

/// The bus as a host has it, with its hardware timestamps.
fn host_bus(bus: &Bus, name: &str) -> (CanBus, Switches) {
    let node = bus.attach(NodeConfig {
        rx_fifo_len: 32,
        ..NodeConfig::default()
    });
    let switches = Switches::default();
    let interface = HostInterface(node, switches.clone());
    let can = CanBus::attach(name, interface, CanBusConfig::new()).expect("a new name");
    (can, switches)
}

/// The boards' largest distance from UTC, in µs. All of them have the time.
fn worst(bus: &Bus, boards: &[Board]) -> i64 {
    let off = |board: &Board| board.clock.off(bus).expect("has the time").abs();
    boards.iter().map(off).max().expect("boards")
}

/// The torques of all joints at `lead` from now, for boards nobody is connected to: how far apart they took them, in µs.
async fn torques_apart(bus: &Bus, boards: &[Board], lead: u64) -> u64 {
    let mut host = Host::new(bus, HOST);
    let values = torques(&[1; 12]);
    host.send(ALL, write_each(0, item(JOINT, 0), &values)).await;
    let when = micros(bus.now()) + lead;
    host.send(ALL, at(0, EPOCH + when, &step(0, 1))).await;
    bus.sleep(Duration::from_micros(lead + 10_000)).await;
    let taken: Vec<u64> = boards.iter().map(|board| board.torque_at.get()).collect();
    let (first, last) = (taken.iter().min().unwrap(), taken.iter().max().unwrap());
    assert!(first.abs_diff(when) <= 50, "{taken:?} at {when}");
    last - first
}

fn classic_bus() -> Bus {
    Bus::new(BusConfig::classic(BitRate::M1))
}

#[tokio::test(start_paused = true)]
async fn boards_without_a_session_act_and_switch_bit_rates_at_one_time() {
    on_each(async |served| {
        let bus = classic_bus();
        let (can, switches) = host_bus(&bus, &format!("bus time {served:?}"));
        // Sling's stages: 100 m of cable
        let boards = [
            plug(served, &bus, 1, 50_000, Duration::ZERO, true),
            plug(served, &bus, 2, -50_000, Duration::from_nanos(50), true),
            plug(served, &bus, 5, 13_000, Duration::from_nanos(250), true),
            plug(served, &bus, 9, -2_000, Duration::from_nanos(500), true),
        ];
        // --8<-- [start:host]
        let time = BusTime::start(&can).expect("it has timestamps");
        // --8<-- [end:host]
        bus.sleep(Duration::from_secs(6)).await;
        assert!(time.is_master());
        for _ in 0..40 {
            bus.sleep(Duration::from_millis(97)).await;
            let worst = worst(&bus, &boards);
            assert!(worst <= 3, "{worst} µs");
        }
        let apart = torques_apart(&bus, &boards, 500_000).await;
        assert!(apart <= 5, "{apart} µs apart");

        let clock = SharedClock::Since {
            start: tokio::time::Instant::now() - bus.now(),
            at: UnixMicros::from_raw(EPOCH),
        };
        let discovery = BusDiscovery::start(&can, DiscoveryConfig::new().clock(clock));
        bus.sleep(Duration::from_secs(3)).await;
        let rates = BusBitRates {
            nominal: ww_chorus::ww_chorus_api::BitRate::new(500_000),
            data: None,
        };
        let t = UnixMicros::from_raw(EPOCH + micros(bus.now()) + 1_500_000);
        let outcome = discovery.switch_bit_rate(rates, t).await.unwrap();
        assert_eq!(outcome, SwitchOutcome::Switched);
        assert_eq!(*switches.lock().unwrap(), [rates]);
        for board in &boards {
            let events = board.events.borrow();
            assert!(
                events.ends_with(&[Event::TryBitRate(rates), Event::SetBitRate(rates)]),
                "{events:?}"
            );
        }
        bus.sleep(Duration::from_secs(2)).await;
        assert!(worst(&bus, &boards) <= 3);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_board_gives_the_time_on_when_the_host_goes() {
    on_each(async |served| {
        let bus = classic_bus();
        let (can, _) = host_bus(&bus, &format!("bus time, host goes {served:?}"));
        let boards = [
            plug(served, &bus, 1, 40_000, Duration::ZERO, false),
            plug(served, &bus, 2, -40_000, Duration::ZERO, false),
            plug(served, &bus, 3, 5_000, Duration::ZERO, false),
        ];
        let host = BusTime::start(&can).expect("it has timestamps");
        // errors repeat a frame: the attempt that got through counts, and of a frame received twice the first
        bus.set_faults(|attempt| match attempt.number % 7 {
            2 => Some(Fault::Error(ww_can_sim::Field::Data)),
            5 => Some(Fault::LastEofBit { missed_by: vec![] }),
            _ => None,
        });
        bus.sleep(Duration::from_secs(20)).await;
        assert!(worst(&bus, &boards) <= 3);
        drop(host);
        bus.sleep(Duration::from_secs(10)).await;
        let one = Some(NodeId(UNib32(1)));
        assert_eq!(boards[0].follows.get(), None, "the master");
        assert_eq!(boards[1].follows.get(), one);
        assert_eq!(boards[2].follows.get(), one);
        // UTC as the first board's crystal keeps it, and the boards agree
        assert!(worst(&bus, &boards) <= 20);
        let apart = torques_apart(&bus, &boards, 200_000).await;
        assert!(apart <= 5, "{apart} µs apart");

        let host = BusTime::start(&can).expect("it has timestamps");
        bus.sleep(Duration::from_secs(4)).await;
        assert!(host.is_master(), "its clock is better");
        assert!(worst(&bus, &boards) <= 3);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_board_with_the_time_serves_a_bus_without_a_host() {
    on_each(async |served| {
        let bus = classic_bus();
        let boards = [
            plug(served, &bus, 4, 20_000, Duration::ZERO, false),
            plug(served, &bus, 7, -30_000, Duration::ZERO, false),
        ];
        bus.sleep(Duration::from_secs(5)).await;
        assert_eq!(bus.log(), [], "nobody has the time");
        // a sync line locks
        let line = Steer {
            local: DeviceMicros::from_raw(boards[1].clock.crystal.now().as_micros()),
            shared: UnixMicros::from_raw(EPOCH + micros(bus.now())),
            rate: Ppb::new(30_001),
            error: Micros::new(1),
        };
        boards[1].clock.line.set(Some((TimeSource::Line, line)));
        bus.sleep(Duration::from_secs(4)).await;
        assert_eq!(boards[0].follows.get(), Some(NodeId(UNib32(7))));
        assert!(worst(&bus, &boards) <= 3);
    })
    .await;
}
