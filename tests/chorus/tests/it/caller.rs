//! A node that asks the robot's joints with `client = "embedded_bus"` (CLT-130).

use std::rc::Rc;
use std::time::Duration;

use chorus::joint_board::JointBoard;
use chorus_bus_api::{Angle, JointTorque};
use std::cell::RefCell;
use std::sync::Arc;
use tokio::task::{JoinHandle, LocalSet};
use wire_weaver::shrink_wrap::{SerializeShrinkWrapOwned, UNib32};
use wire_weaver_client::can::discovery::{BusDiscovery, DiscoveryConfig};
use wire_weaver_client::can::{CanBus, CanBusConfig};
use ww_can_sim::{BitRate, Bus, BusConfig, Driver, Fault, NodeConfig};
use ww_chorus::ChorusMessageOwned;
use ww_chorus::Node;
use ww_chorus::discovery::KeptId;
use ww_client_server::ww_si::Millis;
use ww_device::can::{CanSink, CanSource};
use ww_device::chorus::caller::{AskError, BusCaller, Listener, NodeError, NodeId, Published};
use ww_device::{FramedTx, Server};
use ww_link::CanFraming;
use ww_version::WireVersion;

use crate::bus::{
    BusClock, HOST, Host, HostInterface, Identity, MESSAGE, Robot, Rx, Served, Switches, TORSO,
    controller, link_config, node_id, plug_discovering, serve_discovering, shared_time,
};

mod robot {
    use wire_weaver::prelude::*;

    ww_codegen!(
        chorus_bus_api :: Robot for RobotBus,
        client = "embedded_bus", no_alloc = true, use_async = true,
    );
}

use robot::{Leg, RobotBus, Spine};

/// The nodes a caller of the tests keeps.
const NODES: usize = 16;
type Caller = BusCaller<NODES, { robot::ANSWER_LEN }, { robot::REQUEST_LEN }, BusClock>;

const WITHIN: Millis<u32> = Millis::new(20);
/// For the first request to a node, which reads its info too.
const FIRST_WITHIN: Millis<u32> = Millis::new(150);

fn node(id: u8) -> NodeId {
    NodeId(UNib32(id.into()))
}

/// Runs a board without a role of its own as node `id`, whose tasks ask with the returned client.
fn asks(
    bus: &Bus,
    id: u8,
    listeners: &'static [&'static dyn Listener],
) -> RobotBus<'static, BusClock> {
    let caller: &'static Caller = Box::leak(Box::new(BusCaller::with_clock(BusClock(bus.clone()))));
    tokio::task::spawn_local(run(bus.clone(), id, caller, listeners));
    RobotBus::new(caller)
}

async fn run<const N: usize>(
    bus: Bus,
    id: u8,
    caller: &'static BusCaller<N, { robot::ANSWER_LEN }, { robot::REQUEST_LEN }, BusClock>,
    listeners: &'static [&'static dyn Listener],
) {
    let id = node_id(id);
    let sim = controller(&bus, id, NodeConfig::default().mailboxes);
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MESSAGE + 8]);
    let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
    // the other joints don't answer for it: it is in none of their groups
    let mut joint = Node::<8, 4, 64, 2>::new(JointBoard::CHORUS);
    let mut board = JointBoard::default();
    let source = CanSource::<_, 64, 3>::new(Driver::new(sim.clone()), id).with_groups();
    let sink = CanSink::<_, CanFraming>::new(Driver::new(sim), id);
    let mut server = Server::new(
        link_config(),
        FramedTx::new(sink, &mut frame),
        Rx::with_slots(source, &mut assembly, MESSAGE),
        BusClock(bus.clone()),
        &mut scratch,
        &mut event_scratch,
    )
    .with_sessions::<0>()
    .with_chorus(&mut joint, shared_time(bus))
    .with_caller(caller, listeners);
    loop {
        let ready = server.wait().await;
        server.handle(ready, &mut board).await;
    }
}

