use super::*;
use wire_weaver::shrink_wrap::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;

use crate::{ChorusMessage, ChorusTarget, SyncPointIndex};

const NEEDS: WireVersion = WireVersion::new(1, 0);
/// The API hash of the nodes' firmware.
const HASH: [u8; 8] = [7; 8];
const JOINT: Role = Role {
    gid: GlobalTypeId::new(517),
    index: 0,
};

fn node(id: u32) -> NodeId {
    NodeId(UNib32(id))
}

fn options(to: CallTo) -> CallOptions {
    CallOptions {
        to,
        priority: Priority::NORMAL,
        answers: true,
        needs: NEEDS,
    }
}

fn read(path: &[ResourceIndex]) -> Request<'_> {
    Request::Item {
        kind: CallKind::Read,
        role: JOINT,
        path,
    }
}

fn value(seq: u32, data: &[u8]) -> Vec<u8> {
    let mut out = [0; 64];
    let len = wire::value(&mut out, seq, data).unwrap();
    out[..len].to_vec()
}

/// The seq of the request a table sends next.
fn sent_seq(table: &mut CallTable<'_>) -> u32 {
    let mut out = [0; 64];
    let len = table.poll_send(&mut out).expect("a request").len;
    let head = wire::request_head(&mut BufReader::new(&out[..len]));
    head.unwrap().expect("a request").1
}

/// Answers with the info of a node built for `wire`.
fn info(wire: WireVersion) -> Vec<u8> {
    let info = NodeInfo {
        unique_id: ww_chorus_api::UniqueId([1; 16]),
        api_hash: ww_version::ApiHash {
            hash: RefVec::Slice { slice: &HASH },
        },
        bus_wire: wire,
        firmware: ww_version::Version::new(1, 0, 0),
        groups: RefVec::Slice { slice: &[] },
        serial: None,
    };
    info.to_ww_bytes(&mut [0; 128]).unwrap().to_vec()
}

#[test]
fn a_node_counts_once_its_version_is_known() {
    let mut store = CallStore::<4, 8, 32>::new();
    let mut table = store.table();
    let path = [ResourceIndex::new(UNib32(1))];
    let nothing = &mut |_: &mut BufWriter<'_>| Ok(());
    let started = table.begin(&read(&path), &options(CallTo::All), nothing);
    assert_eq!(started, Err(BeginError::NoLoop));
    table.set_loop(true);
    for round in 0..2 {
        let to = options(CallTo::All);
        let id = table.begin(&read(&path), &to, nothing).unwrap();
        assert_eq!(
            table.begin(&read(&path), &to, nothing),
            Err(BeginError::Busy)
        );
        let seq = sent_seq(&mut table);
        assert!(table.receive(node(3), &value(seq, &[5, 6])));
        if round == 0 {
            assert!(!table.is_complete(id), "its version is not known");
            assert_eq!(
                table.answer(id, 0),
                Some((1, node(3), Answer::VersionUnknown))
            );
            let info_seq = sent_seq(&mut table);
            assert!(table.receive(node(3), &value(info_seq, &info(WireVersion::new(1, 2)))));
        }
        assert!(table.poll_send(&mut [0; 64]).is_none());
        assert!(table.is_complete(id));
        assert_eq!(
            table.answer(id, 0),
            Some((1, node(3), Answer::Value(&[5, 6])))
        );
        assert_eq!(table.answer(id, 1), None);
        table.end(id);
    }
}

#[test]
fn what_a_node_sends_too_much_of_is_dropped() {
    let mut store = CallStore::<1, 2, 32>::new();
    let mut table = store.table();
    table.set_loop(true);
    let path = [ResourceIndex::new(UNib32(1))];
    let id = table
        .begin(&read(&path), &options(CallTo::All), &mut |_| Ok(()))
        .unwrap();
    let seq = sent_seq(&mut table);
    assert!(table.receive(node(1), &value(seq, &[1, 2, 3])), "too long");
    assert!(
        !table.receive(node(1), &value(seq, &[1])),
        "a second answer"
    );
    assert!(!table.receive(node(2), &value(seq, &[1])), "no place");
    assert!(
        !table.receive(node(1), &value(seq + 2, &[1])),
        "of no request"
    );
    assert_eq!(table.overflow(), 1);
    let info_seq = sent_seq(&mut table);
    table.receive(node(1), &value(info_seq, &info(NEEDS)));
    assert_eq!(table.answer(id, 0), Some((1, node(1), Answer::TooLong(3))));
}

