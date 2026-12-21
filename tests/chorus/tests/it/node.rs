//! `ww_chorus::Node`: what a message of the bus makes a board run, and what it replies.

use chorus::{joint_board::JointBoard, torso::Torso};
use chorus_bus_api::{Angle, JointTorque};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::{NodeId, NoopRawMutex, Peer};
use ww_chorus::{
    ChorusError, ChorusErrorOwned, ChorusMessage, ChorusMessageOwned, ChorusTarget, Destination,
    GroupId, JoinError, Node, SyncPointIndex, SyncSeq,
};
use ww_client_server::{ErrorKindOwned, ResourceIndex, resource_path};
use ww_version::GlobalTypeId;

const JOINT: GlobalTypeId = GlobalTypeId::new(517);
const IMU: GlobalTypeId = GlobalTypeId::new(518);
const HOST: NodeId = NodeId(1);
const LEG: GroupId = JointBoard::CHORUS_LEG.at(1);

/// A node as a firmware has it: in a `static`, its group and its rank among the twelve joints built in.
static KNEE: Node = Node::new(JointBoard::CHORUS)
    .in_group(LEG, 1)
    .in_role(JOINT, 4);

/// A board and its node.
struct Board<S> {
    node: Node,
    server: S,
}

fn knee() -> Board<JointBoard> {
    let mut node = Node::new(JointBoard::CHORUS);
    node.join(LEG, KNEE.rank(LEG).unwrap()).unwrap();
    node.join_role(JOINT, 4).unwrap();
    Board {
        node,
        server: JointBoard::new(),
    }
}

macro_rules! board {
    ($server:ty) => {
        impl Board<$server> {
            /// Runs `message` as a device does and returns every reply.
            async fn get(
                &mut self,
                to: Destination,
                message: ChorusMessage<'_>,
            ) -> Vec<ChorusMessageOwned> {
                let (mut buf, mut out) = ([0; 128], [0; 128]);
                let bytes = message.to_ww_bytes(&mut buf).unwrap();
                let mut replies = vec![];
                let mut reply = |answer: Option<ww_chorus::Answer<'_>>| {
                    let Some(answer) = answer else { return };
                    assert_eq!((answer.to, answer.priority), (HOST, Priority::URGENT));
                    let message = ChorusMessageOwned::from_ww_bytes_owned(answer.message);
                    replies.push(message.unwrap());
                };
                let priority = Priority::URGENT;
                reply(self.node.receive(HOST, to, priority, bytes, &mut out));
                while let Some((origin, request)) = self.node.next_request() {
                    let mut scratch = [0; 128];
                    let mut buffer = [0; 128];
                    let events = EventBuffer::<NoopRawMutex>::new(&mut buffer);
                    let mut queue = events.queue();
                    let event = self.server.process_request_from(
                        &origin,
                        request,
                        &mut scratch,
                        &mut queue,
                        (),
                    );
                    let event = event.await.unwrap();
                    reply(self.node.answered(event, &mut out));
                }
                replies
            }
        }
    };
}
board!(JointBoard);
board!(Torso);

fn item(trait_gid: GlobalTypeId, item: u32) -> ChorusTarget<'static> {
    ChorusTarget::Item {
        trait_gid,
        item: ResourceIndex::new(UNib32(item)),
    }
}

fn group_item(item: u32) -> ChorusTarget<'static> {
    ChorusTarget::GroupItem(ResourceIndex::new(UNib32(item)))
}

fn read(seq: u32, target: ChorusTarget<'_>) -> ChorusMessage<'_> {
    let seq = UNib32(seq);
    ChorusMessage::Read { seq, target }
}

fn write<'a>(seq: u32, target: ChorusTarget<'a>, data: &'a [u8]) -> ChorusMessage<'a> {
    ChorusMessage::Write {
        seq: UNib32(seq),
        target,
        data: TailBytes(data),
    }
}

fn write_each<'a>(seq: u32, target: ChorusTarget<'a>, values: &'a [u8]) -> ChorusMessage<'a> {
    ChorusMessage::WriteEach {
        seq: UNib32(seq),
        target,
        values: TailBytes(values),
    }
}

fn freeze(seq: u32) -> ChorusMessage<'static> {
    ChorusMessage::Call {
        seq: UNib32(seq),
        target: item(JOINT, 2),
        args: TailBytes(&[]),
    }
}

fn step(seq: u32, n: u8) -> ChorusMessage<'static> {
    ChorusMessage::Sync {
        seq: UNib32(seq),
        point: SyncPointIndex::new(UNib32(0)),
        n: SyncSeq::new(n),
    }
}

/// The one reply, a value of `seq`.
fn value(replies: Vec<ChorusMessageOwned>, seq: u32) -> Vec<u8> {
    match &replies[..] {
        [ChorusMessageOwned::Value { seq: s, data }] if s.0 == seq => data.0.clone(),
        other => panic!("not one value of {seq}: {other:?}"),
    }
}

