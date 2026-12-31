//! Discovery on a simulated CAN bus: the host's [BusDiscovery] with the allocator role, and boards that run
//! `ww_chorus`'s [NodeDiscovery] over the bus link's frames, plugged in and out while the bus runs.

use std::collections::HashMap;

use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, sleep_until};
use wire_weaver::shrink_wrap::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_chorus::ChorusMessage;
use ww_chorus::discovery::{
    Destination, Event, IdPolicy, KeptId, NodeConfig, NodeDiscovery, PseudoId, Source, Taken,
};
use ww_chorus::ww_chorus_api::{BitRate, BusBitRates, GroupId, Membership, NodeId, Rank, UniqueId};
use ww_client_server::ResourceIndex;
use ww_client_server::held::SharedTime;
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Millis};
use ww_version::{GlobalTypeId, Version, WireVersion};

use super::*;
use crate::can::discovery::{
    BoardError, BusDiscovery, CallOff, DiscoveryConfig, DiscoveryEvent, PublishMiss,
    RoleLiveliness, SharedClock, SilentBoard, SwitchOutcome, listen, node_info,
};

const API_HASH: [u8; 2] = [0x34, 0x12];

fn config(unique_id: UniqueId) -> NodeConfig<'static> {
    NodeConfig {
        unique_id,
        api_hash: &API_HASH,
        bus_wire: WireVersion::new(1, 0),
        firmware: Version::new(1, 2, 3),
        groups: &[],
        serial: None,
        max_node_id: NodeId(UNib32(63)),
        id_policy: IdPolicy::ByOrigin,
        heartbeat_period: Millis::new(1000),
        can_run_at: |_| true,
    }
}

fn uid(byte: u8) -> UniqueId {
    UniqueId([byte; 16])
}

fn id(n: u32) -> NodeId {
    NodeId(UNib32(n))
}

fn can_id(node: NodeId) -> CanNodeId {
    CanNodeId::new(u8::try_from(node.0.0).unwrap()).unwrap()
}

/// A board on the bus: its task, and what discovery told it.
struct Board {
    task: JoinHandle<()>,
    seen: Arc<Mutex<Seen>>,
}

#[derive(Default)]
struct Seen {
    node: Option<NodeId>,
    conflict: Option<NodeId>,
    events: Vec<Event>,
    /// Its application hangs: it publishes nothing, and its heartbeats go on
    is_hung: bool,
}

impl Board {
    /// Plugs a board with `unique_id` into `bus`, with the node id it kept, if any.
    fn plug(bus: &ww_can_sim::Bus, unique_id: UniqueId, kept: Option<KeptId>, seed: u32) -> Board {
        Board::plug_publishing(bus, config(unique_id), kept, seed, None)
    }

    /// [Self::plug] of a board that publishes an item of [ROLE] every `publishes`.
    fn plug_publishing(
        bus: &ww_can_sim::Bus,
        config: NodeConfig<'static>,
        kept: Option<KeptId>,
        seed: u32,
        publishes: Option<Duration>,
    ) -> Board {
        let sim = bus.attach(ww_can_sim::NodeConfig {
            rx_fifo_len: 32,
            ..ww_can_sim::NodeConfig::default()
        });
        let seen = Arc::new(Mutex::new(Seen {
            node: None,
            conflict: None,
            events: Vec::new(),
            is_hung: false,
        }));
        let discovery = NodeDiscovery::new(config, kept, None, seed);
        let task = tokio::task::spawn_local(run_board(sim, discovery, seen.clone(), publishes));
        Board { task, seen }
    }

    fn hang(&self, is_hung: bool) {
        self.seen.lock().unwrap().is_hung = is_hung;
    }

    fn node(&self) -> Option<NodeId> {
        self.seen.lock().unwrap().node
    }

    fn conflict(&self) -> Option<NodeId> {
        self.seen.lock().unwrap().conflict
    }

    fn events(&self) -> Vec<Event> {
        self.seen.lock().unwrap().events.clone()
    }

    /// Takes the board off the bus, as a power loss.
    fn unplug(self) {
        self.task.abort();
    }
}

fn source_id(source: Source) -> SourceId {
    match source {
        Source::Node(node) => SourceId::Node(can_id(node)),
        Source::Anonymous(PseudoId(bits)) => SourceId::Anonymous(AnonymousId::from_bits(bits)),
    }
}

fn address(destination: Destination) -> u8 {
    match destination {
        Destination::All => ALL,
        Destination::Allocator => ALLOCATOR,
        Destination::Node(node) => can_id(node).get(),
    }
}

