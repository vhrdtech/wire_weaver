//! Several hosts on one bus, and what a single false message does there (CBUS-27), with boards on the async and the
//! blocking server.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use chorus::joint_board::JointBoard;
use tokio::sync::broadcast::Receiver;
use wire_weaver::shrink_wrap::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::un::U23;
use wire_weaver_client::can::discovery::{BusDiscovery, DiscoveryConfig, DiscoveryEvent};
use wire_weaver_client::can::time::BusTime;
use wire_weaver_client::can::{ALL, ALLOCATOR, CanBus, CanBusConfig, HostId};
use ww_can_sim::{BitRate, Bus, BusConfig, NodeConfig};
use ww_chorus::discovery::{ALLOCATOR_GID, Event, KeptId};
use ww_chorus::ww_chorus_api::args::{AllocateArgs, allocator};
use ww_chorus::ww_chorus_api::{
    ApiHashBits, Health, Heartbeat, Mode, NodeId, UidHash, UniqueId, Uptime,
};
use ww_chorus::{ChorusMessage, ChorusTarget};
use ww_client_server::ResourceIndex;

use crate::bus::{
    Host, HostInterface, Identity, Served, Switches, discovery_uid, node_id, on_each,
    plug_discovering,
};

const fn node(id: u32) -> NodeId {
    NodeId(UNib32(id))
}

/// A program with the role of the allocator, on an interface of its own.
struct Program {
    can: CanBus,
    discovery: BusDiscovery,
    events: Receiver<DiscoveryEvent>,
}

impl Program {
    /// On the default node id of a host. Of two, the one with the lower `host` keeps what both have.
    fn plug(bus: &Bus, name: &str, host: u32) -> Program {
        let interface = bus.attach(NodeConfig {
            rx_fifo_len: 32,
            ..NodeConfig::default()
        });
        let interface = HostInterface(interface, Switches::default());
        let config = CanBusConfig::new().host_id(HostId(host));
        let can = CanBus::attach(format!("hosts {name} {host}"), interface, config).unwrap();
        let config = DiscoveryConfig::new().allocator(true);
        let (discovery, events) = BusDiscovery::start_with_events(&can, config);
        Program {
            can,
            discovery,
            events,
        }
    }

    fn own(&self) -> u8 {
        self.can.own().get()
    }

    fn events(&mut self) -> Vec<DiscoveryEvent> {
        std::iter::from_fn(|| self.events.try_recv().ok()).collect()
    }
}

/// A board without a node id: what discovery told it.
fn plug_board(served: Served, bus: &Bus, byte: u8) -> Rc<RefCell<Vec<Event>>> {
    let events: Rc<RefCell<Vec<Event>>> = Rc::default();
    let identity = Identity::new(byte, None);
    let board = JointBoard::new();
    plug_discovering(served, bus, identity, |_| {}, board, Rc::clone(&events));
    events
}

/// The only id a board was given.
fn given(events: &Rc<RefCell<Vec<Event>>>) -> KeptId {
    match events.borrow()[..] {
        [Event::NodeId(Some(kept))] => kept,
        ref other => panic!("not one new id: {other:?}"),
    }
}

fn classic_bus() -> Bus {
    Bus::new(BusConfig::classic(BitRate::M1))
}

/// A heartbeat with the unique-id hash that wins against every other.
fn false_heartbeat() -> ChorusMessage<'static> {
    ChorusMessage::Heartbeat(Heartbeat {
        fixed: true,
        uptime: Uptime::new(U23::new(9).unwrap()),
        health: Health::Nominal,
        mode: Mode::Operational,
        uid_hash: UidHash(0),
        api_hash: ApiHashBits(0),
    })
}

#[tokio::test(start_paused = true)]
async fn two_hosts_started_together_give_each_board_one_id() {
    on_each(async |served| {
        let bus = classic_bus();
        let name = format!("together {served:?}");
        let mut low = Program::plug(&bus, &name, 1);
        let mut high = Program::plug(&bus, &name, 0x8000_0000);
        let boards = [1, 2].map(|byte| plug_board(served, &bus, byte));
        bus.sleep(Duration::from_secs(6)).await;

        assert_eq!(
            low.own(),
            63,
            "of two that start, the lower host id keeps it"
        );
        assert!(low.discovery.allocates());
        assert!(!high.discovery.allocates());
        let ids = boards.each_ref().map(|board| given(board).node);
        // the free id the other host took depends on which ids the boards had by then
        let mut all = [ids[0], ids[1], node(63), node(high.own().into())];
        all.sort();
        assert!(all.windows(2).all(|pair| pair[0] != pair[1]), "{all:?}");
        for (program, other) in [(&low, HostId(0x8000_0000)), (&high, HostId(1))] {
            let hosts = program.discovery.hosts();
            assert_eq!(hosts.len(), 1);
            assert_eq!((hosts[0].host, hosts[0].starting), (other, false));
            assert_eq!(program.discovery.roster().len(), 2, "a host is no node");
        }
        let (from, to) = (node(63), node(high.own().into()));
        let moved = DiscoveryEvent::OwnNodeMoved { from, to };
        assert!(high.events().contains(&moved));
        let of_low = low.events();
        assert!(!of_low.contains(&moved), "{of_low:?}");
        assert!(of_low.contains(&DiscoveryEvent::Allocates(true)));

        // the other one takes over, and gives a new board an id neither board has
        low.can.close().await.unwrap();
        drop(low);
        bus.sleep(Duration::from_secs(5)).await;
        assert!(high.discovery.allocates());
        assert!(high.discovery.hosts().is_empty());
        let newcomer = plug_board(served, &bus, 3);
        bus.sleep(Duration::from_secs(4)).await;
        assert!(!ids.contains(&given(&newcomer).node));
    })
    .await;
}