#[test]
fn a_request_longer_than_its_place_does_not_start() {
    let mut store = CallStore::<1, 2, 8>::new();
    let mut table = store.table();
    table.set_loop(true);
    let path = [ResourceIndex::new(UNib32(1))];
    let to = options(CallTo::All);
    let long = table.begin(&read(&path), &to, &mut |wr| wr.write_raw_slice(&[0; 9]));
    assert!(matches!(long, Err(BeginError::Unwritable(_))));
    let point = SYNC_POINTS_MAX as u32;
    let sync = table.begin(&Request::Sync { point, roles: 1 }, &to, &mut |_| Ok(()));
    assert_eq!(sync, Err(BeginError::SyncPoint));
    assert!(table.begin(&read(&path), &to, &mut |_| Ok(())).is_ok());
}

/// Reads the item 1 from `to`, for the table's next request.
fn begin(table: &mut CallTable<'_>, to: CallTo) -> CallId {
    let path = [ResourceIndex::new(UNib32(1))];
    table
        .begin(&read(&path), &options(to), &mut |_| Ok(()))
        .expect("nothing else is under way")
}

/// Lets the nodes `ids` answer a read by all with their number, and tell that they were built for [NEEDS].
fn learn(table: &mut CallTable<'_>, ids: &[u32]) {
    let id = begin(table, CallTo::All);
    let seq = sent_seq(table);
    for node_id in ids {
        assert!(table.receive(node(*node_id), &value(seq, &[*node_id as u8])));
        let info_seq = sent_seq(table);
        assert!(table.receive(node(*node_id), &value(info_seq, &info(NEEDS))));
    }
    assert!(table.is_complete(id));
    table.end(id);
}

fn refused(seq: u32, why: wire::Refusal) -> Vec<u8> {
    let mut out = [0; 8];
    let len = wire::refused(&mut out, seq, why).unwrap();
    out[..len].to_vec()
}

fn heartbeat(hash: [u8; 2]) -> [u8; 8] {
    let ApiHashBits(bits) = ApiHashBits::of(&hash);
    let [lo, hi] = bits.to_le_bytes();
    [wire::kind::HEARTBEAT << 4, 0, 0, 0, 0, 0, lo, hi]
}

fn answers<'t>(table: &'t CallTable<'_>, id: CallId) -> Vec<(u32, Answer<'t>)> {
    let mut index = 0;
    let next = || {
        let (next, node, answer) = table.answer(id, index)?;
        index = next;
        Some((node.0.0, answer))
    };
    core::iter::from_fn(next).collect()
}

#[test]
fn a_late_answer_teaches_its_node_and_nothing_more() {
    let mut store = CallStore::<4, 8, 32>::new();
    let mut table = store.table();
    table.set_loop(true);
    let first = begin(&mut table, CallTo::All);
    let seq = sent_seq(&mut table);
    table.end(first);
    assert!(!table.receive(node(3), &value(seq, &[1])), "nobody waits");

    let second = begin(&mut table, CallTo::All);
    let second_seq = sent_seq(&mut table);
    assert!(!table.receive(node(4), &value(seq, &[1])), "of the first");
    assert_eq!(
        answers(&table, second),
        [(3, Answer::Missing), (4, Answer::Missing)]
    );
    assert!(table.receive(node(3), &value(second_seq, &[2])));
    let info_seq = sent_seq(&mut table);
    table.receive(node(3), &value(info_seq, &info(NEEDS)));
    assert!(!table.is_complete(second), "node 4 is known now");
    table.end(second);
    assert!(!table.has_message());

    // two requests ago is too long
    let third = begin(&mut table, CallTo::All);
    table.receive(node(5), &value(seq, &[1]));
    assert_eq!(answers(&table, third).len(), 2);
}