/// A board's firmware: discovery over the bus link, on a shared clock locked to the time since it was plugged in.
async fn run_board(
    sim: ww_can_sim::Node,
    mut discovery: NodeDiscovery<'static>,
    seen: Arc<Mutex<Seen>>,
    publishes: Option<Duration>,
) {
    let start = Instant::now();
    let mut publish_at = publishes.map(|period| start + period);
    let now = || DeviceMicros::from_raw(u64::try_from(start.elapsed().as_micros()).unwrap());
    let mut receiver = CanReceiver::<SOURCES, PRIORITY_LEVELS, CanFraming>::unaddressed();
    receiver.set_own(discovery.node().map(can_id));
    let mut transmitter = CanTransmitter::<CanFraming>::anonymous(AnonymousId::from_bits(0));
    let mut framer = TxFramer::new(CanFormat::Classic);
    let mut assemblies: HashMap<u8, Assembly> = HashMap::new();
    let shared = || SharedTime::Locked(UnixMicros::from_raw(now().raw()));
    let mut buf = [0u8; 128];
    loop {
        if let Some(event) = discovery.due(now(), shared()) {
            seen.lock().unwrap().events.push(event);
        }
        let mut outgoing = Vec::new();
        while let Some(t) = discovery.poll_transmit(now(), &mut buf) {
            outgoing.push((t.source, t.destination, t.bytes.to_vec()));
        }
        if let (Some(period), Some(at)) = (publishes, &mut publish_at)
            && Instant::now() >= *at
        {
            *at += period;
            let is_hung = seen.lock().unwrap().is_hung;
            if let Some(node) = discovery.node().filter(|_| !is_hung) {
                outgoing.push((Source::Node(node), Destination::All, publication()));
            }
        }
        for (source, destination, bytes) in outgoing {
            transmitter.set_source(source_id(source));
            for (head, frame) in framer.frames(Kind::Data1 as u8, &bytes).unwrap() {
                let can = transmitter.next_id(address(destination), head, Priority::NORMAL);
                let frame =
                    Frame::classic(Id::extended(can.to_raw()).unwrap(), frame.data()).unwrap();
                if sim.send(frame).await.is_err() {
                    return;
                }
            }
        }
        receiver.set_own(discovery.node().map(can_id));
        {
            let mut seen = seen.lock().unwrap();
            seen.node = discovery.node();
            seen.conflict = discovery.conflict();
        }
        let switch = discovery
            .sleep(now(), shared())
            .map(|sleep| now().raw() + sleep.get());
        let wake = start
            + Duration::from_micros(discovery.poll_at().raw().min(switch.unwrap_or(u64::MAX)));
        let wake = publish_at.map_or(wake, |at| at.min(wake));
        let frame = tokio::select! {
            received = sim.recv() => received.frame,
            () = tokio::time::sleep_until(wake) => continue,
        };
        let raw = frame.id().raw();
        let Some(delivery) = receiver.receive(raw, true, frame.data()) else {
            continue;
        };
        let source = delivery.sender.source;
        let frame = CanFrame::new(raw, true, frame.data()).unwrap();
        let mut messages = Vec::new();
        assemblies
            .entry(source.get())
            .or_insert_with(|| Assembly::new(CanFormat::Classic, UNCONNECTED_MESSAGE_MAX))
            .take(delivery, &frame, |kind, message| {
                if kind == Kind::Data1 as u8 {
                    messages.push(message.to_vec());
                }
            });
        let from = match source {
            SourceId::Node(node) => Source::Node(NodeId(UNib32(u32::from(node.get())))),
            SourceId::Anonymous(pseudo) => Source::Anonymous(PseudoId(u32::from(pseudo.get()))),
        };
        for bytes in messages {
            let Taken::Mine(event) = discovery.receive(now(), from, &bytes, shared) else {
                continue;
            };
            receiver.set_own(discovery.node().map(can_id));
            seen.lock().unwrap().events.extend(event);
        }
    }
}

// --8<-- [start:start]
fn host_discovery(name: &str, bus: &ww_can_sim::Bus) -> (CanBus, BusDiscovery) {
    let (host, _) = attach_host(name, bus);
    let discovery = BusDiscovery::start(&host, DiscoveryConfig::new().allocator(true));
    (host, discovery)
}
// --8<-- [end:start]

fn online(discovery: &BusDiscovery) -> Vec<NodeId> {
    discovery
        .roster()
        .iter()
        .filter(|member| member.online)
        .map(|member| member.node)
        .collect()
}

fn drain(events: &mut broadcast::Receiver<DiscoveryEvent>) -> Vec<DiscoveryEvent> {
    std::iter::from_fn(|| events.try_recv().ok()).collect()
}

/// Hosts with one node id get each other's answers: only the request ids tell whose they are.
#[tokio::test(start_paused = true)]
async fn hosts_do_not_start_at_the_same_request_id() {
    let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
    let host = |id: u8| {
        let interface = SimInterface::new(bus.attach(ww_can_sim::NodeConfig::default()), false);
        let config = CanBusConfig::new().own(CanNodeId::new(id).unwrap());
        CanBus::attach(format!("request ids {id}"), interface, config).unwrap()
    };
    let listener = host(40);
    let mut port = listener.chorus();
    let mut seqs = vec![];
    // a node id each, so that the listener takes no frame for a repeat of another host's
    for id in 41..=48 {
        let discovery = BusDiscovery::start(&host(id), DiscoveryConfig::new());
        discovery.roll_call();
        loop {
            let message = port.recv().await.unwrap();
            assert_eq!(message.source, SourceId::Node(CanNodeId::new(id).unwrap()));
            match ChorusMessage::from_ww_bytes(&message.bytes).unwrap() {
                // it announces itself before it asks
                ChorusMessage::Host(_) => {}
                ChorusMessage::Read { seq, .. } => break seqs.push(seq),
                other => panic!("not a roll call: {other:?}"),
            }
        }
    }
    // all eight alike by chance: once in 2^98
    assert!(seqs.iter().any(|seq| *seq != seqs[0]), "{seqs:?}");
}