/// Plugs in the joint `i` as node `i + 1`, with `change` applied to what it tells about itself.
fn joint(bus: &Bus, i: u8, change: impl FnOnce(&mut Identity)) -> JoinHandle<()> {
    let mut identity = Identity::new(i + 1, Some(KeptId::set(node(i + 1))));
    change(&mut identity);
    let mut board = JointBoard::new();
    board.angle = Angle::new(i.into());
    let join = move |node: &mut Node<8, 4, 64, 2>| {
        node.join(JointBoard::CHORUS_LEG.at(i / 3), i % 3).unwrap();
    };
    plug_discovering(Served::Async, bus, identity, join, board, Rc::default())
}

/// The robot's joints, 12 as in [Robot], each one taking part in discovery: `i` is node `i + 1`, in leg `i / 3`, at the
/// angle `i`. Ready when each has its id.
async fn joints() -> Bus {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    for i in 0..12 {
        joint(&bus, i, |_| {});
    }
    bus.sleep(Duration::from_secs(3)).await;
    bus
}

#[tokio::test(start_paused = true)]
async fn all_joints_answer_a_read() {
    let scenario = async {
        let sim = joints().await;
        let bus = asks(&sim, HOST, &[]);

        let read = |within| bus.all().joint().angle().read().collect::<NODES>(within);
        let angles = read(FIRST_WITHIN).await.expect("it was sent");
        assert!(angles.is_all_ok(), "{angles:?}");
        let mut of: Vec<_> = angles
            .values()
            .map(|(node, angle)| (node.0.0, *angle))
            .collect();
        of.sort_by_key(|(node, _)| *node);
        let expected = (0..12_u8).map(|i| (u32::from(i) + 1, Angle::new(i.into())));
        assert_eq!(of, expected.collect::<Vec<_>>());

        // the nodes are known now: it ends with the last answer
        let before = sim.now();
        assert!(read(WITHIN).await.expect("it was sent").is_all_ok());
        assert!(sim.now() - before < Duration::from_millis(10));
    };
    LocalSet::new().run_until(scenario).await;
}

#[tokio::test(start_paused = true)]
async fn a_leg_takes_a_torque_each_at_the_step() {
    let scenario = async {
        let sim = joints().await;
        let bus = asks(&sim, HOST, &[]);
        let leg = bus.group(Leg::new(1).expect("there are four"));
        let read = async || {
            let read = leg.torque().read().collect::<3>(WITHIN).await;
            let read = read.expect("it was sent");
            assert!(read.is_all_ok(), "{read:?}");
            [4, 5, 6].map(|id| match read.get(node(id)) {
                Some(Ok(torque)) => *torque,
                other => panic!("{id}: {other:?}"),
            })
        };

        let torques = [10, 20, 30].map(JointTorque::new);
        let written = leg.torque().write_each(&torques);
        let written = written
            .collect::<3>(FIRST_WITHIN)
            .await
            .expect("it was sent");
        assert!(written.is_all_ok(), "{written:?}");
        assert_eq!(read().await, [JointTorque::new(0); 3], "staged");

        bus.sync().step().send().await.expect("it was sent");
        assert_eq!(read().await, torques);

        let too_many = [JointTorque::new(0); 4];
        let sent = leg.torque().write_each(&too_many).send().await;
        assert_eq!(sent, Err(AskError::TooManyValues));
        let nobody = bus.group(Spine).angle().read().collect::<2>(WITHIN).await;
        assert_eq!(nobody.expect("it was sent").unknown(), 2);
    };
    LocalSet::new().run_until(scenario).await;
}

#[tokio::test(start_paused = true)]
async fn a_node_that_cant_say_its_version_is_not_trusted() {
    let scenario = async {
        // no discovery on these
        let robot = Robot::new(Served::Async);
        let bus = asks(&robot.bus, HOST, &[]);
        let angle = bus.node(node(1)).joint().angle().read();
        let angle = angle.collect::<1>(FIRST_WITHIN).await.expect("it was sent");
        let of = angle.get(node(1));
        assert!(matches!(of, Some(Err(NodeError::VersionUnknown))), "{of:?}");
    };
    LocalSet::new().run_until(scenario).await;
}

