//! A node that asks the robot's joints with `client = "embedded_bus"` (CLT-130).

use std::rc::Rc;
use std::time::Duration;

use chorus::joint_board::JointBoard;
use chorus_bus_api::{Angle, JointTorque};
use tokio::task::LocalSet;
use wire_weaver::shrink_wrap::UNib32;
use ww_can_sim::{BitRate, Bus, BusConfig, Driver, NodeConfig};
use ww_chorus::Node;
use ww_chorus::discovery::KeptId;
use ww_client_server::ww_si::Millis;
use ww_device::can::{CanSink, CanSource};
use ww_device::chorus::caller::{AskError, BusCaller, Listener, NodeError, NodeId, Published};
use ww_device::{FramedTx, Server};
use ww_link::CanFraming;

use crate::bus::{
    BusClock, HOST, Identity, MESSAGE, Robot, Rx, Served, controller, link_config, node_id,
    plug_discovering, shared_time,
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

async fn run(
    bus: Bus,
    id: u8,
    caller: &'static Caller,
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

/// The robot's joints, 12 as in [Robot], each one taking part in discovery: `i` is node `i + 1`, in leg `i / 3`, at the
/// angle `i`. Ready when each has its id.
async fn joints() -> Bus {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    for i in 0..12 {
        let identity = Identity::new(i + 1, Some(KeptId::set(node(i + 1))));
        let mut board = JointBoard::new();
        board.angle = Angle::new(i.into());
        let join = move |node: &mut Node<8, 4, 64, 2>| {
            node.join(JointBoard::CHORUS_LEG.at(i / 3), i % 3).unwrap();
        };
        plug_discovering(Served::Async, &bus, identity, join, board, Rc::default());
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