/// Nobody waits forever for a bus that is gone, as after an unplugged adapter.
#[tokio::test(start_paused = true)]
async fn ports_and_discovery_events_end_when_the_bus_closes() {
    use broadcast::error::RecvError;

    let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
    let (host, discovery) = host_discovery("discovery closed bus", &bus);
    let mut port = host.chorus();
    let mut events = discovery.events();
    assert_eq!(host.closed(), None);
    host.close().await.unwrap();

    let second = Duration::from_secs(1);
    let ended = tokio::time::timeout(second, port.recv()).await;
    let Ok(Err(ChorusRecvError::Closed(reason))) = ended else {
        panic!("the port is still open: {ended:?}");
    };
    assert!(reason.contains("closed by the host"), "{reason}");
    let ended = tokio::time::timeout(second, events.recv()).await;
    assert_eq!(ended.expect("the events end"), Err(RecvError::Closed));
    // one asked for later is closed too
    assert_eq!(discovery.events().recv().await, Err(RecvError::Closed));
    assert!(host.chorus().recv().await.is_err());
    assert!(discovery.stop_reason().contains("closed by the host"));
    assert_eq!(host.closed().as_deref(), Some("closed by the host"));
}

#[tokio::test(start_paused = true)]
async fn boards_get_ids_from_the_host_and_are_followed_while_plugged_in_and_out() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let (host, discovery) = host_discovery("discovery hot-plug", &bus);
            let mut events = discovery.events();
            let mut boards: Vec<Board> = (1..=3).map(|n| Board::plug(&bus, uid(n), None, u32::from(n))).collect();
            let fixed = Board::plug(&bus, uid(9), Some(KeptId::set(id(10))), 9);
            sleep(Duration::from_secs(5)).await;

            let mut ids: Vec<NodeId> = boards.iter().map(|b| b.node().expect("allocated")).collect();
            ids.push(fixed.node().unwrap());
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), 4, "distinct: {ids:?}");
            assert_eq!(fixed.node(), Some(id(10)));
            assert_eq!(online(&discovery), ids);
            assert!(discovery.roster().iter().all(|member| member.unique_id.is_some()));
            assert_eq!(discovery.allocations().len(), 3);
            let seen = drain(&mut events);
            for board in &boards {
                let node = board.node().unwrap();
                assert!(seen.contains(&DiscoveryEvent::Joined(node)), "{seen:?}");
                assert!(seen.iter().any(|e| matches!(e, DiscoveryEvent::Info { node: n, info } if *n == node && info.firmware.major == UNib32(1))));
            }

            // a board is unplugged: offline 3.5 s after its last heartbeat
            let gone = boards.remove(1);
            let gone_id = gone.node().unwrap();
            gone.unplug();
            sleep(Duration::from_secs(5)).await;
            assert!(drain(&mut events).contains(&DiscoveryEvent::Offline(gone_id)));
            assert!(!online(&discovery).contains(&gone_id));

            // a new board doesn't get its id; plugged back in, it does
            let newcomer = Board::plug(&bus, uid(20), None, 20);
            sleep(Duration::from_secs(3)).await;
            assert_ne!(newcomer.node().expect("allocated"), gone_id);
            let back = Board::plug(&bus, uid(2), None, 77);
            sleep(Duration::from_secs(3)).await;
            assert_eq!(back.node(), Some(gone_id));
            assert_eq!(online(&discovery).len(), 5);
            let stats = host.stats();
            assert_eq!(
                (stats.rx_lost, stats.duplicates, stats.gaps),
                (0, 0, 1),
                "one gap: the board plugged back in counts from its start again"
            );
        })
        .await
}

/// The role the publishing boards have.
const ROLE: GlobalTypeId = GlobalTypeId::new(517);

/// The period the bus API declares for [ROLE].
const WITHIN: Duration = Duration::from_millis(100);

/// How often the publishing boards publish it.
const PUBLISHES: Duration = Duration::from_millis(20);

/// A publication may be on the wire, and the host looks on tokio's 1 ms timer.
const SLACK: Duration = Duration::from_millis(5);

static MEMBER: [Membership; 1] = [Membership {
    group: GroupId(2),
    rank: Rank::new(0),
}];

fn publication() -> Vec<u8> {
    let message = ChorusMessage::Publish {
        trait_gid: ROLE,
        item: ResourceIndex::new(UNib32(1)),
        data: TailBytes(&[1, 2]),
    };
    let mut buf = [0u8; 16];
    message.to_ww_bytes(&mut buf).unwrap().to_vec()
}

/// [ROLE] as a bus API declares it, for the members of the group 2.
fn liveliness() -> [RoleLiveliness; 1] {
    let within = Micros::new(u32::try_from(WITHIN.as_micros()).unwrap());
    [RoleLiveliness::new(ROLE, within).groups(&[GroupId(2)])]
}

/// The events about publications among those that came.
fn publish_events(events: &mut broadcast::Receiver<DiscoveryEvent>) -> Vec<DiscoveryEvent> {
    let is_about_publications = |event: &DiscoveryEvent| {
        matches!(
            event,
            DiscoveryEvent::PublishMissed(_) | DiscoveryEvent::PublishResumed { .. }
        )
    };
    let mut events = drain(events);
    events.retain(is_about_publications);
    events
}

