//! A CAN bus that several programs share through the ww hub (CBUS-22), with boards on the simulated bus.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use chorus::joint_board::JointBoard;
use chorus_bus_api::Angle;
use tokio::sync::{broadcast, oneshot};
use tokio::task::{JoinHandle, LocalSet};
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::un::U23;
use wire_weaver_client::ClientConfig;
use wire_weaver_client::can::bus_client::NodeResult;
use wire_weaver_client::can::discovery::{
    BoardError, BusBitRates, BusDiscovery, DiscoveryConfig, DiscoveryEvent, Role,
};
use wire_weaver_client::can::{ALL, CanBus, CanBusConfig, ChorusPort};
use wire_weaver_client::hub::HubClient;
use ww_can_sim::{BitRate, Bus, BusConfig, NodeConfig};
use ww_chorus::discovery::{Event, KeptId};
use ww_chorus::ww_chorus_api::{ApiHashBits, Health, Heartbeat, Mode, NodeId, UidHash, Uptime};
use ww_chorus::{ChorusMessage, SyncPointIndex, SyncSeq};
use ww_client_server::ResourceIndex;
use ww_hub::HubConfig;
use ww_hub_api::{BusEntryOwned, BusNodeEntryOwned};

use crate::bus::{
    Host, HostInterface, Identity, Served, Switches, discovery_uid, plug_discovering,
};
use crate::message::IMU;
use crate::robot::RobotBus;

type Events = Rc<RefCell<Vec<Event>>>;

const fn node(id: u32) -> NodeId {
    NodeId(UNib32(id))
}

/// A hub in this process.
struct RunningHub {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl RunningHub {
    async fn stop(self) {
        self.stop.send(()).expect("the hub runs");
        self.task.await.expect("the hub ends");
    }
}

/// A board on the bus, until its task is aborted.
struct Plugged {
    events: Events,
    task: JoinHandle<()>,
}

/// A simulated bus whose interface this process has; the hub finds it by its name.
struct Lab {
    bus: Bus,
    can: CanBus,
    linger: Duration,
}

impl Lab {
    fn new(name: &str) -> Lab {
        let bus = Bus::new(BusConfig::classic(BitRate::M1));
        let interface = bus.attach(NodeConfig {
            rx_fifo_len: 32,
            ..NodeConfig::default()
        });
        let interface = HostInterface(interface, Switches::default());
        Lab {
            can: CanBus::attach(name.to_owned(), interface, CanBusConfig::new()).unwrap(),
            bus,
            linger: Duration::from_secs(30),
        }
    }

    /// The bus `name` with the joints of nodes 4 and 5 at the angles 10 and 11.
    fn with_joints(name: &str) -> Lab {
        let lab = Lab::new(name);
        lab.plug(1, Some(4), 10);
        lab.plug(2, Some(5), 11);
        lab
    }

    /// Plugs in the joint `byte`, with the node id a person gave it or none.
    fn plug(&self, byte: u8, id: Option<u32>, angle: i16) -> Plugged {
        let identity = Identity::new(byte, id.map(|id| KeptId::set(node(id))));
        let mut board = JointBoard::new();
        board.angle = Angle::new(angle);
        let events = Events::default();
        let seen = Rc::clone(&events);
        let task = plug_discovering(Served::Async, &self.bus, identity, |_| {}, board, seen);
        Plugged { events, task }
    }

    /// Plugs in an IMU as `node`: a heartbeat each second, and a publication each 20 ms unless it hangs.
    fn plug_imu(&self, node: u8, hangs: Rc<Cell<bool>>) {
        let (bus, mut imu) = (self.bus.clone(), Host::new(&self.bus, node));
        tokio::task::spawn_local(async move {
            let mut tick = 0_u32;
            loop {
                if tick.is_multiple_of(50) {
                    let heartbeat = ChorusMessage::Heartbeat(Heartbeat {
                        fixed: true,
                        uptime: Uptime::new(U23::new(tick / 50).unwrap()),
                        health: Health::Nominal,
                        mode: Mode::Operational,
                        uid_hash: UidHash(u16::from(node)),
                        api_hash: ApiHashBits(0),
                    });
                    imu.send(ALL, heartbeat).await;
                }
                if !hangs.get() {
                    let publication = ChorusMessage::Publish {
                        trait_gid: IMU,
                        item: ResourceIndex::new(UNib32(0)),
                        data: TailBytes(&[1, 2]),
                    };
                    imu.send(ALL, publication).await;
                }
                bus.sleep(Duration::from_millis(20)).await;
                tick += 1;
            }
        });
    }

