//! `ww_chorus::Node`: what a message of the bus makes a board run, and what it replies.

use chorus::{joint_board::JointBoard, torso::Torso};
use chorus_bus_api::{Angle, JointTorque};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::{NodeId, NoopRawMutex, Peer};
use ww_chorus::{
    Answer, ChorusError, ChorusErrorOwned, ChorusMessage, ChorusMessageOwned, ChorusTarget,
    Destination, Due, GroupId, JoinError, Node, Received, SyncPointIndex, SyncSeq,
};
use ww_client_server::held::SharedTime;
use ww_client_server::{ErrorKindOwned, ResourceIndex, resource_path};
use ww_si::{Micros, origins::UnixMicros};

use crate::message::{
    IMU, JOINT, at, freeze, group_item, item, read, step, torques, write, write_each,
};

const HOST: NodeId = NodeId(1);
const LEG: GroupId = JointBoard::CHORUS_LEG.at(1);

/// A node as a firmware has it: in a `static`, its group and its rank among the twelve joints built in.
static KNEE: Node = Node::new(JointBoard::CHORUS)
    .in_group(LEG, 1)
    .in_role(JOINT, 4);

/// A board and its node.
struct Board<S> {
    node: Node<8, 4, 64, 2>,
    server: S,
    shared: SharedTime,
}

fn locked(now: u64) -> SharedTime {
    SharedTime::Locked(UnixMicros::from_raw(now))
}

fn knee() -> Board<JointBoard> {
    let mut node = Node::new(JointBoard::CHORUS);
    node.join(LEG, KNEE.rank(LEG).unwrap()).unwrap();
    node.join_role(JOINT, 4).unwrap();
    Board {
        node,
        server: JointBoard::new(),
        shared: locked(1000),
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
                let received = Received {
                    from: HOST,
                    to,
                    priority: Priority::URGENT,
                    message: message.to_ww_bytes(&mut buf).unwrap(),
                };
                let answer = self.node.receive(&received, || self.shared, &mut out);
                let mut replies: Vec<_> = answer.iter().map(reply).collect();
                replies.extend(self.run().await);
                replies
            }

            /// Runs what is due at the shared time and returns every reply.
            async fn due(&mut self) -> Vec<ChorusMessageOwned> {
                let mut out = [0; 128];
                let mut replies = vec![];
                loop {
                    match self.node.due(self.shared, &mut out) {
                        Due::Nothing => return replies,
                        Due::Run => replies.extend(self.run().await),
                        Due::Refused(answer) => replies.push(reply(&answer)),
                    }
                }
            }

            async fn run(&mut self) -> Vec<ChorusMessageOwned> {
                let mut out = [0; 128];
                let mut replies = vec![];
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
                    replies.extend(self.node.answered(event, &mut out).iter().map(reply));
                }
                replies
            }
        }
    };
}
board!(JointBoard);
board!(Torso);