#[tokio::test(start_paused = true)]
async fn a_board_that_hangs_is_missed_while_its_heartbeats_go_on() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let (_host, discovery) = host_discovery("discovery liveliness", &bus);
            discovery.watch_liveliness(liveliness());
            let mut events = discovery.events();
            let kept = |n| Some(KeptId::set(id(n)));
            let board = Board::plug_publishing(&bus, config(uid(1)), kept(4), 1, Some(PUBLISHES));
            // it has another role: nothing is expected of it
            let _other = Board::plug(&bus, uid(2), kept(5), 2);
            sleep(Duration::from_secs(5)).await;
            assert_eq!(online(&discovery), [id(4), id(5)]);
            assert_eq!(publish_events(&mut events), []);

            let hung_at = Instant::now();
            board.hang(true);
            sleep(WITHIN - PUBLISHES - SLACK).await;
            assert_eq!(publish_events(&mut events), [], "within its period");
            sleep(Duration::from_secs(5)).await;
            let missed = publish_events(&mut events);
            let [DiscoveryEvent::PublishMissed(miss)] = missed[..] else {
                panic!("told once: {missed:?}");
            };
            assert_eq!((miss.node, miss.role), (id(4), ROLE));
            assert_eq!(miss.within.get(), 100_000);
            assert!(miss.since <= hung_at + SLACK, "its last publication");
            assert!(miss.since + PUBLISHES + SLACK >= hung_at);
            assert_eq!(discovery.missed_publications(), [miss]);
            assert_eq!(online(&discovery), [id(4), id(5)], "it is not offline");

            board.hang(false);
            sleep(PUBLISHES + SLACK).await;
            let resumed = publish_events(&mut events);
            let [
                DiscoveryEvent::PublishResumed {
                    node,
                    role,
                    quiet_for,
                },
            ] = resumed[..]
            else {
                panic!("told once: {resumed:?}");
            };
            assert_eq!((node, role), (id(4), ROLE));
            assert!(quiet_for > Duration::from_secs(5), "{quiet_for:?}");
            assert!(quiet_for < Duration::from_millis(5_200), "{quiet_for:?}");
            assert_eq!(discovery.missed_publications(), []);
        })
        .await
}

/// A receiver taken late misses a node that joined before; the one of the start has it.
#[tokio::test(start_paused = true)]
async fn a_node_that_joins_right_after_the_start_is_told() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let _board = Board::plug(&bus, uid(1), Some(KeptId::set(id(4))), 1);
            let (host, _) = attach_host("discovery from the start", &bus);
            let (discovery, mut events) =
                BusDiscovery::start_with_events(&host, DiscoveryConfig::new());
            sleep(Duration::from_secs(3)).await;
            assert!(discovery.roster().iter().any(|member| member.node == id(4)));
            let joined = DiscoveryEvent::Joined(id(4));
            let mut late = discovery.events();
            assert!(drain(&mut events).contains(&joined));
            assert!(!drain(&mut late).contains(&joined));
        })
        .await
}

/// Off and on again in a row: each time is told, and one shorter than the period is not.
#[tokio::test(start_paused = true)]
async fn a_flapping_board_is_told_each_time_it_misses_the_period() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let (_host, discovery) = host_discovery("discovery flapping", &bus);
            discovery.watch_liveliness(liveliness());
            let mut events = discovery.events();
            let kept = Some(KeptId::set(id(4)));
            let board = Board::plug_publishing(&bus, config(uid(1)), kept, 1, Some(PUBLISHES));
            sleep(Duration::from_secs(5)).await;
            assert_eq!(publish_events(&mut events), []);
            for quiet in [40, 300, 50, 300, 300, 40] {
                board.hang(true);
                sleep(Duration::from_millis(quiet)).await;
                board.hang(false);
                sleep(Duration::from_millis(200)).await;
                let told = publish_events(&mut events);
                if quiet < 100 {
                    assert_eq!(told, [], "{quiet} ms");
                } else {
                    use DiscoveryEvent::{PublishMissed, PublishResumed};
                    assert!(
                        matches!(told[..], [PublishMissed(_), PublishResumed { .. }]),
                        "{quiet} ms: {told:?}"
                    );
                }
            }
        })
        .await
}

/// A member of the role's group that never publishes is missed from the time it told its groups, no more once it is
/// offline, and again when it is back.
#[tokio::test(start_paused = true)]
async fn a_member_that_never_published_is_missed_while_it_is_online() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let (_host, discovery) = host_discovery("discovery silent member", &bus);
            let mut events = discovery.events();
            let plug = || {
                let member = NodeConfig {
                    groups: &MEMBER,
                    ..config(uid(1))
                };
                let kept = Some(KeptId::set(id(4)));
                Board::plug_publishing(&bus, member, kept, 1, None)
            };
            let missed_by = |miss: PublishMiss| (miss.node, miss.role);
            let board = plug();
            sleep(Duration::from_secs(5)).await;
            assert_eq!(publish_events(&mut events), [], "nothing is watched yet");

            // the group is known from the node info read before
            let asked_at = Instant::now();
            discovery.watch_liveliness(liveliness());
            sleep(Duration::from_secs(1)).await;
            let missed = publish_events(&mut events);
            let [DiscoveryEvent::PublishMissed(miss)] = missed[..] else {
                panic!("told once: {missed:?}");
            };
            assert_eq!(missed_by(miss), (id(4), ROLE));
            assert_eq!(miss.since, asked_at);

            board.unplug();
            sleep(Duration::from_secs(5)).await;
            assert_eq!(drain(&mut events), [DiscoveryEvent::Offline(id(4))]);
            assert_eq!(discovery.missed_publications(), []);

            let _board = plug();
            sleep(Duration::from_secs(5)).await;
            let missed = publish_events(&mut events);
            let [DiscoveryEvent::PublishMissed(miss)] = missed[..] else {
                panic!("told once: {missed:?}");
            };
            assert_eq!(missed_by(miss), (id(4), ROLE));
            assert_eq!(discovery.missed_publications(), [miss]);
        })
        .await
}

