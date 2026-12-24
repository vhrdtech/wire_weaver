use super::*;
use wire_weaver::shrink_wrap::BufReader;

const NEEDS: WireVersion = WireVersion::new(1, 0);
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
    use wire_weaver::shrink_wrap::{RefVec, SerializeShrinkWrap};
    let info = NodeInfo {
        unique_id: ww_chorus_api::UniqueId([1; 16]),
        api_hash: ww_version::ApiHash {
            hash: RefVec::Slice { slice: &[7; 8] },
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
    let sync = table.begin(&Request::Sync { point }, &to, &mut |_| Ok(()));
    assert_eq!(sync, Err(BeginError::SyncPoint));
    assert!(table.begin(&read(&path), &to, &mut |_| Ok(())).is_ok());
}