#[tokio::test(start_paused = true)]
async fn a_node_hears_what_another_publishes() {
    static ANGLES: Published<Angle, NODES> = Published::new(robot::joint::ANGLE);
    static LISTENERS: &[&dyn Listener] = &[&ANGLES];
    let scenario = async {
        let robot = Robot::new(Served::Async);
        let publisher = asks(&robot.bus, HOST, &[]);
        let _listener = asks(&robot.bus, HOST + 1, LISTENERS);

        let angle = publisher.all().joint().angle();
        angle
            .publish(Angle::new(1234))
            .send()
            .await
            .expect("it was sent");
        assert_eq!(ANGLES.changed().await, (node(HOST), Angle::new(1234)));
        assert_eq!(ANGLES.get(node(1)), None);
    };
    LocalSet::new().run_until(scenario).await;
}

/// Until boards that were just plugged in have their ids.
const BOOT: Duration = Duration::from_secs(3);

/// The angles of all joints that gave one.
async fn angles(bus: RobotBus<'static, BusClock>, within: Millis<u32>) -> Vec<u32> {
    let read = bus.all().joint().angle().read().collect::<NODES>(within);
    let read = read.await.expect("it was sent");
    let mut nodes: Vec<_> = read.values().map(|(node, _)| node.0.0).collect();
    nodes.sort_unstable();
    nodes
}

#[tokio::test(start_paused = true)]
async fn a_node_that_is_gone_is_missing_until_it_is_forgotten() {
    let scenario = async {
        let sim = Bus::new(BusConfig::classic(BitRate::M1));
        let [_first, second] = [0, 1].map(|i| joint(&sim, i, |_| {}));
        sim.sleep(BOOT).await;
        let caller: &'static Caller =
            Box::leak(Box::new(BusCaller::with_clock(BusClock(sim.clone()))));
        tokio::task::spawn_local(run(sim.clone(), HOST, caller, &[]));
        let bus = RobotBus::new(caller);
        assert_eq!(angles(bus, FIRST_WITHIN).await, [1, 2]);

        second.abort();
        let before = sim.now();
        let read = bus.all().joint().angle().read().collect::<NODES>(WITHIN);
        let read = read.await.expect("it was sent");
        assert_eq!(read.missing().collect::<Vec<_>>(), [node(2)]);
        assert_eq!(read.values().count(), 1);
        assert!(sim.now() - before >= Duration::from_millis(20));

        caller.forget(node(2));
        let before = sim.now();
        assert_eq!(angles(bus, WITHIN).await, [1]);
        assert!(sim.now() - before < Duration::from_millis(10));
    };
    LocalSet::new().run_until(scenario).await;
}

/// One node reads the angles of twelve joints, and one frame gets lost: the answer of a joint, or the request on its way
/// to a joint. Only that joint is missing, and the next request finds it again.
#[tokio::test(start_paused = true)]
async fn a_lost_frame_costs_the_answer_of_one_node() {
    let scenario = async {
        let sim = joints().await;
        let bus = asks(&sim, HOST, &[]);
        assert_eq!(angles(bus, FIRST_WITHIN).await.len(), 12);
        let joint_key = Arc::new(std::sync::Mutex::new(None));
        for is_request in [false, true] {
            let (mut asker, mut is_lost) = (None, false);
            let key = joint_key.clone();
            sim.set_faults(move |attempt| {
                let mut joint = key.lock().unwrap();
                let Some(asker) = asker else {
                    // the first frame is the request
                    asker = Some(attempt.sender);
                    return joint.filter(|_| is_request).map(Fault::Overrun);
                };
                if is_request || is_lost || attempt.sender == asker {
                    return None;
                }
                is_lost = true;
                *joint = Some(attempt.sender);
                Some(Fault::Overrun(asker))
            });
            let read = bus.all().joint().angle().read().collect::<NODES>(WITHIN);
            let read = read.await.expect("it was sent");
            sim.clear_faults();
            assert_eq!((read.values().count(), read.missing().count()), (11, 1));
            assert_eq!(angles(bus, WITHIN).await.len(), 12);
        }
    };
    LocalSet::new().run_until(scenario).await;
}