    /// Where the clients of the hub connect.
    fn path(&self) -> String {
        format!("hub of {}", self.can.name())
    }

    async fn sleep(&self, time: Duration) {
        self.bus.sleep(time).await;
    }

    async fn hub(&self) -> RunningHub {
        let mut config = HubConfig::from_env().unwrap();
        config.linger = self.linger;
        config.sync = false;
        let (path, (stop, stopped)) = (self.path(), oneshot::channel());
        let task = tokio::task::spawn_local(async move {
            let stopped = async {
                // or the test ended
                let _ = stopped.await;
            };
            ww_hub::serve_in_process(&path, &config, stopped).await;
        });
        // it listens from its first poll on
        self.sleep(Duration::from_millis(1)).await;
        RunningHub { stop, task }
    }

    /// Another program on the bus, through the hub.
    async fn program(&self, discovery: DiscoveryConfig) -> Program {
        // --8<-- [start:program]
        let hub = ClientConfig::new().in_process_path(self.path());
        let can = CanBus::over_hub(self.can.name(), hub).await.unwrap();
        let discovery = Arc::new(BusDiscovery::start(&can, discovery));
        let robot = RobotBus::new(discovery, RobotBus::config());
        // --8<-- [end:program]
        Program { can, robot }
    }

    /// The bus as the hub lists it, `None` when the hub doesn't have it.
    async fn listed(&self) -> Option<BusEntryOwned> {
        let path = self.path();
        let hub = HubClient::config(|_| ClientConfig::new().in_process_path(path.clone()));
        let hub = hub.connect().await.unwrap();
        let buses = hub.buses().list().call().await.unwrap();
        buses.into_iter().find(|bus| bus.name == self.can.name())
    }

    /// The joint `byte` as the hub lists it.
    async fn listed_joint(&self, byte: u8) -> BusNodeEntryOwned {
        let bus = self.listed().await.expect("the hub has the bus");
        let is_it = |node: &BusNodeEntryOwned| {
            let info = node.info.as_ref();
            node.online && info.is_some_and(|info| info.unique_id == discovery_uid(byte))
        };
        bus.nodes.into_iter().find(is_it).expect("it is online")
    }
}

struct Program {
    can: CanBus,
    robot: RobotBus,
}

impl Program {
    fn discovery(&self) -> &BusDiscovery {
        self.robot.client().discovery()
    }

    async fn ready(&self, count: usize) {
        let wait = Duration::from_secs(8);
        let is_ready = self.robot.client().wait_nodes(count, wait).await.unwrap();
        assert!(is_ready, "{count} nodes");
    }