/// Two unique ids with one hash: the case heartbeats can't tell.
fn equal_hashes() -> (UniqueId, UniqueId) {
    let mut seen = HashMap::new();
    for i in 0u32.. {
        let mut bytes = [0u8; 16];
        bytes[..4].copy_from_slice(&i.to_le_bytes());
        let unique_id = UniqueId(bytes);
        if let Some(other) = seen.insert(unique_id.hash(), unique_id) {
            return (other, unique_id);
        }
    }
    unreachable!()
}

#[tokio::test(start_paused = true)]
async fn two_boards_on_one_node_id_end_up_on_two() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let (_host, discovery) = host_discovery("discovery conflicts", &bus);
            let mut events = discovery.events();

            // other hashes: the boards settle it, the lower hash keeps the id, the other asks the allocator
            let (a, b) = (uid(1), uid(2));
            let board_a = Board::plug(&bus, a, Some(KeptId::allocated(id(5))), 1);
            let board_b = Board::plug(&bus, b, Some(KeptId::allocated(id(5))), 2);
            sleep(Duration::from_secs(5)).await;
            let (low, high) = if a.hash() < b.hash() {
                (&board_a, &board_b)
            } else {
                (&board_b, &board_a)
            };
            assert_eq!(low.node(), Some(id(5)));
            let moved = high.node().expect("allocated");
            assert_ne!(moved, id(5));
            assert!(high.events().contains(&Event::NodeId(None)));
            assert_eq!(online(&discovery), {
                let mut ids = vec![id(5), moved];
                ids.sort();
                ids
            });
            board_a.unplug();
            board_b.unplug();
            sleep(Duration::from_secs(5)).await;
            drain(&mut events);

            // equal hashes: the host's info read gets two answers, the allocator moves one board
            let (a, b) = equal_hashes();
            let board_a = Board::plug(&bus, a, Some(KeptId::allocated(id(7))), 3);
            let board_b = Board::plug(&bus, b, Some(KeptId::allocated(id(7))), 4);
            sleep(Duration::from_secs(5)).await;
            let seen = drain(&mut events);
            assert!(
                seen.iter()
                    .any(|e| matches!(e, DiscoveryEvent::Conflict { node, .. } if *node == id(7))),
                "{seen:?}"
            );
            let (ida, idb) = (board_a.node().unwrap(), board_b.node().unwrap());
            assert_ne!(ida, idb);
            assert!(ida == id(7) || idb == id(7));
            assert!(online(&discovery).contains(&ida) && online(&discovery).contains(&idb));
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn a_bit_rate_switch_waits_for_every_board_and_reaches_one_by_its_unique_id() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let start = Instant::now();
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let interface = SimInterface::new(bus.attach(ww_can_sim::NodeConfig::default()), false);
            let switches = interface.switches.clone().unwrap();
            let config = CanBusConfig::new().first_counts([0; PRIORITY_LEVELS]);
            let host = CanBus::attach("discovery bit rate", interface, config).unwrap();
            // the boards' shared clocks start with the test's
            let config = DiscoveryConfig::new()
                .allocator(true)
                .clock(SharedClock::Since {
                    start,
                    at: UnixMicros::from_raw(0),
                });
            let discovery = BusDiscovery::start(&host, config);
            let boards: Vec<Board> = (1..=2)
                .map(|n| {
                    Board::plug(
                        &bus,
                        uid(n),
                        Some(KeptId::allocated(id(u32::from(n)))),
                        u32::from(n),
                    )
                })
                .collect();
            sleep(Duration::from_secs(2)).await;
            let rates = BusBitRates {
                nominal: BitRate::new(500_000),
                data: None,
            };
            let t = UnixMicros::from_raw(10_000_000);
            let before_t = async {
                sleep_until(start + Duration::from_millis(9_990)).await;
                assert!(boards.iter().all(|board| board.events().is_empty()));
                assert!(switches.lock().unwrap().is_empty());
            };
            let (status, ()) = tokio::join!(discovery.switch_bit_rate(rates, t), before_t);
            assert_eq!(status.unwrap(), SwitchOutcome::Switched);
            // the host's interface switched at t, on tokio's 1 ms timer
            let at_t = start + Duration::from_secs(10);
            let [(at, switched)] = switches.lock().unwrap()[..] else {
                panic!("one switch");
            };
            assert_eq!(switched, rates);
            assert!(at >= at_t, "{:?} early", at_t - at);
            assert!(at < at_t + Duration::from_millis(1), "{:?} late", at - at_t);
            assert!(Instant::now() < at_t + Duration::from_millis(500));
            for board in &boards {
                assert_eq!(
                    board.events(),
                    [Event::TryBitRate(rates), Event::SetBitRate(rates)]
                );
            }
            assert_eq!(host.bit_rates(), Some(rates));

            discovery.set_bit_rate(uid(2), rates).await.unwrap();
            sleep(Duration::from_millis(10)).await;
            assert_eq!(boards[0].events().len(), 2);
            assert_eq!(boards[1].events()[2..], [Event::TryBitRate(rates)]);
            discovery.keep_bit_rate(uid(2), rates).await.unwrap();
            sleep(Duration::from_millis(10)).await;
            assert_eq!(boards[1].events()[3..], [Event::SetBitRate(rates)]);
            assert_eq!(boards[0].events().len(), 2);
            // not confirmed: the board returns by itself
            let wrong = BusBitRates {
                nominal: BitRate::new(125_000),
                data: None,
            };
            discovery.set_bit_rate(uid(2), wrong).await.unwrap();
            sleep(Duration::from_millis(3_900)).await;
            assert_eq!(boards[1].events()[4..], [Event::TryBitRate(wrong)]);
            sleep(Duration::from_millis(200)).await;
            assert_eq!(boards[1].events()[5..], [Event::ReturnBitRate]);

            // re-addressed by its unique id: heard on its new id once it listened, offline on the old one
            discovery.set_node_id(uid(1), id(40)).await.unwrap();
            sleep(Duration::from_secs(5)).await;
            assert_eq!(boards[0].node(), Some(id(40)));
            assert_eq!(online(&discovery), [id(2), id(40)]);
            assert_eq!(discovery.allocations(), [(id(40), uid(1))]);
        })
        .await
}