#[tokio::test(start_paused = true)]
async fn a_node_with_other_firmware_is_told_apart() {
    let scenario = async {
        let sim = Bus::new(BusConfig::classic(BitRate::M1));
        let [_first, second] = [0, 1].map(|i| joint(&sim, i, |_| {}));
        sim.sleep(BOOT).await;
        let bus = asks(&sim, HOST, &[]);
        assert_eq!(angles(bus, FIRST_WITHIN).await, [1, 2]);

        // updated, for a bus API of another line
        second.abort();
        joint(&sim, 1, |identity| {
            identity.api_hash = [1, 2, 3, 4];
            identity.bus_wire = WireVersion::new(identity.bus_wire.line.0 + 1, 0);
        });
        sim.sleep(BOOT).await;
        let read = bus.all().joint().angle().read();
        let read = read
            .collect::<NODES>(FIRST_WITHIN)
            .await
            .expect("it was sent");
        assert!(matches!(read.get(node(1)), Some(Ok(_))), "{read:?}");
        // the known node answered first, or this one's answer is told apart
        let second = read.get(node(2));
        assert!(
            matches!(second, None | Some(Err(NodeError::Incompatible(_)))),
            "{second:?}"
        );
        let read = bus.node(node(2)).joint().angle().read();
        let read = read.collect::<1>(FIRST_WITHIN).await.expect("it was sent");
        let second = read.get(node(2));
        assert!(
            matches!(second, Some(Err(NodeError::Incompatible(_)))),
            "{second:?}"
        );
    };
    LocalSet::new().run_until(scenario).await;
}

#[tokio::test(start_paused = true)]
async fn a_sync_does_not_wait_for_a_node_without_a_joint() {
    let scenario = async {
        let sim = Bus::new(BusConfig::classic(BitRate::M1));
        joint(&sim, 0, |_| {});
        let identity = Identity::new(TORSO, Some(KeptId::set(node(TORSO))));
        let torso = chorus::torso::Torso {
            tilt: Angle::new(77),
        };
        let events = Rc::<RefCell<_>>::default();
        let torso = serve_discovering(sim.clone(), identity, |_| {}, torso, events);
        tokio::task::spawn_local(torso);
        sim.sleep(BOOT).await;
        let bus = asks(&sim, HOST, &[]);
        assert_eq!(angles(bus, FIRST_WITHIN).await, [1]);
        let tilt = bus.all().imu().tilt().read().collect::<NODES>(FIRST_WITHIN);
        let tilt = tilt.await.expect("it was sent");
        assert!(matches!(tilt.get(node(TORSO)), Some(Ok(tilt)) if *tilt == Angle::new(77)));

        let before = sim.now();
        let step = bus.sync().step().collect::<NODES>(WITHIN).await;
        let step = step.expect("it was sent");
        assert!(step.is_all_ok(), "{step:?}");
        assert_eq!(step.values().count(), 1);
        assert!(sim.now() - before < Duration::from_millis(10));
    };
    LocalSet::new().run_until(scenario).await;
}

#[tokio::test(start_paused = true)]
async fn tasks_ask_one_after_the_other_and_may_give_up() {
    let scenario = async {
        let sim = joints().await;
        let bus = asks(&sim, HOST, &[]);
        assert_eq!(angles(bus, FIRST_WITHIN).await.len(), 12);
        let angle = |id| bus.node(node(id)).joint().angle().read();
        let first = async {
            let nobody = angle(40).collect::<1>(FIRST_WITHIN);
            // given up while it waits for a node that isn't there
            let given_up = tokio::time::timeout(Duration::from_millis(5), nobody).await;
            assert!(given_up.is_err());
        };
        let others = [2, 3].map(async |id| {
            let read = angle(id).collect::<1>(WITHIN).await.expect("it was sent");
            matches!(read.get(node(id)), Some(Ok(angle)) if *angle == Angle::new(i16::from(id) - 1))
        });
        let [second, third] = others;
        let ((), second, third) = tokio::join!(first, second, third);
        assert!(second && third);
    };
    LocalSet::new().run_until(scenario).await;
}

#[tokio::test(start_paused = true)]
async fn more_nodes_than_places_are_counted() {
    let scenario = async {
        let sim = joints().await;
        let caller = BusCaller::<8, { robot::ANSWER_LEN }, { robot::REQUEST_LEN }, _>::with_clock(
            BusClock(sim.clone()),
        );
        let caller: &'static _ = Box::leak(Box::new(caller));
        tokio::task::spawn_local(run(sim.clone(), HOST, caller, &[]));
        let bus = RobotBus::new(caller);
        let read = bus.all().joint().angle().read();
        let read = read.collect::<4>(FIRST_WITHIN).await.expect("it was sent");
        // 4 more than the caller knows, 4 more than fit here
        assert_eq!((read.values().count(), read.overflow()), (4, 8));
        assert!(!read.is_all_ok());
    };
    LocalSet::new().run_until(scenario).await;
}