/// The one reply, a refusal of `seq`.
fn refusal(mut replies: Vec<ChorusMessageOwned>, seq: u32) -> ChorusErrorOwned {
    assert_eq!(replies.len(), 1, "{replies:?}");
    match replies.remove(0) {
        ChorusMessageOwned::Refused { seq: s, error } if s.0 == seq => error,
        other => panic!("not a refusal of {seq}: {other:?}"),
    }
}

/// `values` one after another, as a `WriteEach` has them.
fn torques(values: &[i16]) -> Vec<u8> {
    let bytes = values.iter().flat_map(|value| {
        let mut buf = [0; 4];
        JointTorque::new(*value)
            .to_ww_bytes(&mut buf)
            .unwrap()
            .to_vec()
    });
    bytes.collect()
}

#[tokio::test]
async fn a_request_runs_the_handler_it_has_on_data0() {
    let mut knee = knee();
    let nothing = knee.get(Destination::All, freeze(0)).await;
    assert!(nothing.is_empty(), "nobody asked: {nothing:?}");
    assert_eq!(knee.server.freezes, 1);
    assert_eq!(knee.server.asked_by, Some(Peer::Node(HOST)));
    assert_eq!(
        value(knee.get(Destination::Node, freeze(300)).await, 300),
        []
    );
    assert_eq!(knee.server.freezes, 2);

    knee.server.angle = Angle::new(-1234);
    let angle = value(knee.get(Destination::All, read(7, item(JOINT, 1))).await, 7);
    assert_eq!(Angle::from_ww_bytes(&angle).unwrap(), Angle::new(-1234));
    let in_group = Destination::Group(LEG);
    assert_eq!(
        value(knee.get(in_group, read(8, group_item(1))).await, 8),
        angle
    );
}

#[tokio::test]
async fn a_role_the_board_lacks_is_answered_only_to_it_alone() {
    let mut torso = Board {
        node: Node::new(Torso::CHORUS),
        server: Torso::default(),
    };
    assert!(torso.get(Destination::All, freeze(5)).await.is_empty());
    assert!(torso.get(Destination::All, step(5, 1)).await.is_empty());
    for message in [freeze(5), step(5, 1)] {
        let error = refusal(torso.get(Destination::Node, message).await, 5);
        assert!(matches!(error, ChorusErrorOwned::TraitNotHere), "{error:?}");
    }
    assert!(torso.get(Destination::Node, freeze(0)).await.is_empty());
    // the role it has is two levels down in its API
    let tilt = value(torso.get(Destination::All, read(6, item(IMU, 0))).await, 6);
    assert_eq!(Angle::from_ww_bytes(&tilt).unwrap(), Angle::new(0));
}

#[tokio::test]
async fn each_member_takes_the_value_of_its_rank_and_the_step_applies_it() {
    let mut knee = knee();
    let leg = Destination::Group(LEG);
    let values = torques(&[10, 20, 30]);
    let replies = knee.get(leg, write_each(1, group_item(0), &values)).await;
    assert_eq!(value(replies, 1), []);
    let max = resource_path([3, 0]);
    let path = ChorusTarget::GroupPath(RefVec::Slice { slice: &max });
    let values = torques(&[100, 200, 300]);
    assert!(knee.get(leg, write_each(0, path, &values)).await.is_empty());
    assert_eq!(knee.server.torque, JointTorque::new(0), "only staged");

    assert_eq!(value(knee.get(Destination::All, step(9, 1)).await, 9), []);
    assert_eq!(knee.server.torque, JointTorque::new(20));
    assert_eq!(knee.server.max, JointTorque::new(200));

    // by the trait, to every joint of the robot: this one is the fifth
    let values = torques(&[0, 1, 2, 3, 4, 5]);
    let to_all = write_each(0, item(JOINT, 0), &values);
    assert!(knee.get(Destination::All, to_all).await.is_empty());
    knee.get(Destination::All, step(0, 2)).await;
    assert_eq!(knee.server.torque, JointTorque::new(4));
}

