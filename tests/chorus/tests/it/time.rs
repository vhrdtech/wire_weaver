//! The bus's own time (CBUS-5): boards with drifting crystals on the simulated bus, none of them connected to a host.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use chorus::blocking_board::{BlockingBoard, BlockingJointBoard, OwnedJointBoard};
use chorus::joint_board::JointBoard;
use chorus_bus_api::JointTorque;
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::shrink_wrap::prelude::*;
use wire_weaver_client::can::discovery::{
    BusDiscovery, DiscoveryConfig, SharedClock, SwitchOutcome,
};
use wire_weaver_client::can::time::BusTime;
use wire_weaver_client::can::{CanBus, CanBusConfig};
use ww_can_sim::{
    BitRate, Bus, BusConfig, Crystal, Driver, Event as BusEvent, Fault, Node as SimNode, NodeConfig,
};
use ww_chorus::discovery::{Event, KeptId, NodeDiscovery};
use ww_chorus::time::{
    BusClock, Candidate, Leaders, Leadership, NodeTime, PERIOD, RefusedStep, SYNC_PRIORITY,
    SlewClock, Steer, TimeLeader, TimeSource,
};
use ww_chorus::ww_chorus_api::{BusBitRates, NodeId, TimeQuality};
use ww_chorus::{ChorusMessage, Node};
use ww_client_server::held::SharedTime;
use ww_device::can::{CanSink, CanSource, CanTx};
use ww_device::{Clock, FramedTx, Server, blocking};
use ww_framer::can::CanHeadBits;
use ww_framer::traits::MessageKind;
use ww_link::can::{ALL, AnonymousId, CanId, CanTransmitter};
use ww_link::{CanFraming, Kind};
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Ppb};

use crate::blocking::{MAILBOXES, Sink, Source, SuperLoop};
use crate::bus::{
    EPOCH, HOST, Host, HostInterface, MESSAGE, Rx, Served, Switches, discovery_about,
    discovery_uid, link_config, micros, node_id, on_each,
};
use crate::message::{JOINT, at, item, step, torques, write_each};

/// A board's shared clock, as its firmware would have it.
#[derive(Clone)]
struct Shared {
    crystal: Crystal,
    slewed: Rc<Cell<SlewClock>>,
}