#[test]
fn a_node_of_another_line_or_an_older_revision_is_incompatible() {
    let mut store = CallStore::<4, 8, 32>::new();
    let mut table = store.table();
    table.set_loop(true);
    let path = [ResourceIndex::new(UNib32(1))];
    let options = CallOptions {
        needs: WireVersion::new(1, 2),
        ..options(CallTo::All)
    };
    let id = table
        .begin(&read(&path), &options, &mut |_| Ok(()))
        .unwrap();
    let seq = sent_seq(&mut table);
    let built = [(1, 1), (1, 2), (1, 3), (2, 2), (1, 1)].map(|(l, r)| WireVersion::new(l, r));
    for (node_id, wire) in (1..5).zip(built) {
        table.receive(node(node_id), &value(seq, &[1]));
        let info_seq = sent_seq(&mut table);
        assert!(table.receive(node(node_id), &value(info_seq, &info(wire))));
    }
    let value = Answer::Value(&[1]);
    let expected = [
        (1, Answer::Incompatible(built[0])),
        (2, value),
        (3, value),
        (4, Answer::Incompatible(built[3])),
    ];
    assert_eq!(answers(&table, id), expected);
    assert!(table.is_complete(id));
}

#[test]
fn a_node_that_wont_tell_its_version_ends_the_wait() {
    let mut store = CallStore::<4, 8, 32>::new();
    let mut table = store.table();
    table.set_loop(true);
    for _ in 0..2 {
        let id = begin(&mut table, CallTo::Node(node(3)));
        let seq = sent_seq(&mut table);
        table.receive(node(3), &value(seq, &[1]));
        // asked again each time: it may have got other firmware
        let info_seq = sent_seq(&mut table);
        assert!(table.receive(node(3), &refused(info_seq, wire::Refusal::TraitNotHere)));
        assert!(table.is_complete(id));
        assert_eq!(answers(&table, id), [(3, Answer::VersionUnknown)]);
        table.end(id);
    }
}

#[test]
fn other_firmware_on_a_node_is_asked_anew() {
    let mut store = CallStore::<4, 8, 32>::new();
    let mut table = store.table();
    table.set_loop(true);
    learn(&mut table, &[1, 2]);
    let id = begin(&mut table, CallTo::All);
    let seq = sent_seq(&mut table);
    table.receive(node(1), &value(seq, &[1]));
    table.receive(node(1), &heartbeat([HASH[0], HASH[1]]));
    assert_eq!(answers(&table, id)[0], (1, Answer::Value(&[1])));
    table.receive(node(1), &heartbeat([1, 2]));
    // the old one said it
    assert_eq!(
        answers(&table, id),
        [(1, Answer::Missing), (2, Answer::Missing)]
    );
    assert_eq!(table.wire_of(node(1)), None);
    table.end(id);

    // it may not serve the role any more: nobody waits for it, and its answer counts with its new version
    let id = begin(&mut table, CallTo::All);
    let seq = sent_seq(&mut table);
    table.receive(node(2), &value(seq, &[2]));
    assert!(table.is_complete(id));
    assert_eq!(answers(&table, id), [(2, Answer::Value(&[2]))]);
    table.receive(node(1), &value(seq, &[1]));
    assert!(!table.is_complete(id));
    let info_seq = sent_seq(&mut table);
    table.receive(node(1), &value(info_seq, &info(WireVersion::new(2, 0))));
    let incompatible = Answer::Incompatible(WireVersion::new(2, 0));
    assert_eq!(answers(&table, id)[0], (1, incompatible));
}

#[test]
fn a_group_waits_for_its_number_of_members() {
    let mut store = CallStore::<4, 8, 32>::new();
    let mut table = store.table();
    table.set_loop(true);
    learn(&mut table, &[1, 2, 3]);
    let group = CallTo::Group {
        id: GroupId(4),
        members: 2,
    };
    let id = begin(&mut table, group);
    let seq = sent_seq(&mut table);
    table.receive(node(3), &value(seq, &[3]));
    assert!(!table.is_complete(id));
    assert_eq!(answers(&table, id), [(3, Answer::Value(&[3]))]);
    table.receive(node(1), &value(seq, &[1]));
    assert!(table.is_complete(id));
}

#[test]
fn a_sync_waits_for_the_nodes_with_a_staged_item() {
    let mut store = CallStore::<4, 8, 32>::new();
    let mut table = store.table();
    table.set_loop(true);
    learn(&mut table, &[1, 2]);
    let request = Request::Sync {
        point: 0,
        roles: 0b10,
    };
    let nothing = &mut |_: &mut BufWriter<'_>| Ok(());
    let id = table
        .begin(&request, &options(CallTo::All), nothing)
        .unwrap();
    let seq = sent_seq(&mut table);
    assert!(!table.is_complete(id), "some node should answer");
    table.receive(node(3), &value(seq, &[]));
    let info_seq = sent_seq(&mut table);
    table.receive(node(3), &value(info_seq, &info(NEEDS)));
    assert!(table.is_complete(id), "nodes 1 and 2 have another role");
    assert_eq!(answers(&table, id), [(3, Answer::Value(&[]))]);
}