/// What a board refuses changes neither the board nor the allocator's table.
#[tokio::test(start_paused = true)]
async fn a_request_to_one_board_returns_what_became_of_it() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let (_host, discovery) = host_discovery("discovery answers", &bus);
            let rates = |nominal| BusBitRates {
                nominal: BitRate::new(nominal),
                data: None,
            };
            let about = NodeConfig {
                can_run_at: |rates| rates.nominal.get() != 123_000,
                ..config(uid(1))
            };
            let board = Board::plug_publishing(&bus, about, None, 1, None);
            sleep(Duration::from_secs(5)).await;
            let table = discovery.allocations();
            assert_eq!(table, [(board.node().expect("allocated"), uid(1))]);
            let told = board.events().len();

            let refused = discovery.set_node_id(uid(1), id(64)).await;
            assert_eq!(refused, Err(BoardError::NodeIdOutOfRange));
            let refused = discovery.set_bit_rate(uid(1), rates(123_000)).await;
            assert_eq!(refused, Err(BoardError::BitRateNotSupported));
            let refused = discovery.keep_bit_rate(uid(1), rates(500_000)).await;
            let why = Box::new(BoardError::NoSuchSwitch);
            assert_eq!(refused, Err(BoardError::NotKept { why }));

            // nobody there: each ends by itself
            let start = Instant::now();
            let absent = discovery.set_node_id(uid(9), id(20)).await;
            assert_eq!(absent, Err(BoardError::NoAnswer));
            let absent = discovery.set_bit_rate(uid(9), rates(500_000)).await;
            assert_eq!(absent, Err(BoardError::NoAnswer));
            let absent = discovery.keep_bit_rate(uid(9), rates(500_000)).await;
            assert_eq!(absent, Err(BoardError::NoAnswer));
            assert!(start.elapsed() < Duration::from_secs(4));

            assert_eq!(discovery.allocations(), table);
            assert_eq!(board.events().len(), told);
            assert_eq!(discovery.set_node_id(uid(1), id(20)).await, Ok(()));
            assert_eq!(discovery.allocations(), [(id(20), uid(1))]);
            sleep(Duration::from_millis(10)).await;
            assert_eq!(board.node(), Some(id(20)));
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn a_bit_rate_switch_is_refused_before_it_is_sent_when_the_host_can_not_follow() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let interface =
                SimInterface::fixed_rates(bus.attach(ww_can_sim::NodeConfig::default()), false);
            let config = CanBusConfig::new().first_counts([0; PRIORITY_LEVELS]);
            let host = CanBus::attach("discovery fixed rates", interface, config).unwrap();
            let discovery = BusDiscovery::start(&host, DiscoveryConfig::new());
            let board = Board::plug(&bus, uid(1), Some(KeptId::allocated(id(1))), 1);
            sleep(Duration::from_secs(2)).await;
            let classic = BusBitRates {
                nominal: BitRate::new(500_000),
                data: None,
            };
            let t = UnixMicros::from_raw(10_000_000);
            let refused = discovery.switch_bit_rate(classic, t);
            assert!(
                refused
                    .await
                    .unwrap_err()
                    .contains("can't switch its bit rates")
            );
            let error = host.set_bit_rates(classic).await.unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
            sleep(Duration::from_secs(10)).await;
            assert!(board.events().is_empty(), "nothing was sent");
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn a_bit_rate_switch_the_host_may_not_make_reaches_no_board() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let interface = SimInterface {
                denied: Some("needs CAP_NET_ADMIN"),
                ..SimInterface::new(bus.attach(ww_can_sim::NodeConfig::default()), false)
            };
            let switches = interface.switches.clone().expect("it can switch");
            let config = CanBusConfig::new().first_counts([0; PRIORITY_LEVELS]);
            let host = CanBus::attach("discovery denied", interface, config).unwrap();
            let discovery = BusDiscovery::start(&host, DiscoveryConfig::new());
            let board = Board::plug(&bus, uid(1), Some(KeptId::allocated(id(1))), 1);
            sleep(Duration::from_secs(2)).await;
            let classic = BusBitRates {
                nominal: BitRate::new(500_000),
                data: None,
            };
            let t = UnixMicros::from_raw(10_000_000);
            let refused = discovery.switch_bit_rate(classic, t).await.unwrap_err();
            assert!(refused.contains("needs CAP_NET_ADMIN"), "{refused}");
            sleep(Duration::from_secs(10)).await;
            assert!(board.events().is_empty(), "nothing was sent");
            assert!(switches.lock().unwrap().is_empty());
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn a_bit_rate_switch_keeps_the_format_of_the_bus() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let (host, discovery) = host_discovery("discovery format", &bus);
            let fd = BusBitRates {
                nominal: BitRate::new(500_000),
                data: Some(BitRate::new(2_000_000)),
            };
            let t = UnixMicros::from_raw(10_000_000);
            let refused = discovery.switch_bit_rate(fd, t);
            assert!(refused.await.unwrap_err().contains("classic CAN bus"));
            let error = host.set_bit_rates(fd).await.unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn a_bit_rate_switch_without_every_board_brings_the_bus_back() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let start = Instant::now();
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let interface = SimInterface::new(bus.attach(ww_can_sim::NodeConfig::default()), false);
            let switches = interface.switches.clone().unwrap();
            let config = CanBusConfig::new().first_counts([0; PRIORITY_LEVELS]);
            let host = CanBus::attach("discovery called off", interface, config).unwrap();
            let old = host.bit_rates().unwrap();
            let config = DiscoveryConfig::new().clock(SharedClock::Since {
                start,
                at: UnixMicros::from_raw(0),
            });
            let discovery = BusDiscovery::start(&host, config);
            let stays = Board::plug(&bus, uid(1), Some(KeptId::allocated(id(1))), 1);
            let leaves = Board::plug(&bus, uid(2), Some(KeptId::allocated(id(2))), 2);
            sleep(Duration::from_secs(2)).await;
            let rates = BusBitRates {
                nominal: BitRate::new(250_000),
                data: None,
            };
            let near = UnixMicros::from_raw(2_500_000);
            let refused = discovery.switch_bit_rate(rates, near).await;
            assert!(refused.unwrap_err().contains("1000 ms ahead"));

            // committed, and unplugged before the switch: the others go there, and return
            let t = UnixMicros::from_raw(6_000_000);
            let (outcome, second, ()) = tokio::join!(
                discovery.switch_bit_rate(rates, t),
                discovery.switch_bit_rate(rates, t),
                async {
                    sleep_until(start + Duration::from_secs(5)).await;
                    leaves.unplug();
                }
            );
            assert!(second.unwrap_err().contains("another bit-rate switch"));
            let why = CallOff::NotThere(id(2));
            assert_eq!(outcome.unwrap(), SwitchOutcome::CalledOff(why));
            assert_eq!(
                stays.events(),
                [Event::TryBitRate(rates), Event::ReturnBitRate]
            );
            let taken: Vec<_> = switches.lock().unwrap().iter().map(|s| s.1).collect();
            assert_eq!(taken, [rates, old]);
            assert_eq!(host.bit_rates(), Some(old));

            // the next one runs; a dropped future doesn't stop it
            let t = UnixMicros::from_raw(15_000_000);
            let dropped = tokio::time::timeout(
                Duration::from_millis(10),
                discovery.switch_bit_rate(rates, t),
            );
            assert!(dropped.await.is_err());
            sleep_until(start + Duration::from_secs(16)).await;
            assert_eq!(stays.events().last(), Some(&Event::SetBitRate(rates)));
            assert_eq!(host.bit_rates(), Some(rates));
        })
        .await
}

