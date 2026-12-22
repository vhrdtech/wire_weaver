//! The host's bus client (CBUS-4) with boards on the simulated bus: who is asked, who answers, and when it returns.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use chorus::{joint_board::JointBoard, torso::Torso};
use chorus_bus_api::{Angle, JOINT_COMPACT_GID, JointTorque};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use wire_weaver::shrink_wrap::prelude::*;
use wire_weaver_client::Error;
use wire_weaver_client::can::bus_client::{
    BusGroup, BusProperty, BusRequest, BusScope, BusTarget, ChorusErrorOwned, Collected,
    NodeResult, ReadOnly, ReadWrite, SessionNode,
};
use wire_weaver_client::can::discovery::{BusDiscovery, DiscoveryConfig, SharedClock};
use wire_weaver_client::can::{CanBus, CanBusConfig, ChorusPort};
use ww_can_sim::{BitRate, Bus, BusConfig, NodeConfig};
use ww_chorus::discovery::KeptId;
use ww_chorus::ww_chorus_api::{GroupId, Membership, NodeId, Rank};
use ww_chorus::{ChorusMessage, Node};
use ww_si::origins::UnixMicros;
use ww_version::{CompactVersion, WireVersion};

use crate::bus::{
    Client, EPOCH, HostInterface, Identity, Served, Switches, micros, node_id, on_each,
    plug_discovering, serve, serve_discovering,
};
use crate::robot::{self, Joint, RobotBus, Spine};

/// The trait of the role that the leg's nodes serve.
const JOINT: CompactVersion = JOINT_COMPACT_GID.expect("in the ww_global ledger");
const LEG: GroupId = GroupId(1);
/// The nodes of the leg, by rank.
const JOINTS: [u32; 3] = [4, 5, 6];
const TORSO: u32 = 13;

const fn node(id: u32) -> NodeId {
    NodeId(UNib32(id))
}

const fn member(rank: u8) -> Membership {
    Membership {
        group: LEG,
        rank: Rank::new(rank),
    }
}

static MEMBERS: [Membership; 3] = [member(0), member(1), member(2)];

/// The name of the bus `name` with this kind of boards: each kind has a bus of its own.
fn bus_name(name: &str, served: Served) -> String {
    format!("{name} {served:?}")
}

/// One leg of the robot on its bus, and the host's client.
struct Leg {
    bus: Bus,
    can: CanBus,
    robot: RobotBus,
    joints: Vec<JoinHandle<()>>,
}

/// A joint of the leg as it is without a test's changes.
fn joint(rank: u8) -> Identity {
    let kept = Some(KeptId::set(node(JOINTS[usize::from(rank)])));
    Identity {
        groups: std::slice::from_ref(&MEMBERS[usize::from(rank)]),
        ..Identity::new(rank + 1, kept)
    }
}

impl Leg {
    /// The bus `name` and the kind of its boards, three joints, `change` applied to what each tells about itself.
    fn new(served: Served, name: &str, change: impl Fn(u8, &mut Identity)) -> Self {
        let bus = Bus::new(BusConfig::classic(BitRate::M1));
        let interface = bus.attach(NodeConfig {
            rx_fifo_len: 32,
            ..NodeConfig::default()
        });
        let interface = HostInterface(interface, Switches::default());
        let name = bus_name(name, served);
        let can = CanBus::attach(name, interface, CanBusConfig::new()).unwrap();
        let clock = SharedClock::Since {
            start: Instant::now() - bus.now(),
            at: UnixMicros::from_raw(EPOCH),
        };
        let discovery = DiscoveryConfig::new().allocator(true).clock(clock);
        let discovery = Arc::new(BusDiscovery::start(&can, discovery));
        let joints = (0..3).map(|rank| {
            let mut identity = joint(rank);
            change(rank, &mut identity);
            let join = move |node: &mut Node<8, 4, 64, 2>| {
                node.join(JointBoard::CHORUS_LEG.at(LEG.0), rank).unwrap();
                node.join_role(JOINT.gid, rank).unwrap();
            };
            let mut board = JointBoard::new();
            board.angle = Angle::new(i16::from(rank) + 10);
            let events = Rc::new(RefCell::new(vec![]));
            plug_discovering(served, &bus, identity, join, board, events)
        });
        Leg {
            joints: joints.collect(),
            robot: RobotBus::new(discovery, RobotBus::config()),
            bus,
            can,
        }
    }