impl Shared {
    fn now(&self) -> SharedTime {
        let local = DeviceMicros::from_raw(self.crystal.now().as_micros());
        match self.slewed.get().shared_at(local) {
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
    fn source(&self, now: DeviceMicros<u64>) -> Option<TimeSource> {
        self.slewed.get().source(now)
    }

    fn line_at(&self, local: DeviceMicros<u64>) -> Option<UnixMicros<u64>> {
        self.slewed.get().line_at(local)
    }

    fn steer(&mut self, steer: Steer) {
        let mut slewed = self.slewed.get();
        slewed.steer_from(TimeSource::Bus, steer);
        self.slewed.set(slewed);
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
    /// The settings of its part in the bus's time
    set: fn(&mut NodeTime),
    refused_leader: Rc<Cell<Option<NodeId>>>,
    refused_step: Rc<Cell<Option<RefusedStep>>>,
}

impl Board {
    /// Tells the test what torque the board applies by now, whose time it follows and what it refuses.
    fn show(&self, torque: JointTorque, time: &NodeTime) {
        if torque.get() != 0 && self.torque_at.get() == 0 {
            self.torque_at.set(micros(self.bus.now()));
        }
        self.follows.set(time.follows());
        let now = DeviceMicros::from_raw(self.clock.crystal.now().as_micros());
        self.refused_leader.set(time.refused_leader(now));
        self.refused_step.set(time.refused_step());
    }

    /// A sync line of the board gives it UTC, `off` µs wrong, for the next 10 s.
    fn lock_line(&self, off: i64) {
        let utc = EPOCH + micros(self.bus.now());
        let line = Steer {
            local: DeviceMicros::from_raw(self.clock.crystal.now().as_micros()),
            shared: UnixMicros::from_raw(utc.wrapping_add_signed(off)),
            rate: Ppb::new(0),
            error: Micros::new(1),
            quality: TimeQuality::LINE,
        };
        let mut clock = SlewClock::new();
        assert!(clock.steer_from(TimeSource::Line, line));
        self.clock.slewed.set(clock);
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
    plug_with(served, bus, id, ppb, cable, discovery, |_| {})
}

/// [plug] of a board whose part in the bus's time gets its settings from `set`.
fn plug_with(
    served: Served,
    bus: &Bus,
    id: u8,
    ppb: i32,
    cable: Duration,
    discovery: bool,
    set: fn(&mut NodeTime),
) -> Board {
    let boot = Duration::from_millis(u64::from(id) * 777);
    let board = Board {
        bus: bus.clone(),
        clock: Shared {
            crystal: Crystal::new(bus, boot, ppb),
            slewed: Rc::default(),
        },
        events: Rc::default(),
        torque_at: Rc::default(),
        follows: Rc::default(),
        set,
        refused_leader: Rc::default(),
        refused_step: Rc::default(),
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
    (shown.set)(&mut time);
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
            shown.show(board.torque, server.bus_mut().time());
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
        shown.show(board.torque, server.bus_mut().time());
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
    (shown.set)(&mut time);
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
            shown.show(board.joint().torque, server.bus_mut().time());
        }
    }
    let mut discovery = fixed_id(id);
    let mut server = server.with_discovery(&mut discovery);
    loop {
        turns.turn(&mut server, &mut board, None).await;
        while let Some(event) = server.bus_mut().take_event() {
            shown.events.borrow_mut().push(event);
        }
        shown.show(board.joint().torque, server.bus_mut().time());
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
        assert!(time.is_leader());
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
        assert_eq!(boards[0].follows.get(), None, "the leader");
        assert_eq!(boards[1].follows.get(), one);
        assert_eq!(boards[2].follows.get(), one);
        // UTC as the first board's crystal keeps it, and the boards agree
        assert!(worst(&bus, &boards) <= 20);
        let apart = torques_apart(&bus, &boards, 200_000).await;
        assert!(apart <= 5, "{apart} µs apart");

        let host = BusTime::start(&can).expect("it has timestamps");
        bus.sleep(Duration::from_secs(4)).await;
        assert!(!host.is_leader(), "better, but not for long enough");
        bus.sleep(Duration::from_secs(4)).await;
        assert!(host.is_leader(), "its clock is better");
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
            quality: TimeQuality::LINE,
        };
        let mut clock = SlewClock::new();
        assert!(clock.steer_from(TimeSource::Line, line));
        boards[1].clock.slewed.set(clock);
        bus.sleep(Duration::from_secs(4)).await;
        assert_eq!(boards[0].follows.get(), Some(NodeId(UNib32(7))));
        assert!(worst(&bus, &boards) <= 3);
    })
    .await;
}

/// The node id of [leader_at].
const LEADER: u8 = 9;

/// A time leader that knows UTC and sends its syncs at the level in `priority`: 7 is that of versions before
/// [SYNC_PRIORITY].
async fn leader_at(bus: Bus, priority: Rc<Cell<Priority>>) {
    let utc = Crystal::new(&bus, Duration::from_micros(EPOCH), 0);
    let sim = bus.attach(NodeConfig::default());
    let mut driver = Driver::new(sim).with_crystal(utc);
    let mut link = CanTransmitter::<CanFraming>::new(node_id(LEADER));
    let mut leader = TimeLeader::new(PERIOD);
    let own = Some(Candidate {
        node: NodeId(UNib32(LEADER.into())),
        uid_hash: None,
    });
    let head = CanHeadBits {
        kind: MessageKind::Full,
        channel: Kind::Data1 as u8,
    };
    loop {
        while let Some(stamp) = driver.take_tx_stamp() {
            let started = UnixMicros::from_raw(stamp.started.as_micros());
            leader.started(stamp.mark, started);
        }
        let now = DeviceMicros::from_raw(micros(bus.now()));
        if let Some(sync) = leader.poll(now, own, Some(TimeQuality::HOST)) {
            let mark = sync.seq.get().value();
            let mut buf = [0; 8];
            let message = ChorusMessage::TimeSync(sync);
            let bytes = message.to_ww_bytes(&mut buf).expect("8 bytes");
            let id = link.next_id(ALL, head, priority.get());
            driver.send(id.to_raw(), bytes, Some(mark)).await.unwrap();
        }
        bus.sleep(Duration::from_millis(1)).await;
    }
}

/// The levels node `source` sent at from `since` on, each once.
fn levels(bus: &Bus, source: u8, since: Duration) -> Vec<Priority> {
    let mut levels: Vec<_> = (bus.log().iter())
        .filter(|entry| entry.at >= since)
        .filter_map(|entry| match &entry.event {
            BusEvent::Frame { frame, .. } => CanId::from_raw(frame.id().raw()),
            _ => None,
        })
        .filter(|id| id.source == source)
        .map(|id| id.priority)
        .collect();
    levels.sort();
    levels.dedup();
    levels
}

/// Versions mix on one bus: nodes follow a leader that sends at level 7, and go on when it is updated and sends at 6.
/// When it leaves, one of them leads at 6.
#[tokio::test(start_paused = true)]
async fn boards_follow_a_leader_at_the_old_and_at_the_new_level() {
    on_each(async |served| {
        let bus = classic_bus();
        let boards = [
            plug(served, &bus, 1, 40_000, Duration::ZERO, false),
            plug(served, &bus, 2, -40_000, Duration::ZERO, false),
        ];
        let level = Rc::new(Cell::new(Priority::HIGHEST));
        let leader = tokio::task::spawn_local(leader_at(bus.clone(), level.clone()));
        bus.sleep(Duration::from_secs(8)).await;
        let follows = Some(NodeId(UNib32(LEADER.into())));
        for priority in [Priority::HIGHEST, SYNC_PRIORITY] {
            level.set(priority);
            // a sync on the wire is over
            bus.sleep(Duration::from_millis(1)).await;
            let since = bus.now();
            for _ in 0..40 {
                bus.sleep(Duration::from_millis(97)).await;
                let worst = worst(&bus, &boards);
                assert!(worst <= 3, "{worst} µs at {priority:?}");
                assert!(boards.iter().all(|board| board.follows.get() == follows));
            }
            assert_eq!(levels(&bus, LEADER, since), [priority]);
        }
        leader.abort();
        let since = bus.now();
        bus.sleep(Duration::from_secs(8)).await;
        assert_eq!(boards[1].follows.get(), Some(NodeId(UNib32(1))));
        assert_eq!(levels(&bus, 1, since), [Priority::new(6).unwrap()]);
        assert_eq!(levels(&bus, 2, since), []);
    })
    .await;
}

// --8<-- [start:leaders]
/// Takes the time of nodes 1 and 2 only, and no step over 1 ms.
fn limit_time(time: &mut NodeTime) {
    let nodes = [NodeId(UNib32(1)), NodeId(UNib32(2))];
    time.set_leaders(Leaders::only(&nodes).expect("node ids of CAN"));
    time.set_step_max(Some(Micros::new(1000)));
}
// --8<-- [end:leaders]

#[tokio::test(start_paused = true)]
async fn a_wrong_leader_moves_no_board_with_a_list_of_leaders() {
    on_each(async |served| {
        let bus = classic_bus();
        let explicit = |time: &mut NodeTime| time.set_leadership(Leadership::Explicit);
        let zero = Duration::ZERO;
        let right = plug_with(served, &bus, 1, 0, zero, false, limit_time);
        let listed = plug_with(served, &bus, 2, 30_000, zero, false, limit_time);
        let free = plug(served, &bus, 3, -30_000, zero, false);
        let wrong = plug_with(served, &bus, 4, 0, zero, false, explicit);
        for second in 0..20 {
            right.lock_line(0);
            if second >= 8 {
                wrong.lock_line(200_000);
            }
            bus.sleep(Duration::from_secs(1)).await;
            if second >= 6 {
                assert_eq!(listed.follows.get(), Some(NodeId(UNib32(1))));
                let off = listed.clock.off(&bus).expect("has the time");
                assert!(off.abs() <= 5, "{off} µs after {second} s");
            }
        }
        assert_eq!(listed.refused_leader.get(), Some(NodeId(UNib32(4))));
        assert_eq!(free.refused_leader.get(), None);
        assert_eq!(free.follows.get(), Some(NodeId(UNib32(4))));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_board_refuses_a_step_over_its_limit_and_takes_the_time_back() {
    on_each(async |served| {
        let bus = classic_bus();
        let limited = |time: &mut NodeTime| {
            limit_time(time);
            time.set_leadership(Leadership::Never);
        };
        let zero = Duration::ZERO;
        let leader = plug(served, &bus, 1, 0, zero, false);
        let board = plug_with(served, &bus, 2, 30_000, zero, false, limited);
        let run = async |off: i64, seconds: u32| {
            for _ in 0..seconds {
                leader.lock_line(off);
                bus.sleep(Duration::from_secs(1)).await;
            }
            board.clock.off(&bus).expect("has the time")
        };
        let off = run(0, 10).await;
        assert!(off.abs() <= 5, "{off} µs");
        assert_eq!(board.refused_step.get(), None);
        let off = run(500_000, 5).await;
        assert!(off.abs() <= 10, "moved by {off} µs");
        let refused = board.refused_step.get().expect("a step over the limit");
        assert_eq!(refused.leader, NodeId(UNib32(1)));
        assert!(refused.off.get().abs_diff(500_000) <= 10, "{refused:?}");
        let off = run(0, 5).await;
        assert!(off.abs() <= 5, "{off} µs");
        assert_eq!(board.refused_step.get(), None);
    })
    .await;
}