/// Frames on `bus` the host's interface `host` sent.
fn sent_by(bus: &ww_can_sim::Bus, host: ww_can_sim::NodeKey) -> usize {
    bus.log()
        .iter()
        .filter(|entry| {
            matches!(entry.event, ww_can_sim::Event::Frame { sender, .. } if sender == host)
        })
        .count()
}

#[tokio::test(start_paused = true)]
async fn listening_sends_nothing_and_a_roll_call_reads_every_node() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let (host, key) = attach_host("discovery listen", &bus);
            let _boards = [
                Board::plug(&bus, uid(1), Some(KeptId::allocated(id(3))), 1),
                Board::plug(&bus, uid(2), Some(KeptId::allocated(id(9))), 2),
            ];
            let heard = listen(&host, Duration::from_millis(1500), false).await;
            let nodes: Vec<_> = heard.nodes.iter().map(|n| n.member.node).collect();
            assert_eq!(nodes, [id(3), id(9)]);
            assert!(heard.nodes.iter().all(|n| n.info.is_none()));
            assert_eq!(sent_by(&bus, key), 0, "listening sends nothing");

            let heard = listen(&host, Duration::from_millis(1500), true).await;
            let infos: Vec<_> = heard
                .nodes
                .iter()
                .map(|n| (n.member.node, n.info.as_ref().map(|i| i.unique_id)))
                .collect();
            assert_eq!(infos, [(id(3), Some(uid(1))), (id(9), Some(uid(2)))]);
            assert!(heard.conflicts.is_empty());
            assert_eq!(heard.closed, None);
            assert!(sent_by(&bus, key) > 0);

            let info = node_info(&host, id(9), Duration::from_secs(3)).await;
            assert_eq!(info.map(|i| i.unique_id), Some(uid(2)));
            let absent = node_info(&host, id(20), Duration::from_secs(3)).await;
            assert!(absent.is_none());
        })
        .await
}