fn reply(answer: &Answer<'_>) -> ChorusMessageOwned {
    assert_eq!((answer.to, answer.priority), (HOST, Priority::URGENT));
    ChorusMessageOwned::from_ww_bytes_owned(answer.message).unwrap()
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

#[tokio::test]
async fn a_request_runs_the_handler_it_has_on_data0() {
    let mut knee = knee();
    let nothing = knee.get(Destination::All, freeze(0)).await;
    assert!(nothing.is_empty(), "nobody asked: {nothing:?}");
    assert_eq!(knee.server.freezes, 1);
    assert_eq!(knee.server.asked_by, Some(Peer::Node(HOST)));
    assert_eq!(
        value(knee.get(Destination::Node, freeze(300)).await, 300),
        [0u8; 0]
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
        shared: SharedTime::Free,
    };
    assert!(torso.get(Destination::All, freeze(5)).await.is_empty());
    assert!(torso.get(Destination::All, step(5, 1)).await.is_empty());
    for message in [freeze(5), step(5, 1)] {
        let error = refusal(torso.get(Destination::Node, message).await, 5);
        assert!(matches!(error, ChorusErrorOwned::TraitNotHere), "{error:?}");
    }
    assert!(torso.get(Destination::Node, freeze(0)).await.is_empty());
    let later = freeze(5);
    let later = torso.get(Destination::All, at(6, 2000, &later)).await;
    assert!(later.is_empty());
    assert!(torso.due().await.is_empty(), "nothing waits");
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
    assert_eq!(value(replies, 1), [0u8; 0]);
    let max = resource_path([3, 0]);
    let path = ChorusTarget::GroupPath(RefVec::Slice { slice: &max });
    let values = torques(&[100, 200, 300]);
    assert!(knee.get(leg, write_each(0, path, &values)).await.is_empty());
    assert_eq!(knee.server.torque, JointTorque::new(0), "only staged");

    assert_eq!(
        value(knee.get(Destination::All, step(9, 1)).await, 9),
        [0u8; 0]
    );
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
    let mut syncs = vec![(254, 0), (254, 0), (255, 0), (0, 0), (3, 2), (1, 2), (2, 2)];
    // a requester that starts again starts at 0, also when that is ahead
    syncs.extend([(200, 2), (0, 2), (1, 2), (3, 3)]);
    for (n, expected) in syncs {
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
async fn a_request_waits_for_its_time() {
    let mut knee = knee();
    let torque = torques(&[7, 8, 9]);
    // one after the other in time, not as they came
    let step = step(12, 1);
    let replies = knee.get(Destination::All, at(1, 3000, &step)).await;
    assert_eq!(value(replies, 1), [0u8; 0], "it waits");
    let write = write_each(0, group_item(0), &torque);
    let write = at(0, 2000, &write);
    assert!(knee.get(Destination::Group(LEG), write).await.is_empty());
    let one_more = freeze(3);
    let error = refusal(knee.get(Destination::All, at(2, 9, &one_more)).await, 2);
    assert!(matches!(error, ChorusErrorOwned::AtQueueFull));

    assert!(knee.due().await.is_empty());
    assert_eq!(knee.node.sleep(knee.shared), Some(Micros::new(999)));
    knee.shared = locked(2999);
    assert!(knee.due().await.is_empty(), "the write wanted no reply");
    assert_eq!(knee.server.torque, JointTorque::new(0));
    // the time still runs after the source is gone
    knee.shared = SharedTime::Holdover(UnixMicros::from_raw(3000));
    assert_eq!(value(knee.due().await, 12), [0u8; 0]);
    assert_eq!(knee.server.torque, JointTorque::new(8));
    assert_eq!(knee.node.sleep(knee.shared), None);
}

/// The node lost its id: what waits for the id goes, what waits for all still runs, for the same requester.
#[tokio::test]
async fn a_lost_id_drops_the_requests_to_the_node_alone() {
    let mut knee = knee();
    let call = freeze(4);
    knee.get(Destination::Node, at(0, 2000, &call)).await;
    let step = step(5, 1);
    knee.get(Destination::All, at(0, 2000, &step)).await;
    knee.node.forget_own();
    knee.shared = locked(2000);
    assert_eq!(value(knee.due().await, 5), [0u8; 0]);
    assert_eq!(knee.server.freezes, 0);
}

#[tokio::test]
async fn a_request_that_cannot_wait_is_refused_at_once() {
    let mut knee = knee();
    let freeze = freeze(4);
    let nested = at(5, 2000, &freeze);
    let error = refusal(knee.get(Destination::All, at(6, 2000, &nested)).await, 6);
    assert!(matches!(error, ChorusErrorOwned::NotTimed), "{error:?}");
    let nothing = write_each(0, item(JOINT, 0), &[]);
    let error = refusal(knee.get(Destination::All, at(6, 2000, &nothing)).await, 6);
    assert!(matches!(error, ChorusErrorOwned::NoSlot), "{error:?}");
    // for a role it lacks: as without a time
    let tilt = read(4, item(IMU, 0));
    let to_all = knee.get(Destination::All, at(6, 2000, &tilt)).await;
    assert!(to_all.is_empty());

    // one that waits is refused when the time is lost, by its own seq
    assert_eq!(
        value(knee.get(Destination::All, at(6, 2000, &freeze)).await, 6),
        [0u8; 0]
    );
    knee.shared = SharedTime::Free;
    let error = refusal(knee.due().await, 4);
    assert!(matches!(error, ChorusErrorOwned::ClockNotLocked));
    // and a new one by the inner seq when the outer is 0
    let error = refusal(knee.get(Destination::All, at(0, 2000, &freeze)).await, 4);
    assert!(matches!(error, ChorusErrorOwned::ClockNotLocked));
    assert_eq!(knee.server.freezes, 0);

    let mut none = Node::<8>::new(JointBoard::CHORUS);
    let (mut buf, mut out) = ([0; 64], [0; 64]);
    let received = Received {
        from: HOST,
        to: Destination::All,
        priority: Priority::URGENT,
        message: at(1, 2000, &freeze).to_ww_bytes(&mut buf).unwrap(),
    };
    let answer = none
        .receive(&received, || panic!("asked"), &mut out)
        .unwrap();
    let error = refusal(vec![reply(&answer)], 1);
    assert!(matches!(error, ChorusErrorOwned::AtQueueFull));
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
        let received = Received {
            from: HOST,
            to,
            priority: Priority::NORMAL,
            message: garbage,
        };
        let answer = knee.node.receive(&received, || panic!("asked"), &mut out);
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

/// The node reads a message field by field (its own reader, a third of the derived one's flash): what it runs, the
/// derived decoder takes as a request too.
#[test]
fn a_damaged_message_runs_only_when_it_decodes() {
    let values = torques(&[1; 12]);
    let call = freeze(3);
    let path = resource_path([0]);
    let messages = [
        freeze(300),
        read(1, item(JOINT, 0)),
        read(1, group_item(1)),
        write(
            0,
            ChorusTarget::GroupPath(RefVec::Slice { slice: &path }),
            &[1, 2],
        ),
        write_each(7, item(JOINT, 1), &values),
        step(9, 200),
        at(1, 0, &call),
    ];
    let mut damaged = vec![];
    for message in messages {
        let whole = message.to_ww_bytes(&mut [0; 128]).unwrap().to_vec();
        damaged.extend((0..whole.len()).map(|len| whole[..len].to_vec()));
        damaged.extend((0..whole.len() * 8).map(|bit| {
            let mut flipped = whole.clone();
            flipped[bit / 8] ^= 1 << (bit % 8);
            flipped
        }));
        damaged.push(whole);
    }
    let mut knee = knee();
    let (mut ran, mut out) = (0, [0; 128]);
    for message in &damaged {
        for to in [Destination::Node, Destination::Group(LEG), Destination::All] {
            let received = Received {
                from: HOST,
                to,
                priority: Priority::NORMAL,
                message,
            };
            knee.node.receive(&received, || knee.shared, &mut out);
            if knee.node.has_work() {
                ran += 1;
                let decoded = ChorusMessage::from_ww_bytes(message);
                assert!(decoded.is_ok_and(|m| m.is_request()), "{message:02x?}");
            }
            knee.node.clear();
        }
    }
    assert!(ran > 100, "{ran}");
}