#[test]
fn a_sync_that_is_not_sent_uses_no_number() {
    let mut store = CallStore::<1, 2, 32>::new();
    let mut table = store.table();
    table.set_loop(true);
    let request = Request::Sync { point: 1, roles: 1 };
    let to = options(CallTo::All);
    let mut sync = |out: &mut [u8]| {
        let id = table.begin(&request, &to, &mut |_| Ok(())).unwrap();
        let len = table.poll_send(out).map(|sent| sent.len);
        let is_unsendable = table.is_unsendable(id);
        assert_eq!(table.is_sent(id), !is_unsendable);
        table.end(id);
        (len, is_unsendable)
    };
    let mut out = [0; 8];
    for expected in [0, 1] {
        assert_eq!(sync(&mut []), (None, true));
        let (len, is_unsendable) = sync(&mut out);
        assert!(!is_unsendable);
        let message = ChorusMessage::from_ww_bytes(&out[..len.unwrap()]).unwrap();
        let ChorusMessage::Sync { point, n, .. } = message else {
            panic!("a sync: {message:?}");
        };
        assert_eq!((point.get().0, n.get()), (1, expected));
    }
}

#[test]
fn every_request_is_the_message_of_its_type() {
    let mut store = CallStore::<1, 2, 64>::new();
    let mut table = store.table();
    table.set_loop(true);
    let short = [ResourceIndex::new(UNib32(1))];
    let long = [3, 200].map(|id| ResourceIndex::new(UNib32(id)));
    let group = CallTo::Group {
        id: GroupId(1),
        members: 3,
    };
    let mut out = [0; 64];
    // over the wrap of the request's number
    for round in 0..300 {
        for (to, path) in [CallTo::All, CallTo::Node(node(4)), group]
            .iter()
            .flat_map(|to| [(*to, &short[..]), (*to, &long[..])])
        {
            let kinds = [
                CallKind::Call,
                CallKind::Read,
                CallKind::Write,
                CallKind::WriteEach,
            ];
            let kind = kinds[round % 4];
            let request = Request::Item {
                kind,
                role: JOINT,
                path,
            };
            let data: &[u8] = if kind == CallKind::Read { &[] } else { &[9, 8] };
            let id = table
                .begin(&request, &options(to), &mut |wr| match kind {
                    // as the value `()` is written
                    CallKind::Read => Ok(()),
                    _ => wr.write_raw_slice(data),
                })
                .unwrap();
            let sent = table.poll_send(&mut out).expect("a request");
            table.end(id);

            let trait_gid = JOINT.gid;
            let target = match (to, path) {
                (CallTo::Group { .. }, [item]) => ChorusTarget::GroupItem(*item),
                (CallTo::Group { .. }, path) => {
                    ChorusTarget::GroupPath(RefVec::Slice { slice: path })
                }
                (_, [item]) => ChorusTarget::Item {
                    trait_gid,
                    item: *item,
                },
                (_, path) => ChorusTarget::Path {
                    trait_gid,
                    path: RefVec::Slice { slice: path },
                },
            };
            let (seq, bytes) = (UNib32(id.0.into()), TailBytes(data));
            let message = match kind {
                CallKind::Call => ChorusMessage::Call {
                    seq,
                    target,
                    args: bytes,
                },
                CallKind::Read => ChorusMessage::Read { seq, target },
                CallKind::Write => ChorusMessage::Write {
                    seq,
                    target,
                    data: bytes,
                },
                CallKind::WriteEach => ChorusMessage::WriteEach {
                    seq,
                    target,
                    values: bytes,
                },
            };
            assert_eq!(&out[..sent.len], message.to_ww_bytes(&mut [0; 64]).unwrap());
        }
    }
    let sync = Request::Sync { point: 2, roles: 1 };
    let to = options(CallTo::All);
    let id = table.begin(&sync, &to, &mut |_| Ok(())).unwrap();
    let sent = table.poll_send(&mut out).expect("a sync");
    let message = ChorusMessage::Sync {
        seq: UNib32(id.0.into()),
        point: SyncPointIndex::new(UNib32(2)),
        n: SyncSeq::new(0),
    };
    assert_eq!(&out[..sent.len], message.to_ww_bytes(&mut [0; 64]).unwrap());
}