#[tokio::test]
async fn a_write_each_without_a_value_for_the_node_is_refused() {
    let mut knee = knee();
    let one = torques(&[10]);
    let short = [&one[..], &[1]].concat();
    let cases = [
        // no whole value for rank 1
        (Destination::Group(LEG), group_item(0), &short),
        // no rank by name of the trait, when sent to it alone
        (Destination::Node, item(JOINT, 0), &one),
    ];
    for (to, target, values) in cases {
        let error = refusal(knee.get(to, write_each(3, target, values)).await, 3);
        assert!(matches!(error, ChorusErrorOwned::NoSlot), "{error:?}");
    }
    let read_only = write_each(3, group_item(1), &one);
    let error = refusal(knee.get(Destination::Group(LEG), read_only).await, 3);
    assert!(
        matches!(error, ChorusErrorOwned::KindNotSupported),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_jump_in_the_numbers_counts_the_syncs_that_were_missed() {
    let mut knee = knee();
    let missed = |knee: &Board<JointBoard>| knee.node.missed_syncs(0).unwrap().get();
    // whatever comes first is the start; the same one again changes nothing
    for (n, expected) in [(254, 0), (254, 0), (255, 0), (0, 0), (3, 2), (1, 2), (2, 2)] {
        knee.get(Destination::All, step(0, n)).await;
        assert_eq!(missed(&knee), expected, "after {n}");
    }
    assert!(knee.node.missed_syncs(1).is_none());
    let unknown = ChorusMessage::Sync {
        seq: UNib32(4),
        point: SyncPointIndex::new(UNib32(1)),
        n: SyncSeq::new(1),
    };
    let error = refusal(knee.get(Destination::All, unknown).await, 4);
    assert!(matches!(error, ChorusErrorOwned::UnknownSyncPoint));
}

#[tokio::test]
async fn errors_of_the_items_come_back_as_they_are_on_data0() {
    let mut knee = knee();
    let request_error = |error| match error {
        ChorusErrorOwned::Request(error) => error.kind,
        other => panic!("{other:?}"),
    };
    let no_item = knee.get(Destination::All, read(2, item(JOINT, 9))).await;
    let error = request_error(refusal(no_item, 2));
    assert!(matches!(error, ErrorKindOwned::BadPath), "{error:?}");
    let short = knee
        .get(Destination::All, write(2, item(JOINT, 0), &[1]))
        .await;
    let error = request_error(refusal(short, 2));
    assert!(
        matches!(error, ErrorKindOwned::PropertyDesFailed),
        "{error:?}"
    );
    let deep = [ResourceIndex::new(UNib32(0)); 16];
    let deep = ChorusTarget::Path {
        trait_gid: JOINT,
        path: RefVec::Slice { slice: &deep },
    };
    let error = request_error(refusal(knee.get(Destination::All, read(2, deep)).await, 2));
    assert!(matches!(error, ErrorKindOwned::BadPath), "{error:?}");
    let long = write(2, item(JOINT, 0), &[0; 64]);
    let error = request_error(refusal(knee.get(Destination::All, long).await, 2));
    assert!(
        matches!(error, ErrorKindOwned::OperationNotSupported),
        "{error:?}"
    );
}

#[tokio::test]
async fn what_is_no_request_for_the_node_is_ignored() {
    let mut knee = knee();
    let other_leg = Destination::Group(JointBoard::CHORUS_LEG.at(0));
    assert!(knee.get(other_leg, read(1, group_item(1))).await.is_empty());
    let value = ChorusMessage::Value {
        seq: UNib32(1),
        data: TailBytes(&[]),
    };
    let refused = ChorusMessage::Refused {
        seq: UNib32(1),
        error: ChorusError::NoSlot,
    };
    let publish = ChorusMessage::Publish {
        trait_gid: JOINT,
        item: ResourceIndex::new(UNib32(0)),
        data: TailBytes(&[]),
    };
    for message in [value, refused, publish] {
        assert!(knee.get(Destination::Node, message).await.is_empty());
    }
    let mut out = [0; 64];
    for garbage in [&[][..], &[0xff], &[0xff; 9], &[0x01]] {
        let to = Destination::Node;
        let answer = knee
            .node
            .receive(HOST, to, Priority::NORMAL, garbage, &mut out);
        assert!(answer.is_none());
        assert!(knee.node.next_request().is_none(), "{garbage:?}");
    }
    // a group's item names a trait only in a message to a group
    let error = refusal(knee.get(Destination::All, read(1, group_item(1))).await, 1);
    assert!(matches!(error, ChorusErrorOwned::TargetNotSupported));
}

#[test]
fn a_node_joins_the_groups_of_its_roles() {
    let mut node = Node::<2>::new(JointBoard::CHORUS);
    let leg = |i| JointBoard::CHORUS_LEG.at(i);
    assert_eq!(node.join(GroupId(5), 0), Err(JoinError::NoSuchGroup));
    assert_eq!(node.join(leg(0), 3), Err(JoinError::RankTooHigh));
    assert_eq!(node.join_role(IMU, 0), Err(JoinError::RoleNotHere));
    assert_eq!(node.join(leg(0), 2), Ok(()));
    assert_eq!(node.join_role(JOINT, 11), Ok(()));
    assert_eq!(node.join(leg(1), 0), Err(JoinError::TableFull));
    assert_eq!(node.join(leg(0), 1), Ok(()), "another rank, no new entry");
    assert_eq!(node.rank(leg(0)), Some(1));
    assert_eq!(node.groups().collect::<Vec<_>>(), [leg(0)]);
    node.leave(leg(0));
    assert_eq!(node.join(leg(1), 0), Ok(()));
    assert_eq!(node.groups().collect::<Vec<_>>(), [leg(1)]);

    let mut torso = Node::<2>::new(Torso::CHORUS);
    assert_eq!(torso.join(leg(0), 0), Err(JoinError::RoleNotHere));
    assert_eq!(KNEE.groups().collect::<Vec<_>>(), [LEG]);
}