    /// A board without a joint.
    fn torso(&self) {
        let kept = Some(KeptId::set(node(TORSO)));
        let identity = Identity {
            api_hash: [1, 2, 3, 4],
            ..Identity::new(9, kept)
        };
        let events = Rc::default();
        let board = serve_discovering(self.bus.clone(), identity, |_| {}, Torso::default(), events);
        tokio::task::spawn_local(board);
    }

    /// Until `count` boards have their ids and told their infos.
    async fn ready(&self, count: usize) {
        let wait = Duration::from_secs(8);
        assert!(
            self.robot.client().wait_nodes(count, wait).await.unwrap(),
            "{count} nodes"
        );
    }

    /// Closes the host's bus after `delay`, as an adapter that is unplugged does.
    async fn close_in(&self, delay: Duration) {
        self.bus.sleep(delay).await;
        self.can.close().await.unwrap();
    }

    fn joints(&self, target: BusTarget) -> Joint {
        match target {
            BusTarget::All => self.robot.all().joint(),
            BusTarget::Group(_) => self.robot.group(robot::Leg::FRONT_RIGHT),
            BusTarget::Node(node) => self.robot.node(node).joint(),
        }
    }

    fn freeze(&self, target: BusTarget) -> BusRequest<(), Error> {
        self.joints(target).freeze()
    }

    fn angle(&self, target: BusTarget) -> BusProperty<Angle, ReadOnly> {
        self.joints(target).angle()
    }

    fn torque(&self, target: BusTarget) -> BusProperty<JointTorque, ReadWrite> {
        self.joints(target).torque()
    }

    fn step(&self) -> BusRequest<(), Error> {
        self.robot.sync().step()
    }
}

const GROUP: BusTarget = BusTarget::Group(LEG);

fn nodes<T, E>(collected: &Collected<T, E>) -> Vec<u32> {
    let answers = collected.answers().iter();
    answers.map(|answer| answer.node.0.0).collect()
}

fn values<T: Copy, E>(collected: &Collected<T, E>) -> Vec<(u32, T)> {
    let values = collected.values();
    values.map(|(node, value)| (node.0.0, *value)).collect()
}

fn torques(raw: [i16; 3]) -> [JointTorque; 3] {
    raw.map(JointTorque::new)
}