    /// The angle of the joint `id`: `None` when it doesn't answer.
    async fn angle(&self, id: u32) -> Result<Option<i16>, wire_weaver_client::Error> {
        let read = self.robot.node(node(id)).joint().angle().collect().await?;
        Ok(match read.get(node(id)) {
            Some(NodeResult::Ok(angle)) => Some(angle.get()),
            _ => None,
        })
    }
}

/// The addresses that sent the answers and those that sent the heartbeats `port` has now.
async fn heard(port: &mut ChorusPort) -> (Vec<u8>, Vec<u8>) {
    let (mut answers, mut heartbeats) = (vec![], vec![]);
    while let Ok(message) = tokio::time::timeout(Duration::from_millis(1), port.recv()).await {
        let message = message.expect("the port keeps up");
        let source = message.source.get();
        match ChorusMessage::from_ww_bytes(&message.bytes).unwrap() {
            ChorusMessage::Heartbeat(_) => heartbeats.push(source),
            chorus if chorus.is_reply() => answers.push(source),
            _ => {}
        }
    }
    (answers, heartbeats)
}

#[tokio::test(start_paused = true)]
async fn each_program_gets_its_own_answers_and_all_get_the_events() {
    let test = async {
        let lab = Lab::with_joints("hub two programs");
        let _hub = lab.hub().await;
        let a = lab.program(DiscoveryConfig::new()).await;
        let b = lab.program(DiscoveryConfig::new()).await;
        a.ready(2).await;
        b.ready(2).await;
        let (mut of_a, mut of_b) = (a.can.chorus(), b.can.chorus());
        for _ in 0..20 {
            let (four, five) = tokio::join!(a.angle(4), b.angle(5));
            assert_eq!((four.unwrap(), five.unwrap()), (Some(10), Some(11)));
        }
        lab.sleep(Duration::from_millis(2500)).await;
        for (port, asked) in [(&mut of_a, 4), (&mut of_b, 5)] {
            let (answers, heartbeats) = heard(port).await;
            assert_eq!(answers, [asked; 20], "one answer to each request");
            for id in [4, 5] {
                let count = heartbeats.iter().filter(|source| **source == id).count();
                assert!(count >= 2, "node {id}: {count} heartbeats");
            }
        }

        // a board that joins later is news to both
        let (mut of_a, mut of_b) = (a.discovery().events(), b.discovery().events());
        lab.plug(3, Some(6), 12);
        lab.sleep(Duration::from_secs(3)).await;
        for events in [&mut of_a, &mut of_b] {
            let mut joined = vec![];
            let mut infos = vec![];
            while let Ok(event) = events.try_recv() {
                match event {
                    DiscoveryEvent::Joined(node) => joined.push(node),
                    DiscoveryEvent::Info { node, .. } => infos.push(node),
                    _ => {}
                }
            }
            assert_eq!((joined, infos), (vec![node(6)], vec![node(6)]));
        }
        let listed = lab.listed().await.expect("the hub has the bus");
        assert_eq!(listed.programs.get(), 2);
    };
    LocalSet::new().run_until(test).await;
}

/// A program that waits for its message to be sent isn't told that the bus closed.
#[tokio::test(start_paused = true)]
async fn a_message_the_hub_took_is_sent() {
    let test = async {
        let lab = Lab::new("hub ticket");
        let _hub = lab.hub().await;
        let program = lab.program(DiscoveryConfig::new()).await;
        let sync = ChorusMessage::Sync {
            seq: UNib32(0),
            point: SyncPointIndex::new(UNib32(0)),
            n: SyncSeq::new(0),
        };
        let mut buf = [0; 16];
        let sync = sync.to_ww_bytes(&mut buf).unwrap();
        let mut port = program.can.chorus();
        let ticket = port.send_tracked(ALL, Priority::NORMAL, sync).await;
        ticket.unwrap().sent().await.unwrap();
    };
    LocalSet::new().run_until(test).await;
}

#[tokio::test(start_paused = true)]
async fn a_program_goes_on_through_the_next_hub() {
    let test = async {
        let lab = Lab::with_joints("hub restart");
        let hub = lab.hub().await;
        let program = lab.program(DiscoveryConfig::new()).await;
        program.ready(2).await;
        assert_eq!(program.angle(4).await.unwrap(), Some(10));

        hub.stop().await;
        lab.sleep(Duration::from_secs(1)).await;
        assert!(program.angle(4).await.is_err(), "not sent, so not missing");
        assert_eq!(program.can.closed(), None, "it waits for the next hub");

        let hub = lab.hub().await;
        lab.sleep(Duration::from_secs(5)).await;
        assert_eq!(program.angle(4).await.unwrap(), Some(10));
        assert_eq!(program.angle(5).await.unwrap(), Some(11));

        // without another hub the bus is over
        hub.stop().await;
        lab.sleep(Duration::from_secs(15)).await;
        let why = program.can.closed().expect("it gave up");
        assert!(why.contains("hub"), "{why}");
    };
    LocalSet::new().run_until(test).await;
}

/// The nodes `events` tells to have missed a publication.
fn missed(events: &mut broadcast::Receiver<DiscoveryEvent>) -> Vec<NodeId> {
    let mut missed = vec![];
    while let Ok(event) = events.try_recv() {
        if let DiscoveryEvent::PublishMissed(miss) = event {
            missed.push(miss.node);
        }
    }
    missed
}

#[tokio::test(start_paused = true)]
async fn a_hub_that_is_away_is_no_missed_publication() {
    let test = async {
        let lab = Lab::new("hub away liveliness");
        let hangs = Rc::new(Cell::new(false));
        lab.plug_imu(6, Rc::clone(&hangs));
        let hub = lab.hub().await;
        let program = lab.program(DiscoveryConfig::new()).await;
        let mut events = program.discovery().events();
        lab.sleep(Duration::from_secs(3)).await;
        assert_eq!(missed(&mut events), []);

        hub.stop().await;
        lab.sleep(Duration::from_secs(1)).await;
        assert_eq!(missed(&mut events), [], "nobody can hear the node");
        let _hub = lab.hub().await;
        lab.sleep(Duration::from_secs(3)).await;
        assert_eq!(missed(&mut events), []);

        // the next hub's messages are watched as before
        hangs.set(true);
        lab.sleep(Duration::from_secs(1)).await;
        assert_eq!(missed(&mut events), [node(6)]);
    };
    LocalSet::new().run_until(test).await;
}

#[tokio::test(start_paused = true)]
async fn a_node_with_a_new_id_keeps_its_key() {
    let test = async {
        let lab = Lab::with_joints("hub new id");
        let _hub = lab.hub().await;
        let a = lab.program(DiscoveryConfig::new()).await;
        let b = lab.program(DiscoveryConfig::new()).await;
        a.ready(2).await;
        b.ready(2).await;
        let before = lab.listed_joint(2).await;
        assert_eq!(before.node, node(5));

        let uid = discovery_uid(2);
        a.discovery().set_node_id(uid, node(9)).await.unwrap();
        // the board listens on its new id first; the old one is offline after 3 heartbeats
        lab.sleep(Duration::from_secs(5)).await;
        let after = lab.listed_joint(2).await;
        assert_eq!((after.node, after.key), (node(9), before.key));
        for program in [&a, &b] {
            assert_eq!(program.angle(9).await.unwrap(), Some(11));
            assert_eq!(program.angle(5).await.unwrap(), None);
        }
    };
    LocalSet::new().run_until(test).await;
}

/// The table of the hub follows the board, not the request.
#[tokio::test(start_paused = true)]
async fn a_board_behind_the_hub_tells_what_became_of_a_request() {
    let test = async {
        let lab = Lab::with_joints("hub answers");
        let _hub = lab.hub().await;
        let a = lab.program(DiscoveryConfig::new().allocator(true)).await;
        let b = lab.program(DiscoveryConfig::new()).await;
        a.ready(2).await;
        lab.sleep(Duration::from_secs(3)).await;
        assert!(!a.discovery().allocates(), "the hub does");
        let uid = discovery_uid(2);

        let refused = a.discovery().set_node_id(uid, node(64)).await;
        assert_eq!(refused, Err(BoardError::NodeIdOutOfRange));
        let refused = a.discovery().set_node_id(discovery_uid(7), node(20)).await;
        assert_eq!(refused, Err(BoardError::NoAnswer), "no such board");
        assert_eq!(a.discovery().allocations(), []);

        let mut events = b.discovery().events();
        assert_eq!(a.discovery().set_node_id(uid, node(9)).await, Ok(()));
        // its heartbeat follows its answer
        lab.sleep(Duration::from_secs(2)).await;
        assert_eq!(a.discovery().allocations(), [(node(9), uid)]);
        let allocated = DiscoveryEvent::Allocated {
            unique_id: uid,
            node: node(9),
        };
        let told = std::iter::from_fn(|| events.try_recv().ok());
        assert_eq!(told.filter(|event| *event == allocated).count(), 1);
    };
    LocalSet::new().run_until(test).await;
}

/// The hub's interface can't follow one board, so nobody could confirm its bit rates.
#[tokio::test(start_paused = true)]
async fn a_bit_rate_of_one_board_is_refused_through_the_hub_before_it_is_sent() {
    let test = async {
        let lab = Lab::new("hub bit rate");
        let Plugged { events, .. } = lab.plug(1, Some(4), 10);
        let _hub = lab.hub().await;
        let a = lab.program(DiscoveryConfig::new()).await;
        a.ready(1).await;
        let rates = BusBitRates {
            nominal: ww_chorus::ww_chorus_api::BitRate::new(500_000),
            data: None,
        };
        let uid = discovery_uid(1);
        let of_set = a.discovery().set_bit_rate(uid, rates).await;
        let of_keep = a.discovery().keep_bit_rate(uid, rates).await;
        for refused in [of_set, of_keep] {
            let refused = refused.unwrap_err();
            assert!(matches!(refused, BoardError::ThroughHub { .. }));
            assert!(refused.to_string().contains("WW_HUB=off"), "{refused}");
        }
        lab.sleep(Duration::from_secs(1)).await;
        assert!(events.borrow().is_empty(), "{:?}", events.borrow());
    };
    LocalSet::new().run_until(test).await;
}

#[tokio::test(start_paused = true)]
async fn a_program_that_dies_leaves_nothing_behind() {
    let test = async {
        let lab = Lab::with_joints("hub dead program");
        let _hub = lab.hub().await;
        let stays = lab.program(DiscoveryConfig::new().listen_only(true)).await;
        let dies = lab.program(DiscoveryConfig::new().allocator(true)).await;
        let silent = lab.plug(4, Some(7), 13);
        dies.ready(3).await;
        stays.ready(3).await;
        let programs = async || lab.listed().await.map(|bus| bus.programs.get());
        assert_eq!(programs().await, Some(2));

        // it waits for a board that left when it dies
        silent.task.abort();
        let asking = tokio::task::spawn_local(async move { dies.angle(7).await });
        lab.sleep(Duration::from_millis(1)).await;
        asking.abort();
        assert!(asking.await.is_err_and(|e| e.is_cancelled()));
        lab.sleep(Duration::from_secs(1)).await;
        assert_eq!(programs().await, Some(1));
        assert_eq!(stays.angle(4).await.unwrap(), Some(10));

        // the allocator it asked for is gone too, until another program wants one
        let Plugged { events, .. } = lab.plug(3, None, 12);
        lab.sleep(Duration::from_secs(5)).await;
        assert!(events.borrow().is_empty(), "{:?}", events.borrow());
        stays.discovery().set_role(Role::Allocator);
        lab.sleep(Duration::from_secs(5)).await;
        assert!(matches!(events.borrow()[..], [Event::NodeId(Some(_))]));

        // the hub closes the bus a while after its last program
        drop(stays);
        lab.sleep(lab.linger / 2).await;
        assert_eq!(programs().await, Some(0));
        lab.sleep(lab.linger).await;
        assert_eq!(programs().await, None);
    };
    LocalSet::new().run_until(test).await;
}

/// The programs of a hub are one host: when it leaves its node id to another PC, they go on with its new one.
#[tokio::test(start_paused = true)]
async fn the_programs_of_a_hub_follow_it_to_another_node_id() {
    let test = async {
        let lab = Lab::with_joints("hub moves");
        let interface = lab.bus.attach(NodeConfig {
            rx_fifo_len: 32,
            ..NodeConfig::default()
        });
        let interface = HostInterface(interface, Switches::default());
        let config = CanBusConfig::new();
        let other = CanBus::attach("hub moves, other PC", interface, config).unwrap();
        let config = DiscoveryConfig::new().allocator(true);
        let other_discovery = BusDiscovery::start(&other, config);
        lab.sleep(Duration::from_secs(3)).await;
        assert!(other_discovery.allocates());

        let _hub = lab.hub().await;
        let a = lab.program(config).await;
        let b = lab.program(config).await;
        lab.sleep(Duration::from_secs(6)).await;
        assert_eq!(other.own().get(), 63);
        assert!(other_discovery.allocates());
        for (program, joint, angle) in [(&a, 4, 10), (&b, 5, 11)] {
            assert_eq!(program.can.closed(), None);
            assert_eq!(program.can.own().get(), 62);
            assert_eq!(program.angle(joint).await.unwrap(), Some(angle));
            let hosts = program.discovery().hosts();
            assert_eq!(hosts.len(), 1, "the other PC, not each other");
            assert_eq!(hosts[0].node, node(63));
        }
        let hosts = other_discovery.hosts();
        assert_eq!(hosts.len(), 1, "one host for both programs");
        assert_eq!(hosts[0].node, node(62));
    };
    LocalSet::new().run_until(test).await;
}