/// A bus that closes ends the listening at once, with what was heard and the reason: in the window, and while the
/// answers of the roll call are waited for.
#[tokio::test(start_paused = true)]
async fn a_bus_that_closes_ends_the_listening_with_what_was_heard() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let cases = [("window", 60_000, 1200), ("answers", 1500, 2900)];
            for (name, window, close_at) in cases {
                let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
                let (host, _) = attach_host(&format!("discovery closed {name}"), &bus);
                let _board = Board::plug(&bus, uid(1), Some(KeptId::allocated(id(3))), 1);
                let start = Instant::now();
                let close = async {
                    sleep(Duration::from_millis(close_at)).await;
                    host.close().await.unwrap();
                };
                let listening = listen(&host, Duration::from_millis(window), true);
                let (heard, ()) = tokio::join!(listening, close);
                assert!(start.elapsed() < Duration::from_secs(4), "{name}");
                let nodes: Vec<_> = heard.nodes.iter().map(|n| n.member.node).collect();
                assert_eq!(nodes, [id(3)], "{name}");
                assert_eq!(heard.nodes[0].info.is_some(), name == "answers");
                let reason = heard.closed.as_deref();
                assert_eq!(reason, Some("CAN bus closed: closed by the host"), "{name}");
            }
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn a_board_on_a_fixed_id_in_use_is_silent_until_set_node_id_names_it() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
            let (host, discovery) = host_discovery("discovery fixed ids", &bus);
            let mut events = discovery.events();
            let holder = Board::plug(&bus, uid(1), Some(KeptId::set(id(5))), 1);
            sleep(Duration::from_secs(3)).await;
            let newcomer = Board::plug(&bus, uid(2), Some(KeptId::set(id(5))), 2);
            sleep(Duration::from_secs(5)).await;
            assert_eq!(holder.node(), Some(id(5)));
            assert_eq!((newcomer.node(), newcomer.conflict()), (None, Some(id(5))));
            assert_eq!(newcomer.events(), [Event::IdConflict(id(5))]);
            let silent = SilentBoard {
                unique_id: uid(2),
                node: id(5),
                holder: Some(uid(1)),
            };
            assert_eq!(discovery.silent(), [silent]);
            let told = drain(&mut events);
            let told = told
                .iter()
                .filter(|e| **e == DiscoveryEvent::Silent(silent));
            assert_eq!(told.count(), 1);
            let heard = listen(&host, Duration::from_millis(2100), false).await;
            assert_eq!(heard.silent.len(), 1, "without a roll call");
            assert_eq!(heard.silent[0].unique_id, uid(2));

            discovery.set_node_id(uid(2), id(6)).await.unwrap();
            sleep(Duration::from_secs(7)).await;
            assert_eq!((newcomer.node(), newcomer.conflict()), (Some(id(6)), None));
            assert_eq!(
                newcomer.events().last(),
                Some(&Event::NodeId(Some(KeptId::set(id(6)))))
            );
            assert_eq!(online(&discovery), [id(5), id(6)]);
            assert!(discovery.silent().is_empty());
        })
        .await
}

/// The nodes know a connection by the host's node id: with another one it ends, and the bus stays open.
#[tokio::test(start_paused = true)]
async fn a_host_that_leaves_its_node_id_to_another_ends_its_connections_with_the_reason() {
    let bus = ww_can_sim::Bus::new(BusConfig::classic(ww_can_sim::BitRate::M1));
    let host = |number: u32| {
        let interface = SimInterface::new(bus.attach(ww_can_sim::NodeConfig::default()), false);
        let config = CanBusConfig::new()
            .first_counts([0; PRIORITY_LEVELS])
            .host_id(HostId(number));
        CanBus::attach(format!("discovery moves {number}"), interface, config).unwrap()
    };
    let (stays, moves) = (host(1), host(2));
    let _stays = BusDiscovery::start(&stays, DiscoveryConfig::new());
    let _moves = BusDiscovery::start(&moves, DiscoveryConfig::new());
    let node = can_id(id(5));
    let (_tx, mut rx) = moves.open(node, 64, ClientTap::default()).unwrap();
    let ended = rx.read_message().await.unwrap_err();
    assert!(
        ended.contains("it is node 62 now: connect again"),
        "{ended}"
    );
    assert_eq!((stays.own(), moves.own()), (can_id(id(63)), can_id(id(62))));
    assert_eq!(moves.closed(), None);
    assert!(moves.open(node, 64, ClientTap::default()).is_ok());
}