#[tokio::test(start_paused = true)]
async fn a_node_without_an_address_is_an_error_at_once() {
    let scenario = async {
        let sim = joints().await;
        let bus = asks(&sim, HOST, &[]);
        let before = sim.now();
        let far = bus.node(NodeId(UNib32(300))).joint().angle().read();
        let far = far.collect::<1>(FIRST_WITHIN).await;
        assert_eq!(far.map(|_| ()), Err(AskError::Unsendable));
        assert!(sim.now() - before < Duration::from_millis(1));
        assert_eq!(angles(bus, FIRST_WITHIN).await.len(), 12);
    };
    LocalSet::new().run_until(scenario).await;
}

/// The next message to the node or group of `host` that isn't discovery's, with 0 for its number.
async fn next_request(host: &mut Host) -> Vec<u8> {
    loop {
        for (raw, mut message) in host.raw_messages().await {
            use ChorusMessageOwned::{Call, Read, Sync, Write, WriteEach};
            assert_eq!(message.to_ww_bytes_owned().unwrap(), raw, "one encoding");
            let (Call { seq, .. }
            | Read { seq, .. }
            | Write { seq, .. }
            | WriteEach { seq, .. }
            | Sync { seq, .. }) = &mut message
            else {
                continue;
            };
            *seq = UNib32(0);
            return message.to_ww_bytes_owned().unwrap();
        }
    }
}

#[tokio::test(start_paused = true)]
async fn it_asks_as_the_host_does() {
    let scenario = async {
        let sim = Bus::new(BusConfig::classic(BitRate::M1));
        // a node of the leg, which hears what goes to it, to its leg and to all
        let mut heard = Host::member(&sim, 4);
        let interface = sim.attach(NodeConfig {
            rx_fifo_len: 32,
            ..NodeConfig::default()
        });
        let interface = HostInterface(interface, Switches::default());
        let can = CanBus::attach("caller bytes".to_owned(), interface, CanBusConfig::new());
        let discovery =
            BusDiscovery::start(&can.unwrap(), DiscoveryConfig::new().listen_only(true));
        let client =
            crate::robot::RobotBus::new(Arc::new(discovery), crate::robot::RobotBus::config());
        let bus = asks(&sim, HOST + 1, &[]);

        let (leg, their_leg) = (Leg::new(1).unwrap(), crate::robot::Leg::FRONT_RIGHT);
        let torques = [10, 20, 30].map(JointTorque::new);
        let max = JointTorque::new(500);
        macro_rules! same {
            ($firmware:expr, $host:expr) => {{
                $firmware.send().await.expect("it was sent");
                let ours = next_request(&mut heard).await;
                $host.send().await.expect("it was sent");
                assert_eq!(ours, next_request(&mut heard).await);
            }};
        }
        let (joint, theirs) = (bus.all().joint(), client.all().joint());
        same!(joint.freeze(), theirs.freeze());
        same!(joint.angle().read(), theirs.angle().read());
        same!(
            joint.limits().max().write(max),
            theirs.limits().max().write(max)
        );
        let (joint, theirs) = (bus.node(node(4)).joint(), client.node(node(4)).joint());
        same!(joint.torque().write(max), theirs.torque().write(max));
        same!(joint.limits().max().read(), theirs.limits().max().read());
        let (joint, theirs) = (bus.group(leg), client.group(their_leg));
        same!(joint.freeze(), theirs.freeze());
        same!(
            joint.torque().write_each(&torques),
            theirs.torque().write_each(torques)
        );
        same!(
            joint.limits().max().write(max),
            theirs.limits().max().write(max)
        );
        same!(joint.limits().max().read(), theirs.limits().max().read());
        for _ in 0..2 {
            same!(bus.sync().step(), client.sync().step());
        }
    };
    LocalSet::new().run_until(scenario).await;
}