/// The host that gives the time says so, by the election that is there: no second one.
#[tokio::test(start_paused = true)]
async fn a_host_tells_that_it_gives_the_time() {
    on_each(async |served| {
        let bus = classic_bus();
        let name = format!("time {served:?}");
        let leads = Program::plug(&bus, &name, 1);
        let other = Program::plug(&bus, &name, 2);
        let time = BusTime::start(&leads.can).expect("it has timestamps");
        let _board = plug_board(served, &bus, 1);
        bus.sleep(Duration::from_secs(6)).await;
        assert!(time.is_leader());
        assert!(other.discovery.hosts()[0].time_leader);
        assert!(!leads.discovery.hosts()[0].time_leader);
        drop(time);
        bus.sleep(Duration::from_secs(1)).await;
        assert!(!other.discovery.hosts()[0].time_leader);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_board_gets_its_id_among_a_thousand_false_requests() {
    on_each(async |served| {
        let bus = classic_bus();
        let program = Program::plug(&bus, &format!("flood {served:?}"), 1);
        bus.sleep(Duration::from_secs(2)).await;
        assert!(program.discovery.allocates());

        let board = plug_board(served, &bus, 1);
        let mut attacker = Host::new(&bus, 40);
        for i in 0..1_000_u32 {
            let mut unique_id = [0xff; 16];
            unique_id[..4].copy_from_slice(&i.to_le_bytes());
            let mut args = [0; 32];
            let args = AllocateArgs {
                unique_id: UniqueId(unique_id),
                preferred: None,
            }
            .to_ww_bytes(&mut args)
            .unwrap();
            let request = ChorusMessage::Call {
                seq: UNib32(0),
                target: ChorusTarget::Item {
                    trait_gid: ALLOCATOR_GID,
                    item: ResourceIndex::new(UNib32(allocator::ALLOCATE)),
                },
                args: TailBytes(args),
            };
            attacker.send(ALLOCATOR, request).await;
            bus.sleep(Duration::from_millis(2)).await;
        }
        bus.sleep(Duration::from_secs(9)).await;
        let taken = given(&board).node;
        let table = program.discovery.allocations();
        assert_eq!(table, [(taken, discovery_uid(1))], "the real board only");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn one_false_heartbeat_moves_neither_a_host_nor_a_board() {
    on_each(async |served| {
        let bus = classic_bus();
        let mut program = Program::plug(&bus, &format!("heartbeat {served:?}"), 1);
        let board = plug_board(served, &bus, 1);
        bus.sleep(Duration::from_secs(5)).await;
        let kept = given(&board);
        program.events();

        let id = u8::try_from(kept.node.0.0).unwrap();
        for id in [program.own(), id] {
            let mut attacker = Host::new(&bus, id);
            attacker.send(ALL, false_heartbeat()).await;
            bus.sleep(Duration::from_secs(5)).await;
        }
        let told = [Event::NodeId(Some(kept)), Event::OwnIdHeard(kept.node)];
        assert_eq!(board.borrow()[..], told, "it keeps its id");
        assert_eq!(program.own(), 63);
        assert!(program.discovery.allocates());
        assert_eq!(program.can.stats().own_source, 1, "counted");
        let allocations = program.discovery.allocations();
        assert_eq!(allocations, [(kept.node, discovery_uid(1))]);
        let moved = |event: &DiscoveryEvent| {
            matches!(
                event,
                DiscoveryEvent::OwnNodeMoved { .. }
                    | DiscoveryEvent::Allocates(_)
                    | DiscoveryEvent::Allocated { .. }
            )
        };
        let events = program.events();
        assert!(!events.iter().any(moved), "{events:?}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_host_that_hears_a_board_on_its_id_twice_moves() {
    on_each(async |served| {
        let bus = classic_bus();
        let program = Program::plug(&bus, &format!("moves {served:?}"), 1);
        let board = plug_board(served, &bus, 1);
        bus.sleep(Duration::from_secs(5)).await;
        let mut other = Host::new(&bus, 63);
        for _ in 0..2 {
            other.send(ALL, false_heartbeat()).await;
            bus.sleep(Duration::from_secs(1)).await;
        }
        let taken = given(&board).node;
        let own = program.can.own();
        assert_ne!(own, node_id(63));
        assert_ne!(u32::from(own.get()), taken.0.0, "the board's");
        assert!(program.discovery.allocates(), "it keeps its role");
        // it sends from the new id
        let newcomer = plug_board(served, &bus, 2);
        bus.sleep(Duration::from_secs(4)).await;
        let id = given(&newcomer).node;
        assert_ne!(id, taken);
        assert_ne!(id.0.0, u32::from(own.get()));
    })
    .await;
}