#[tokio::test(start_paused = true)]
async fn every_joint_answers_and_a_board_without_one_is_left_out() {
    on_each(async |served| {
        let leg = Leg::new(served, "client all", |_, _| {});
        leg.torso();
        leg.ready(4).await;
        // the first request finds out who has a joint, the second one knows
        for _ in 0..2 {
            let start = Instant::now();
            let frozen = leg.freeze(BusTarget::All).collect().await.unwrap();
            assert_eq!(nodes(&frozen), JOINTS);
            assert!(frozen.is_all_ok());
            let took = start.elapsed();
            assert!(took < Duration::from_millis(5), "took {took:?}");
            assert!(frozen.budget().total() > Duration::from_millis(20));
        }
        let angles = leg.angle(BusTarget::All).collect().await.unwrap();
        let expected = [(4, 10), (5, 11), (6, 12)].map(|(n, raw)| (n, Angle::new(raw)));
        assert_eq!(values(&angles), expected);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_node_that_left_is_missing_at_the_deadline_and_at_once_when_offline() {
    on_each(async |served| {
        let leg = Leg::new(served, "client missing", |_, _| {});
        leg.ready(3).await;
        leg.joints[1].abort();
        let start = Instant::now();
        let angles = leg.angle(GROUP).collect().await.unwrap();
        assert_eq!(nodes(&angles), JOINTS);
        assert!(matches!(angles.get(node(5)), Some(NodeResult::Missing)));
        assert_eq!(angles.values().count(), 2);
        assert!(!angles.is_all_ok());
        assert!(start.elapsed() >= angles.budget().total());

        leg.bus.sleep(Duration::from_secs(5)).await;
        let start = Instant::now();
        let angles = leg.angle(GROUP).collect().await.unwrap();
        assert!(matches!(angles.get(node(5)), Some(NodeResult::Missing)));
        assert_eq!(angles.values().count(), 2);
        assert!(start.elapsed() < Duration::from_millis(5));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_request_for_a_role_nobody_online_has_ends_early() {
    on_each(async |served| {
        let leg = Leg::new(served, "client no role", |_, _| {});
        leg.torso();
        leg.ready(4).await;
        for joint in &leg.joints {
            joint.abort();
        }
        leg.bus.sleep(Duration::from_secs(5)).await;
        // the torso is asked whether it has a joint with the first request, the second one knows
        for _ in 0..2 {
            let start = Instant::now();
            let angles = leg.angle(BusTarget::All).collect().await.unwrap();
            assert!(angles.answers().is_empty());
            assert!(!angles.is_all_ok());
            let took = start.elapsed();
            assert!(took < Duration::from_millis(5), "took {took:?}");
            assert!(angles.budget().total() > Duration::from_millis(20));
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_request_waits_for_whoever_answers_when_nobody_is_known() {
    on_each(async |served| {
        let leg = Leg::new(served, "client nobody", |_, _| {});
        let start = Instant::now();
        // before the first heartbeat
        let angles = leg.angle(BusTarget::All).collect().await.unwrap();
        assert!(angles.answers().is_empty());
        assert!(start.elapsed() >= angles.budget().total());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn late_answers_are_kept_apart() {
    on_each(async |served| {
        let leg = Leg::new(served, "client late", |_, _| {});
        leg.ready(3).await;
        let read = leg.angle(GROUP).read().deadline(Duration::ZERO);
        let mut angles = read.collect().await.unwrap();
        assert_eq!(nodes(&angles), JOINTS);
        assert_eq!(angles.values().count(), 0);
        assert!(angles.late().is_empty());

        let start = Instant::now();
        angles.wait_late(Duration::from_secs(1)).await.unwrap();
        assert!(start.elapsed() < Duration::from_millis(5), "all are here");
        let late = angles.late().iter();
        let mut late: Vec<_> = late.map(|a| (a.node, a.result.ok().copied())).collect();
        late.sort_by_key(|(node, _)| *node);
        let expected = [(4, 10), (5, 11), (6, 12)];
        let expected = expected.map(|(n, raw)| (node(n), Some(Angle::new(raw))));
        assert_eq!(late, expected);
        assert_eq!(angles.values().count(), 0, "still missing");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_deadline_between_two_answers_splits_them() {
    on_each(async |served| {
        let leg = Leg::new(served, "client split", |_, _| {});
        leg.ready(3).await;
        let mut splits = 0;
        // the answers are about 100 µs apart on the bus
        for deadline in (50..5000).step_by(50).map(Duration::from_micros) {
            let read = leg.angle(GROUP).read().deadline(deadline);
            let mut angles = read.collect().await.unwrap();
            let in_time = angles.values().count();
            angles.wait_late(Duration::from_secs(1)).await.unwrap();
            assert_eq!(in_time + angles.late().len(), 3, "after {deadline:?}");
            if in_time == 3 {
                break;
            }
            splits += usize::from(in_time > 0);
        }
        assert!(splits > 0, "every deadline took all or none");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_node_of_another_line_is_incompatible() {
    on_each(async |served| {
        let other = WireVersion::new(2, 0);
        let leg = Leg::new(served, "client incompatible", |rank, identity| {
            if rank == 2 {
                identity.bus_wire = other;
            }
        });
        leg.ready(3).await;
        let angles = leg.angle(GROUP).collect().await.unwrap();
        assert_eq!(values(&angles).len(), 2);
        match angles.get(node(6)) {
            Some(NodeResult::Incompatible { wire }) => assert_eq!(*wire, other),
            result => panic!("not incompatible: {result:?}"),
        }

        // an item newer than every node: nothing to wait for
        let start = Instant::now();
        let angle = leg.angle(GROUP).since(WireVersion::new(1, 1));
        let angles = angle.collect().await.unwrap();
        assert_eq!(nodes(&angles), JOINTS);
        for answer in angles.answers() {
            assert!(matches!(answer.result, NodeResult::Incompatible { .. }));
        }
        assert_eq!(start.elapsed(), Duration::ZERO);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_answer_from_outside_of_the_group_is_told_apart() {
    on_each(async |served| {
        let leg = Leg::new(served, "client not a member", |rank, identity| {
            if rank == 0 {
                identity.groups = &[];
            }
        });
        leg.ready(3).await;
        let angles = leg.angle(GROUP).collect().await.unwrap();
        assert!(matches!(angles.get(node(4)), Some(NodeResult::NotMember)));
        assert_eq!(angles.values().count(), 2);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_leg_takes_a_torque_each_at_the_step() {
    on_each(async |served| {
        let leg = Leg::new(served, "client write each", |_, _| {});
        leg.ready(3).await;
        let write = leg.torque(GROUP).write_each(torques([10, -20, 30]));
        assert!(write.collect().await.unwrap().is_all_ok());
        let staged = leg.torque(GROUP).collect().await.unwrap();
        let zero = JOINTS.map(|node| (node, JointTorque::new(0)));
        assert_eq!(values(&staged), zero, "until the step");

        let t = EPOCH + micros(leg.bus.now()) + 50_000;
        let step = leg.step().at(UnixMicros::from_raw(t));
        let budget = step.budget().expect("a step has one");
        assert!(budget.total() > Duration::from_millis(50), "{budget}");
        let stepped = step.collect().await.unwrap();
        assert_eq!(nodes(&stepped), JOINTS);
        assert!(stepped.is_all_ok());
        assert!(EPOCH + micros(leg.bus.now()) >= t, "answered when it ran");
        let applied = leg.torque(GROUP).collect().await.unwrap();
        let applied = values(&applied);
        let raw = applied.iter().map(|(_, torque)| torque.get());
        assert_eq!(raw.collect::<Vec<i16>>(), [10, -20, 30]);
    })
    .await;
}

// --8<-- [start:ask]
/// Gives each joint of the front right leg its torque, and lets all three take it at one step. Returns the joints that
/// did not.
async fn step_leg(bus: &RobotBus, torques: [JointTorque; 3]) -> Result<Vec<NodeId>, Error> {
    let leg = bus.group(robot::Leg::FRONT_RIGHT);
    let staged = leg.torque().write_each(torques).collect().await?;
    if !staged.is_all_ok() {
        return Ok(staged.failures().map(|joint| joint.node).collect());
    }
    let stepped = bus.sync().step().collect().await?;
    Ok(stepped.failures().map(|joint| joint.node).collect())
}
// --8<-- [end:ask]

#[tokio::test(start_paused = true)]
async fn a_leg_steps_only_when_all_of_it_took_its_torque() {
    on_each(async |served| {
        let leg = Leg::new(served, "client step leg", |_, _| {});
        leg.ready(3).await;
        let failed = step_leg(&leg.robot, torques([1, 2, 3])).await.unwrap();
        assert!(failed.is_empty(), "{failed:?}");
        leg.joints[1].abort();
        let failed = step_leg(&leg.robot, torques([4, 5, 6])).await.unwrap();
        assert_eq!(failed, [node(5)]);
        // the two that are left didn't step
        let applied = leg.torque(GROUP).collect().await.unwrap();
        let expected = [(4, 1), (6, 3)].map(|(n, raw)| (n, JointTorque::new(raw)));
        assert_eq!(values(&applied), expected);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_node_without_a_value_refuses_and_too_many_values_are_not_sent() {
    on_each(async |served| {
        let leg = Leg::new(served, "client slots", |_, _| {});
        leg.ready(3).await;
        let two = torques([1, 2, 3]).into_iter().take(2);
        let written = leg.torque(GROUP).write_each(two).collect().await.unwrap();
        assert_eq!(written.values().count(), 2);
        let refused = written.get(node(6));
        assert!(
            matches!(refused, Some(NodeResult::Refused(ChorusErrorOwned::NoSlot))),
            "{refused:?}"
        );
        let four = [1, 2, 3, 4].map(JointTorque::new);
        let error = leg.torque(GROUP).write_each(four).send().await.unwrap_err();
        assert!(error.to_string().contains("4 values for 3 members"));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn one_node_is_asked_alone() {
    on_each(async |served| {
        let leg = Leg::new(served, "client one", |_, _| {});
        leg.torso();
        leg.ready(4).await;
        let ask = async |id| {
            let asked = leg.angle(BusTarget::Node(node(id))).collect().await;
            asked.unwrap()
        };
        assert_eq!(values(&ask(5).await), [(5, Angle::new(11))]);
        assert!(matches!(
            ask(TORSO).await.get(node(TORSO)),
            Some(NodeResult::Refused(ChorusErrorOwned::TraitNotHere))
        ));
        let nobody = ask(40).await;
        assert!(matches!(nobody.get(node(40)), Some(NodeResult::Missing)));
        assert_eq!(nodes(&nobody), [40]);
        let outside = leg.freeze(BusTarget::Node(node(64))).collect().await;
        assert!(outside.is_err());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_request_without_an_answer_reaches_every_joint() {
    on_each(async |served| {
        let leg = Leg::new(served, "client send", |_, _| {});
        leg.ready(3).await;
        let write = leg.torque(BusTarget::All).write(JointTorque::new(7));
        write.send().await.unwrap();
        // sent twice under one number, it is one step
        leg.step().repeat(2).send().await.unwrap();
        let torque = leg.torque(BusTarget::All).collect().await.unwrap();
        let expected = JOINTS.map(|node| (node, JointTorque::new(7)));
        assert_eq!(values(&torque), expected);
    })
    .await;
}

/// The numbers of the syncs `port` heard, up to a pause.
async fn sync_numbers(port: &mut ChorusPort) -> Vec<u8> {
    let mut numbers = vec![];
    while let Ok(message) = tokio::time::timeout(Duration::from_millis(5), port.recv()).await {
        let message = message.unwrap();
        if let Ok(ChorusMessage::Sync { n, .. }) = ChorusMessage::from_ww_bytes(&message.bytes) {
            numbers.push(n.get());
        }
    }
    numbers
}

#[tokio::test(start_paused = true)]
async fn a_sync_that_is_not_sent_uses_no_number() {
    on_each(async |served| {
        let leg = Leg::new(served, "client sync numbers", |_, _| {});
        leg.ready(3).await;
        let listener = HostInterface(leg.bus.attach(NodeConfig::default()), Switches::default());
        let config = CanBusConfig::new().own(node_id(100));
        let name = bus_name("client sync numbers listener", served);
        let listener = CanBus::attach(name, listener, config).unwrap();
        let mut port = listener.chorus();

        assert!(leg.step().collect().await.unwrap().is_all_ok());
        // every joint was built before it: nothing goes out
        let step = leg.step().since(WireVersion::new(1, 1));
        assert!(step.budget().is_some());
        let stepped = step.collect().await.unwrap();
        assert_eq!(nodes(&stepped), JOINTS);
        for answer in stepped.answers() {
            assert!(matches!(answer.result, NodeResult::Incompatible { .. }));
        }
        leg.step().repeat(2).send().await.unwrap();
        leg.step().send().await.unwrap();
        assert_eq!(sync_numbers(&mut port).await, [0, 1, 1, 2]);
    })
    .await;
}

/// The node with a session: it serves Chorus too, which the client doesn't use then.
const SESSION: u8 = 20;

#[tokio::test(start_paused = true)]
async fn a_node_without_chorus_answers_over_its_session() {
    on_each(async |served| {
        let leg = Leg::new(served, "client session", |_, _| {});
        leg.ready(3).await;
        let mut board = JointBoard::new();
        board.angle = Angle::new(20);
        let seen = Rc::default();
        tokio::task::spawn_local(serve::<2, _>(leg.bus.clone(), SESSION, |_| {}, board, seen));
        let device = Client::config(|c| {
            c.can(bus_name("client session", served), node_id(SESSION))
                .resolver(tests_common::resolver())
        })
        .connect()
        .await
        .expect("connect");
        let last = node(SESSION.into());
        let session =
            SessionNode::new(last, device.cmd.clone()).ranked_role(JOINT.gid, Rank::new(3));
        let config = RobotBus::config().session(session);
        let discovery = Arc::new(BusDiscovery::start(&leg.can, DiscoveryConfig::new()));
        let leg = Leg {
            robot: RobotBus::new(discovery, config),
            ..leg
        };
        leg.ready(3).await;

        let all = BusTarget::All;
        let angles = leg.angle(all).collect().await.unwrap();
        let expected = [(4, 10), (5, 11), (6, 12), (20, 20)];
        assert_eq!(
            values(&angles),
            expected.map(|(n, raw)| (n, Angle::new(raw)))
        );
        // without an answer, but before whatever the program sends the node next
        assert!(!device.read_brake().read().await.unwrap());
        leg.freeze(all).send().await.unwrap();
        assert!(device.read_brake().read().await.unwrap());
        let write = leg.torque(all).write(JointTorque::new(9));
        write.send().await.unwrap();
        leg.step().send().await.unwrap();
        let torque = device.joint().read_torque().read().await.unwrap();
        assert_eq!(torque, JointTorque::new(9));
        assert!(leg.freeze(all).collect().await.unwrap().is_all_ok());

        // as a program without the generated client does
        let scope = BusScope::new(leg.robot.client(), all, JOINT);
        let torque: BusProperty<JointTorque> = scope.property(&[0], "joint.torque");
        let written = torque.write_each([1, 2, 3, 4].map(JointTorque::new));
        assert!(written.collect().await.unwrap().is_all_ok());
        let stepped = leg.step().collect().await.unwrap();
        assert_eq!(nodes(&stepped), [4, 5, 6, 20]);
        assert!(stepped.is_all_ok());
        let torques = leg.torque(all).collect().await.unwrap();
        let expected = [(4, 1), (5, 2), (6, 3), (20, 4)];
        assert_eq!(
            values(&torques),
            expected.map(|(n, raw)| (n, JointTorque::new(raw)))
        );
        // the group doesn't list it
        let group = leg.angle(GROUP).collect().await.unwrap();
        assert_eq!(nodes(&group), JOINTS);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn waiting_for_nodes_that_are_not_there_ends() {
    on_each(async |served| {
        let leg = Leg::new(served, "client wait", |_, _| {});
        leg.ready(3).await;
        let start = Instant::now();
        let wait = Duration::from_secs(1);
        assert!(!leg.robot.client().wait_nodes(4, wait).await.unwrap());
        assert!(start.elapsed() >= wait);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_bus_that_closes_ends_a_wait_for_nodes() {
    on_each(async |served| {
        let leg = Leg::new(served, "client closed wait", |_, _| {});
        leg.ready(3).await;
        let start = Instant::now();
        let (waited, ()) = tokio::join!(
            leg.robot.client().wait_nodes(4, Duration::from_secs(60)),
            leg.close_in(Duration::from_millis(10)),
        );
        assert!(matches!(waited, Err(Error::Transport(_))), "{waited:?}");
        // and one that starts after
        let waited = leg.robot.client().wait_nodes(4, Duration::from_secs(60));
        assert!(matches!(waited.await, Err(Error::Transport(_))));
        assert!(start.elapsed() < Duration::from_secs(1));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_bus_that_closes_ends_a_request() {
    on_each(async |served| {
        let leg = Leg::new(served, "client closed request", |_, _| {});
        leg.ready(3).await;
        // its answer is waited for until the deadline
        leg.joints[1].abort();
        let start = Instant::now();
        let read = leg.angle(GROUP).read().deadline(Duration::from_secs(60));
        let (angles, ()) = tokio::join!(read.collect(), leg.close_in(Duration::from_millis(10)));
        assert!(matches!(angles, Err(Error::Transport(_))));
        assert!(start.elapsed() < Duration::from_secs(1));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_level_in_a_role_is_reached_through_it() {
    on_each(async |served| {
        let leg = Leg::new(served, "client level", |_, _| {});
        leg.ready(3).await;
        let limits = leg.robot.role::<Joint>().limits();
        let highest = JOINTS.map(|node| (node, JointTorque::new(i16::MAX)));
        assert_eq!(values(&limits.max().collect().await.unwrap()), highest);
        let written = limits.max().write(JointTorque::new(500)).collect().await;
        assert!(written.unwrap().is_all_ok());
        assert!(leg.step().collect().await.unwrap().is_all_ok());
        let lower = JOINTS.map(|node| (node, JointTorque::new(500)));
        assert_eq!(values(&limits.max().collect().await.unwrap()), lower);
    })
    .await;
}

#[test]
fn groups_are_numbered_as_the_nodes_number_them() {
    let ids = robot::Leg::ALL.map(|leg| (leg.index(), leg.id()));
    let table = JointBoard::CHORUS_LEG;
    assert_eq!(ids, [0, 1, 2, 3].map(|index| (index, table.at(index))));
    assert_eq!(robot::Leg::new(4), None);
    assert_eq!(Spine.id(), JointBoard::CHORUS_SPINE.at(0));
}
