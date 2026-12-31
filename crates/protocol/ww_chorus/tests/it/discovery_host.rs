//! The host's side of discovery: the roster, the allocator and a bus-wide bit-rate switch, driven by hand and on a
//! bus of nodes in memory.

use wire_weaver::shrink_wrap::un::U23;
use wire_weaver::shrink_wrap::{UNib32, prelude::*};
use ww_chorus::discovery::allocator::{IdAllocator, UNCONFIRMED_FOR, unconfirmed_for};
use ww_chorus::discovery::host::DEFAULT_HOST_NODE;
use ww_chorus::discovery::roster::{Roster, RosterEvent, SilentBoard};
use ww_chorus::discovery::{Destination, KeptId, NodeDiscovery, PseudoId, Source, Taken, request};
use ww_chorus::ww_chorus_api::args::{
    AllocateArgs, IdConflictArgs, SetNodeIdArgs, allocator, bus_node,
};
use ww_chorus::ww_chorus_api::{
    ApiHashBits, Health, Heartbeat, IdOrigin, Mode, NodeId, NodeInfo, UidHash, UniqueId, Uptime,
};
use ww_chorus::{ChorusMessage, ChorusTarget};
use ww_client_server::ResourceIndex;
use ww_client_server::held::SharedTime;
use ww_si::Millis;
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_version::{ApiHash, Version, WireVersion};

use super::discovery::{API_HASH, HOST, config, ms, node, unique_id};

const N: usize = 64;

fn roster() -> Roster<N> {
    Roster::new(HOST, Millis::new(1000))
}

pub(crate) fn heartbeat(uptime: u32, uid_hash: UidHash, api_hash: u16) -> ChorusMessage<'static> {
    ChorusMessage::Heartbeat(Heartbeat {
        fixed: false,
        uptime: Uptime::new(U23::new(uptime).unwrap()),
        health: Health::Nominal,
        mode: Mode::Operational,
        uid_hash,
        api_hash: ApiHashBits(api_hash),
    })
}

/// The node info reads the roster sends at `now`: their destination and request id.
fn reads(roster: &mut Roster<N>, now: DeviceMicros<u64>) -> Vec<(Destination, UNib32)> {
    let mut buf = [0u8; 96];
    let mut reads = Vec::new();
    while let Some(transmit) = roster.poll_transmit(now, &mut buf) {
        assert_eq!(transmit.source, Source::Node(HOST));
        let ChorusMessage::Read { seq, target } =
            ChorusMessage::from_ww_bytes(transmit.bytes).unwrap()
        else {
            panic!("not a read");
        };
        assert!(matches!(
            target,
            ChorusTarget::Item { item, .. } if item.get().0 == bus_node::INFO
        ));
        reads.push((transmit.destination, seq));
    }
    reads
}

fn info_bytes(unique_id: UniqueId) -> Vec<u8> {
    let mut buf = [0u8; 96];
    NodeInfo {
        unique_id,
        api_hash: ApiHash {
            hash: RefVec::new_bytes(&API_HASH),
        },
        bus_wire: WireVersion::new(1, 0),
        firmware: Version::new(0, 3, 1),
        groups: RefVec::Slice { slice: &[] },
        serial: None,
    }
    .to_ww_bytes(&mut buf)
    .unwrap()
    .to_vec()
}

fn answer<'m>(
    roster: &mut Roster<N>,
    from: NodeId,
    seq: UNib32,
    info: &'m [u8],
) -> Option<RosterEvent<'m>> {
    let value = ChorusMessage::Value {
        seq,
        data: wire_weaver::shrink_wrap::tail_bytes::TailBytes(info),
    };
    roster.handle(ms(0), Source::Node(from), &value)
}

#[test]
fn a_node_joins_answers_its_info_read_and_goes_offline_after_3_missed_heartbeats() {
    let mut roster = roster();
    let uid = unique_id(1);
    let hb = heartbeat(10, uid.hash(), 0xabcd);
    assert_eq!(
        roster.handle(ms(0), Source::Node(node(5)), &hb),
        Some(RosterEvent::Joined(node(5)))
    );
    assert_eq!(roster.poll_at(), ms(0));
    let read = reads(&mut roster, ms(0));
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].0, Destination::Node(node(5)));

    let info = info_bytes(uid);
    let Some(RosterEvent::Info { node: from, info }) =
        answer(&mut roster, node(5), read[0].1, &info)
    else {
        panic!("no info");
    };
    assert_eq!((from, info.unique_id), (node(5), uid));
    let member = *roster.get(node(5)).unwrap();
    assert!(member.online);
    assert_eq!(member.unique_id, Some(uid));
    assert_eq!(member.uptime.get(), 10);

    // heard each second up to 2 s, then silent: offline 3.5 periods after the last
    for s in 1..=2 {
        assert_eq!(
            roster.handle(
                ms(s * 1000),
                Source::Node(node(5)),
                &heartbeat(10 + s as u32, uid.hash(), 0xabcd)
            ),
            None
        );
    }
    assert!(
        reads(&mut roster, ms(2000)).is_empty(),
        "answered: no read again"
    );
    assert_eq!(roster.poll_at(), DeviceMicros::from_raw(5_500_001));
    assert_eq!(roster.poll(ms(5_500)), None);
    assert_eq!(
        roster.poll(DeviceMicros::from_raw(5_500_001)),
        Some(RosterEvent::Offline(node(5)))
    );
    assert_eq!(roster.poll(ms(9_000)), None);
    assert_eq!(roster.online().count(), 0);

    // back: joined again, read again
    assert_eq!(
        roster.handle(
            ms(9_000),
            Source::Node(node(5)),
            &heartbeat(20, uid.hash(), 0xabcd)
        ),
        Some(RosterEvent::Joined(node(5)))
    );
    assert_eq!(reads(&mut roster, ms(9_000)).len(), 1);
}

#[test]
fn request_ids_start_where_the_host_says_and_never_are_0() {
    let ids = |first| {
        let mut roster = roster().first_seq(first);
        [(); 2].map(|()| roster.next_seq().0)
    };
    assert_eq!(ids(0), [1, 2]);
    assert_eq!(ids(0x3ffe), [0x3fff, 1]);
    // 15 more than a multiple of the 0x3fff ids
    assert_eq!(ids(u32::MAX), [16, 17]);
}

/// Two hosts with one node id: each gets the answers to both.
#[test]
fn an_answer_to_another_host_is_not_taken() {
    let (mut ours, mut theirs) = (roster().first_seq(10), roster().first_seq(500));
    let uid = unique_id(1);
    let mut seqs = [&mut ours, &mut theirs].map(|roster| {
        roster.handle(ms(0), Source::Node(node(5)), &heartbeat(10, uid.hash(), 0));
        let read = reads(roster, ms(0));
        assert_eq!(read.len(), 1);
        read[0].1
    });
    let info = info_bytes(uid);
    for roster in [&mut ours, &mut theirs] {
        let [own, other] = seqs;
        assert!(answer(roster, node(5), other, &info).is_none());
        let taken = answer(roster, node(5), own, &info);
        assert!(matches!(taken, Some(RosterEvent::Info { .. })));
        seqs.reverse();
    }
}

#[test]
fn a_listen_only_roster_sends_only_a_roll_call() {
    let mut roster = roster().listen_only();
    let uid = unique_id(1);
    for (s, uptime) in [(0, 10), (1000, 11), (2000, 1)] {
        roster.handle(
            ms(s),
            Source::Node(node(5)),
            &heartbeat(uptime, uid.hash(), 0xabcd),
        );
        assert!(
            reads(&mut roster, ms(s)).is_empty(),
            "no read on join or reboot"
        );
    }
    assert_eq!(roster.get(node(5)).unwrap().uptime.get(), 1);
    assert_ne!(roster.poll_at(), ms(0), "nothing due");

    roster.roll_call();
    let read = reads(&mut roster, ms(2000));
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].0, Destination::All);
    let info = info_bytes(uid);
    assert!(matches!(
        answer(&mut roster, node(5), read[0].1, &info),
        Some(RosterEvent::Info { node: from, .. }) if from == node(5)
    ));
    assert_eq!(roster.get(node(5)).unwrap().unique_id, Some(uid));

    // one node alone, once heard
    assert!(!roster.read_info(node(6)));
    assert!(roster.read_info(node(5)));
    let read = reads(&mut roster, ms(2000));
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].0, Destination::Node(node(5)));
}

#[test]
fn uptime_unwraps_past_23_bits_and_a_drop_is_a_reboot() {
    let mut roster = roster();
    let hash = unique_id(1).hash();
    let top = (1 << 23) - 1;
    roster.handle(ms(0), Source::Node(node(5)), &heartbeat(top, hash, 0));
    reads(&mut roster, ms(0));
    assert_eq!(
        roster.handle(ms(1000), Source::Node(node(5)), &heartbeat(0, hash, 0)),
        None
    );
    assert_eq!(roster.get(node(5)).unwrap().uptime.get(), 1 << 23);
    assert_eq!(
        roster.handle(ms(2000), Source::Node(node(5)), &heartbeat(1, hash, 0)),
        None
    );
    assert_eq!(roster.get(node(5)).unwrap().uptime.get(), (1 << 23) + 1);

    assert_eq!(
        roster.handle(ms(3000), Source::Node(node(5)), &heartbeat(0, hash, 0)),
        Some(RosterEvent::Rebooted(node(5)))
    );
    assert_eq!(roster.get(node(5)).unwrap().uptime.get(), 0);
    assert_eq!(
        reads(&mut roster, ms(3000)).len(),
        1,
        "read again after a reboot"
    );
}

#[test]
fn a_read_goes_again_until_answered_and_after_an_api_change() {
    let mut roster = roster();
    let uid = unique_id(1);
    roster.handle(ms(0), Source::Node(node(5)), &heartbeat(1, uid.hash(), 1));
    let first = reads(&mut roster, ms(0));
    roster.handle(ms(500), Source::Node(node(5)), &heartbeat(1, uid.hash(), 1));
    assert!(reads(&mut roster, ms(500)).is_empty(), "less than a period");
    roster.handle(
        ms(1000),
        Source::Node(node(5)),
        &heartbeat(2, uid.hash(), 1),
    );
    let second = reads(&mut roster, ms(1000));
    assert_eq!(second.len(), 1);
    assert_ne!(first[0].1, second[0].1);

    let info = info_bytes(uid);
    assert_eq!(
        answer(&mut roster, node(5), first[0].1, &info),
        None,
        "an old request id"
    );
    assert!(matches!(
        answer(&mut roster, node(5), second[0].1, &info),
        Some(RosterEvent::Info { .. })
    ));
    roster.handle(
        ms(2000),
        Source::Node(node(5)),
        &heartbeat(3, uid.hash(), 1),
    );
    assert!(reads(&mut roster, ms(2000)).is_empty());
    roster.handle(
        ms(3000),
        Source::Node(node(5)),
        &heartbeat(4, uid.hash(), 2),
    );
    assert_eq!(reads(&mut roster, ms(3000)).len(), 1, "another API");
}

#[test]
fn a_read_lost_after_a_reboot_or_an_api_change_goes_again_until_answered() {
    // uptime and API hash of the heartbeat that makes the info old
    for (uptime, api_hash) in [(1, 1), (12, 2)] {
        let mut roster = roster();
        let uid = unique_id(1);
        let info = info_bytes(uid);
        let hear = |roster: &mut Roster<N>, at: u64, uptime: u32, api_hash: u16| {
            let hb = heartbeat(uptime, uid.hash(), api_hash);
            roster.handle(ms(at), Source::Node(node(5)), &hb);
            reads(roster, ms(at))
        };
        let first = hear(&mut roster, 0, 10, 1);
        assert!(answer(&mut roster, node(5), first[0].1, &info).is_some());
        assert!(hear(&mut roster, 1000, 11, 1).is_empty(), "answered");

        let lost = hear(&mut roster, 2000, uptime, api_hash);
        assert_eq!(lost.len(), 1, "its info may be another one");
        let again = hear(&mut roster, 3000, uptime + 1, api_hash);
        assert_eq!(again.len(), 1, "not answered: read again");
        assert!(answer(&mut roster, node(5), again[0].1, &info).is_some());
        assert!(hear(&mut roster, 4000, uptime + 2, api_hash).is_empty());
    }
}

#[test]
fn two_boards_answering_as_one_node_id_are_a_conflict() {
    let mut roster = roster();
    roster.handle(ms(0), Source::Node(node(5)), &heartbeat(1, UidHash(7), 0));
    roster.roll_call();
    let read = reads(&mut roster, ms(0));
    assert_eq!(read[0].0, Destination::All, "the roll call first");
    assert_eq!(read[1].0, Destination::Node(node(5)));
    let (a, b) = (info_bytes(unique_id(1)), info_bytes(unique_id(2)));
    assert!(matches!(
        answer(&mut roster, node(5), read[0].1, &a),
        Some(RosterEvent::Info { .. })
    ));
    assert_eq!(
        answer(&mut roster, node(5), read[0].1, &b),
        Some(RosterEvent::Conflict {
            node: node(5),
            unique_ids: [unique_id(1), unique_id(2)]
        })
    );
    assert_eq!(roster.get(node(5)).unwrap().unique_id, Some(unique_id(1)));
    assert_eq!(
        answer(&mut roster, node(6), read[0].1, &b),
        None,
        "not heard yet"
    );
}

fn allocate(uid: UniqueId, preferred: Option<NodeId>) -> Vec<u8> {
    let mut args_buf = [0u8; 32];
    let args = AllocateArgs {
        unique_id: uid,
        preferred,
    }
    .to_ww_bytes(&mut args_buf)
    .unwrap();
    let mut buf = [0u8; 64];
    ChorusMessage::Call {
        seq: UNib32(0),
        target: ChorusTarget::Item {
            trait_gid: ww_chorus::discovery::ALLOCATOR_GID,
            item: ResourceIndex::new(UNib32(allocator::ALLOCATE)),
        },
        args: wire_weaver::shrink_wrap::tail_bytes::TailBytes(args),
    }
    .to_ww_bytes(&mut buf)
    .unwrap()
    .to_vec()
}

/// The node id the answer of the allocator on [HOST] gives, checking it is `set_node_id` to All for `uid`.
fn given(transmit: Option<ww_chorus::discovery::Transmit<'_>>, uid: UniqueId) -> Option<NodeId> {
    given_by(HOST, transmit, uid)
}

/// [given] by the allocator on `host`.
fn given_by(
    host: NodeId,
    transmit: Option<ww_chorus::discovery::Transmit<'_>>,
    uid: UniqueId,
) -> Option<NodeId> {
    let transmit = transmit?;
    assert_eq!(transmit.source, Source::Node(host));
    assert_eq!(transmit.destination, Destination::All);
    let ChorusMessage::Call {
        target: ChorusTarget::Item { item, .. },
        args,
        ..
    } = ChorusMessage::from_ww_bytes(transmit.bytes).unwrap()
    else {
        panic!("not a call");
    };
    assert_eq!(item.get().0, bus_node::SET_NODE_ID);
    let args = SetNodeIdArgs::from_ww_bytes(args.0).unwrap();
    assert_eq!(args.unique_id, uid);
    assert_eq!(args.origin, IdOrigin::Allocated);
    Some(args.node)
}

fn ask(
    allocator: &mut IdAllocator<N>,
    roster: &mut Roster<N>,
    now: DeviceMicros<u64>,
    uid: UniqueId,
    preferred: Option<NodeId>,
) -> Option<NodeId> {
    let bytes = allocate(uid, preferred);
    let message = ChorusMessage::from_ww_bytes(&bytes).unwrap();
    let mut buf = [0u8; 96];
    given(allocator.handle(now, &message, roster, &mut buf), uid)
}

/// The board `uid` sends a heartbeat from `from`.
fn hear(
    allocator: &mut IdAllocator<N>,
    now: DeviceMicros<u64>,
    from: NodeId,
    uid: UniqueId,
) -> Option<UniqueId> {
    let ChorusMessage::Heartbeat(heartbeat) = heartbeat(1, uid.hash(), 0) else {
        unreachable!("it makes one")
    };
    allocator.heard(now, from, &heartbeat)
}

/// [ask], and the board sends a heartbeat from the id it gets.
fn take_id(
    allocator: &mut IdAllocator<N>,
    roster: &mut Roster<N>,
    now: DeviceMicros<u64>,
    uid: UniqueId,
    preferred: Option<NodeId>,
) -> Option<NodeId> {
    let node = ask(allocator, roster, now, uid, preferred)?;
    hear(allocator, now, node, uid);
    assert_eq!(allocator.node_of(uid), Some(node));
    Some(node)
}

#[test]
fn the_allocator_keeps_a_board_on_its_id_and_hands_out_free_ones_from_the_top() {
    let mut roster = roster();
    let mut table = IdAllocator::<N>::new(HOST);
    let (a, b, c) = (unique_id(1), unique_id(2), unique_id(3));
    let steps = [
        (a, None, 62, "63 is the host's"),
        (a, Some(node(4)), 62, "the table first"),
        (b, Some(node(4)), 4, "then the preferred id"),
        (c, Some(node(4)), 61, "4 is b's"),
        (c, Some(node(63)), 61, "the table first"),
    ];
    for (uid, preferred, expected, why) in steps {
        let taken = take_id(&mut table, &mut roster, ms(0), uid, preferred);
        assert_eq!(taken, Some(node(expected)), "{why}");
    }
    assert_eq!(
        table.entries().collect::<Vec<_>>(),
        [(node(4), b), (node(61), c), (node(62), a)]
    );

    // a static node on 60, and another on 59 that went offline: neither is handed out while a free one is left
    let now = ms(4000);
    roster.handle(ms(0), Source::Node(node(60)), &heartbeat(1, UidHash(1), 0));
    roster.handle(ms(0), Source::Node(node(59)), &heartbeat(1, UidHash(2), 0));
    roster.handle(now, Source::Node(node(60)), &heartbeat(5, UidHash(1), 0));
    while roster.poll(now).is_some() {}
    assert!(!roster.get(node(59)).unwrap().online);
    let d = unique_id(4);
    assert_eq!(
        take_id(&mut table, &mut roster, now, d, Some(node(60))),
        Some(node(58))
    );

    // the table's id of a board is not given back while another board is heard on it
    roster.handle(now, Source::Node(node(62)), &heartbeat(1, UidHash(9), 0));
    assert_eq!(
        take_id(&mut table, &mut roster, now, a, None),
        Some(node(57))
    );

    // full: ids of offline nodes go last, then none
    for byte in 10..=200u8 {
        if take_id(&mut table, &mut roster, now, unique_id(byte), None).is_none() {
            break;
        }
    }
    assert_eq!(
        table.entries().count(),
        60,
        "1..=62 but 60 and 62, heard online"
    );
    assert!(table.entries().any(|(id, _)| id == node(59)));
    assert!(!table.insert(unique_id(1), HOST));
    assert!(!table.insert(unique_id(1), node(64)));
}

#[test]
fn a_board_gets_into_the_table_with_its_own_heartbeat_only() {
    let mut roster = roster();
    let mut table = IdAllocator::<N>::new(HOST);
    let (a, b) = (unique_id(1), unique_id(2));
    assert_eq!(ask(&mut table, &mut roster, ms(0), a, None), Some(node(62)));
    assert_eq!(table.entries().count(), 0);
    assert!(table.is_given(ms(0), node(62)));
    // the same answer again, and another id for another board
    assert_eq!(ask(&mut table, &mut roster, ms(0), a, None), Some(node(62)));
    assert_eq!(ask(&mut table, &mut roster, ms(0), b, None), Some(node(61)));

    assert_eq!(hear(&mut table, ms(1), node(62), b), None, "b's is 61");
    assert_eq!(hear(&mut table, ms(1), node(60), a), None, "a's is 62");
    assert_eq!(hear(&mut table, ms(1), node(62), a), Some(a));
    assert_eq!(table.entries().collect::<Vec<_>>(), [(node(62), a)]);

    // asking again doesn't keep b's place
    assert_eq!(
        ask(&mut table, &mut roster, ms(4_999), b, None),
        Some(node(61))
    );
    assert_eq!(hear(&mut table, ms(5_000), node(61), b), None, "too late");
    assert!(!table.is_given(ms(5_000), node(61)));
    assert!(table.is_given(ms(5_000), node(62)), "a stays");
}

#[test]
fn boards_beyond_the_places_wait_and_those_of_the_table_do_not() {
    let mut roster = roster();
    let mut table = IdAllocator::<N>::new(HOST);
    let known = unique_id(100);
    assert!(table.insert(known, node(9)));
    for byte in 1..=8 {
        let taken = ask(&mut table, &mut roster, ms(0), unique_id(byte), None);
        assert!(taken.is_some(), "place {byte}");
    }
    let ninth = unique_id(9);
    assert_eq!(ask(&mut table, &mut roster, ms(1), ninth, None), None);
    let taken = ask(&mut table, &mut roster, ms(1), known, None);
    assert_eq!(taken, Some(node(9)), "it needs no place");

    // one board is heard: its place is free
    hear(&mut table, ms(2), node(62), unique_id(1));
    let taken = ask(&mut table, &mut roster, ms(2), ninth, None);
    assert_eq!(taken, Some(node(54)), "below the others'");
}

#[test]
fn ids_of_other_hosts_are_not_handed_out() {
    let mut roster = roster();
    let mut table = IdAllocator::<N>::new(HOST);
    table.set_hosts([node(62), node(60)]);
    let a = unique_id(1);
    let taken = take_id(&mut table, &mut roster, ms(0), a, Some(node(60)));
    assert_eq!(taken, Some(node(61)));
    // the hosts may come back on their ids: these go last
    table.set_hosts([]);
    let b = unique_id(2);
    let taken = take_id(&mut table, &mut roster, ms(0), b, Some(node(62)));
    assert_eq!(taken, Some(node(59)));
    let others = (3..=200u8).map_while(|byte| {
        let uid = unique_id(byte);
        take_id(&mut table, &mut roster, ms(0), uid, None)
    });
    let others: Vec<_> = others.collect();
    assert_eq!(others.len(), 60, "1..=62 but those of a and b");
    assert_eq!(others[58..], [node(62), node(60)]);
}

/// The next host starts on it.
#[test]
fn the_id_every_host_starts_on_is_never_handed_out() {
    // a host on another id
    let mut roster = Roster::<N>::new(node(10), Millis::new(1000));
    let mut table = IdAllocator::<N>::new(node(10));
    let a = unique_id(1);
    let bytes = allocate(a, Some(DEFAULT_HOST_NODE));
    let message = ChorusMessage::from_ww_bytes(&bytes).unwrap();
    let mut buf = [0u8; 96];
    let answer = table.handle(ms(0), &message, &mut roster, &mut buf);
    assert_eq!(given_by(node(10), answer, a), Some(node(62)));
    assert!(table.insert(a, DEFAULT_HOST_NODE), "a person may give it");
}

#[test]
fn an_id_a_person_gives_gets_into_the_table_with_the_boards_heartbeat() {
    let mut roster = roster();
    let mut table = IdAllocator::<N>::new(HOST);
    let (a, b) = (unique_id(1), unique_id(2));
    assert!(table.insert(a, node(9)));
    for refused in [node(0), HOST, node(64)] {
        assert!(!table.expect(ms(0), a, refused, &roster));
    }
    assert!(table.expect(ms(0), a, node(20), &roster));
    assert_eq!(table.node_of(a), Some(node(9)), "it may refuse");
    let taken = ask(&mut table, &mut roster, ms(0), b, Some(node(20)));
    assert_eq!(taken, Some(node(62)), "20 is a's soon");

    // refused: nothing is left of it
    table.withdraw(a);
    assert!(!table.is_given(ms(0), node(20)));
    assert_eq!(hear(&mut table, ms(1), node(20), a), None);
    assert_eq!(table.node_of(a), Some(node(9)));

    assert!(table.expect(ms(2), a, node(20), &roster));
    assert_eq!(hear(&mut table, ms(1_800), node(20), a), Some(a));
    assert_eq!(table.entries().collect::<Vec<_>>(), [(node(20), a)]);
}

/// A host on several buses gets the heartbeat that confirms a board from each of them.
#[test]
fn the_copies_of_a_heartbeat_confirm_a_board_once() {
    for copies in [2, 3] {
        let mut roster = roster();
        let mut table = IdAllocator::<N>::new(HOST);
        let (a, b) = (unique_id(1), unique_id(2));
        let id = ask(&mut table, &mut roster, ms(0), a, None).unwrap();
        let told = (0..copies).filter_map(|_| hear(&mut table, ms(100), id, a));
        assert_eq!(told.collect::<Vec<_>>(), [a]);
        assert_eq!(table.entries().collect::<Vec<_>>(), [(id, a)]);

        // it is given another one: the copies of its heartbeat from the old id take nothing back
        assert!(table.expect(ms(200), a, node(20), &roster));
        for _ in 0..copies {
            assert_eq!(hear(&mut table, ms(201), id, a), None);
        }
        assert_eq!(hear(&mut table, ms(1_200), node(20), a), Some(a));
        assert_eq!(hear(&mut table, ms(1_201), id, a), None);
        assert_eq!(table.entries().collect::<Vec<_>>(), [(node(20), a)]);
        assert_ne!(
            ask(&mut table, &mut roster, ms(1_300), b, None),
            Some(node(20))
        );
    }
}

/// With a heartbeat each 5 s a board listens for up to 7.8 s before it uses a fixed id.
#[test]
fn a_board_with_a_slow_heartbeat_has_longer_to_be_heard() {
    let period = Millis::new(5_000);
    assert_eq!(unconfirmed_for(Millis::new(1000)), UNCONFIRMED_FOR);
    assert_eq!(unconfirmed_for(period).get(), 8_762_140);
    let mut roster = Roster::<N>::new(HOST, period);
    let mut table = IdAllocator::<N>::new(HOST);
    let (a, b) = (unique_id(1), unique_id(2));
    assert!(table.expect(ms(0), a, node(20), &roster));
    assert_eq!(hear(&mut table, ms(8_762), node(20), a), Some(a));
    assert_eq!(ask(&mut table, &mut roster, ms(0), b, None), Some(node(62)));
    assert_eq!(hear(&mut table, ms(8_763), node(62), b), None, "too late");
}

/// [equal_hashes], the lower unique id first.
fn low_and_high() -> (UniqueId, UniqueId) {
    let (a, b) = equal_hashes();
    if a < b { (a, b) } else { (b, a) }
}

#[test]
fn a_conflict_moves_the_board_the_table_doesnt_have_on_that_id() {
    let mut roster = roster();
    let mut table = IdAllocator::<N>::new(HOST);
    let (low, high) = low_and_high();
    let mut buf = [0u8; 96];
    for id in [5, 7] {
        let heartbeat = heartbeat(1, low.hash(), 0);
        roster.handle(ms(0), Source::Node(node(id)), &heartbeat);
    }
    assert!(table.insert(high, node(5)));
    let moved = given(
        table.resolve(ms(0), node(5), [low, high], &mut roster, &mut buf),
        low,
    );
    assert_eq!(moved, Some(node(62)));
    assert_eq!(table.node_of(high), Some(node(5)));
    assert_eq!(table.node_of(low), None, "not heard there yet");
    assert_eq!(hear(&mut table, ms(1), node(62), low), Some(low));
    assert_eq!(table.node_of(low), Some(node(62)));

    // neither in the table: the lower unique id keeps it
    let mut table = IdAllocator::<N>::new(HOST);
    let moved = given(
        table.resolve(ms(0), node(7), [high, low], &mut roster, &mut buf),
        high,
    );
    assert_eq!(moved, Some(node(62)));
    assert_eq!(table.node_of(low), Some(node(7)));
}

#[test]
fn a_conflict_no_heartbeat_agrees_with_moves_nobody() {
    let mut roster = roster();
    let mut table = IdAllocator::<N>::new(HOST);
    let (there, forged) = (unique_id(1), unique_id(2));
    assert_ne!(there.hash(), forged.hash());
    assert!(table.insert(there, node(5)));
    let mut buf = [0u8; 96];
    let mut is_moved = |roster: &mut Roster<N>, uids| {
        let moved = table.resolve(ms(4_000), node(5), uids, roster, &mut buf);
        let is_moved = moved.is_some();
        assert_eq!(table.entries().collect::<Vec<_>>(), [(node(5), there)]);
        is_moved
    };
    let uids = [there, forged];
    assert!(!is_moved(&mut roster, uids), "nobody is heard on it");
    let from = Source::Node(node(5));
    roster.handle(ms(0), from, &heartbeat(1, there.hash(), 0));
    assert!(!is_moved(&mut roster, uids), "one hash is another");
    assert!(!is_moved(&mut roster, [forged, there]));
    while roster.poll(ms(4_000)).is_some() {}
    assert!(!is_moved(&mut roster, uids), "it is offline");
}

/// A bus in memory: the host (roster and allocator) and nodes running [NodeDiscovery], every message delivered to
/// whom its destination reaches.
struct Bus {
    now: u64,
    roster: Roster<N>,
    table: IdAllocator<N>,
    nodes: Vec<Option<NodeDiscovery<'static>>>,
    events: Vec<RosterEvent<'static>>,
}

impl Bus {
    fn new() -> Self {
        Bus {
            now: 0,
            roster: roster(),
            table: IdAllocator::new(HOST),
            nodes: Vec::new(),
            events: Vec::new(),
        }
    }

    fn plug(&mut self, uid: UniqueId, id: Option<KeptId>) -> usize {
        let seed = self.nodes.len() as u32 * 7919 + 1;
        self.nodes
            .push(Some(NodeDiscovery::new(config(uid), id, None, seed)));
        self.nodes.len() - 1
    }

    fn unplug(&mut self, index: usize) {
        self.nodes[index] = None;
    }

    fn id_of(&self, index: usize) -> Option<NodeId> {
        self.nodes[index].as_ref()?.node()
    }

    fn conflict_of(&self, index: usize) -> Option<NodeId> {
        self.nodes[index].as_ref()?.conflict()
    }

    /// A person gives the board `uid` the node id `id`.
    fn set_node_id(&mut self, uid: UniqueId, id: NodeId) {
        let mut buf = [0u8; 96];
        let seq = self.roster.next_seq();
        let set = request::set_node_id(seq, uid, id, IdOrigin::Set, &mut buf).unwrap();
        self.deliver(None, Source::Node(HOST), Destination::All, set);
    }

    /// The silent boards the roster told of.
    fn told_silent(&self) -> Vec<SilentBoard> {
        let silent = |event: &RosterEvent<'static>| match event {
            RosterEvent::Silent(board) => Some(*board),
            _ => None,
        };
        self.events.iter().filter_map(silent).collect()
    }

    fn silent(&self) -> Vec<SilentBoard> {
        self.roster
            .silent(DeviceMicros::from_raw(self.now))
            .collect()
    }

    /// Runs the bus for `millis` ms in 1 ms steps.
    fn run(&mut self, millis: u64) {
        for _ in 0..millis {
            self.now += 1000;
            let now = DeviceMicros::from_raw(self.now);
            let mut frames: Vec<(Option<usize>, Source, Destination, Vec<u8>)> = Vec::new();
            let mut buf = [0u8; 128];
            for (index, node) in self.nodes.iter_mut().enumerate() {
                let Some(node) = node else { continue };
                while let Some(t) = node.poll_transmit(now, &mut buf) {
                    frames.push((Some(index), t.source, t.destination, t.bytes.to_vec()));
                }
            }
            while let Some(event) = self.roster.poll(now) {
                self.events.push(event);
            }
            while let Some(t) = self.roster.poll_transmit(now, &mut buf) {
                frames.push((None, t.source, t.destination, t.bytes.to_vec()));
            }
            for (sender, source, destination, bytes) in frames {
                self.deliver(sender, source, destination, &bytes);
            }
        }
    }

    /// Delivers a message of node `sender` (`None`: the host) to every other.
    fn deliver(
        &mut self,
        sender: Option<usize>,
        source: Source,
        destination: Destination,
        bytes: &[u8],
    ) {
        let now = DeviceMicros::from_raw(self.now);
        let message = ChorusMessage::from_ww_bytes(bytes).unwrap();
        let to_host = match destination {
            Destination::All | Destination::Allocator => true,
            Destination::Node(id) => id == HOST,
        };
        if to_host {
            let mut buf = [0u8; 128];
            let mut answers = Vec::new();
            if let (Source::Node(from), ChorusMessage::Heartbeat(heartbeat)) = (source, &message) {
                self.table.heard(now, from, heartbeat);
            }
            match self.roster.handle(now, source, &message) {
                Some(RosterEvent::Conflict { node, unique_ids }) => {
                    self.events.push(RosterEvent::Conflict { node, unique_ids });
                    if let Some(t) =
                        self.table
                            .resolve(now, node, unique_ids, &mut self.roster, &mut buf)
                    {
                        answers.push(t.bytes.to_vec());
                    }
                }
                Some(RosterEvent::Info { .. }) => {}
                Some(event) => self.events.push(owned(event)),
                None => {}
            }
            if destination == Destination::Allocator
                && let Some(t) = self.table.handle(now, &message, &mut self.roster, &mut buf)
            {
                answers.push(t.bytes.to_vec());
            }
            for answer in answers {
                self.deliver(None, Source::Node(HOST), Destination::All, &answer);
            }
        }
        if destination == Destination::Allocator {
            return;
        }
        for (index, node) in self.nodes.iter_mut().enumerate() {
            let Some(node) = node else { continue };
            let reached = match destination {
                Destination::Node(id) => node.node() == Some(id),
                _ => true,
            };
            if reached && sender != Some(index) {
                // a node's replies and new id go out with its next poll
                let locked = || SharedTime::Locked(UnixMicros::from_raw(self.now));
                let _: Taken = node.receive(now, source, bytes, locked);
            }
        }
    }
}

fn owned(event: RosterEvent<'_>) -> RosterEvent<'static> {
    match event {
        RosterEvent::Joined(node) => RosterEvent::Joined(node),
        RosterEvent::Rebooted(node) => RosterEvent::Rebooted(node),
        RosterEvent::Offline(node) => RosterEvent::Offline(node),
        RosterEvent::Conflict { node, unique_ids } => RosterEvent::Conflict { node, unique_ids },
        RosterEvent::Silent(board) => RosterEvent::Silent(board),
        RosterEvent::Info { .. } => unreachable!("kept by the caller"),
    }
}

#[test]
fn nodes_plugged_in_without_ids_get_distinct_ids_and_leave_when_unplugged() {
    let mut bus = Bus::new();
    let boards: Vec<usize> = (1..=5)
        .map(|byte| bus.plug(unique_id(byte), None))
        .collect();
    let fixed = bus.plug(unique_id(9), Some(KeptId::set(node(62))));
    bus.run(4_000);
    let mut ids: Vec<NodeId> = boards
        .iter()
        .map(|b| bus.id_of(*b).expect("allocated"))
        .collect();
    ids.push(bus.id_of(fixed).unwrap());
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 6, "distinct: {ids:?}");
    assert_eq!(
        bus.id_of(fixed),
        Some(node(62)),
        "the static node keeps its id"
    );
    assert_eq!(bus.roster.online().count(), 6);
    assert!(bus.roster.online().all(|member| member.unique_id.is_some()));

    // hot-plug: one leaves, a new board comes, the one that left comes back to its id
    let gone = bus.id_of(boards[2]).unwrap();
    bus.unplug(boards[2]);
    bus.run(4_000);
    assert!(bus.events.contains(&RosterEvent::Offline(gone)));
    let newcomer = bus.plug(unique_id(20), None);
    bus.run(3_000);
    assert_ne!(
        bus.id_of(newcomer).unwrap(),
        gone,
        "the table keeps it for its board"
    );
    let back = bus.plug(unique_id(3), None);
    bus.run(3_000);
    assert_eq!(bus.id_of(back), Some(gone));
    assert_eq!(bus.roster.online().count(), 7);
}

/// Anybody can ask for node ids, in the name of boards that don't exist: they take no id for longer than 5 s, and none
/// of a board that is known.
#[test]
fn a_thousand_false_requests_keep_no_board_from_its_id() {
    let mut bus = Bus::new();
    let known = bus.plug(unique_id(1), None);
    bus.run(3_000);
    let known_id = bus.id_of(known).expect("allocated");
    bus.unplug(known);

    let known = bus.plug(unique_id(1), None);
    let new = bus.plug(unique_id(2), None);
    for i in 0..1_000_u32 {
        let mut uid = [0xff; 16];
        uid[..4].copy_from_slice(&i.to_le_bytes());
        let request = allocate(UniqueId(uid), None);
        let from = Source::Anonymous(PseudoId(i));
        bus.deliver(None, from, Destination::Allocator, &request);
        bus.run(4);
    }
    assert_eq!(bus.id_of(known), Some(known_id), "in the flood");
    bus.run(8_000);
    let new_id = bus.id_of(new).expect("after the flood");
    let mut table: Vec<_> = bus.table.entries().map(|(_, uid)| uid).collect();
    table.sort();
    assert_eq!(table, [unique_id(1), unique_id(2)], "real boards only");
    assert_eq!(bus.table.node_of(unique_id(2)), Some(new_id));
}

/// Two unique ids with one hash: the case heartbeats can't tell.
fn equal_hashes() -> (UniqueId, UniqueId) {
    let mut seen = std::collections::HashMap::new();
    for i in 0u32.. {
        let mut bytes = [0u8; 16];
        bytes[..4].copy_from_slice(&i.to_le_bytes());
        let uid = UniqueId(bytes);
        if let Some(other) = seen.insert(uid.hash(), uid) {
            return (other, uid);
        }
    }
    unreachable!()
}

#[test]
fn two_boards_on_one_allocated_id_end_up_on_two() {
    // other hashes: the nodes settle it themselves, the lower hash keeps the id
    let mut bus = Bus::new();
    let (a, b) = (unique_id(1), unique_id(2));
    let (ia, ib) = (
        bus.plug(a, Some(KeptId::allocated(node(5)))),
        bus.plug(b, Some(KeptId::allocated(node(5)))),
    );
    bus.run(5_000);
    let (low, high) = if a.hash() < b.hash() {
        (ia, ib)
    } else {
        (ib, ia)
    };
    assert_eq!(bus.id_of(low), Some(node(5)));
    let moved = bus.id_of(high).expect("allocated");
    assert_ne!(moved, node(5));
    assert_eq!(bus.roster.online().count(), 2);

    // equal hashes: the host's info read gets two answers, the allocator moves one
    let mut bus = Bus::new();
    let (a, b) = equal_hashes();
    let (ia, ib) = (
        bus.plug(a, Some(KeptId::allocated(node(5)))),
        bus.plug(b, Some(KeptId::allocated(node(5)))),
    );
    bus.run(5_000);
    assert!(
        bus.events
            .iter()
            .any(|event| matches!(event, RosterEvent::Conflict { node: at, .. } if *at == node(5))),
        "{:?}",
        bus.events
    );
    let (ida, idb) = (bus.id_of(ia).unwrap(), bus.id_of(ib).unwrap());
    assert_ne!(ida, idb);
    assert!(ida == node(5) || idb == node(5));
    assert_eq!(bus.roster.online().count(), 2);
}

const FIXED: Option<KeptId> = Some(KeptId::set(NodeId(UNib32(5))));
const ALLOCATED: Option<KeptId> = Some(KeptId::allocated(NodeId(UNib32(5))));

/// Two unique ids, the one with the lower hash first.
fn by_hash() -> (UniqueId, UniqueId) {
    let (a, b) = (unique_id(1), unique_id(2));
    if a.hash() < b.hash() { (a, b) } else { (b, a) }
}

#[test]
fn a_board_plugged_in_on_a_fixed_id_in_use_is_silent_until_a_person_moves_it() {
    let (low, high) = by_hash();
    // also when the newcomer has the lower hash, or the same
    for (there, new) in [(low, high), (high, low), equal_hashes()] {
        let mut bus = Bus::new();
        let holder = bus.plug(there, FIXED);
        bus.run(3_000);
        assert_eq!(bus.id_of(holder), Some(node(5)));
        let newcomer = bus.plug(new, FIXED);
        bus.run(10_000);
        assert_eq!(bus.id_of(holder), Some(node(5)));
        assert_eq!(bus.id_of(newcomer), None);
        assert_eq!(bus.conflict_of(newcomer), Some(node(5)));
        let silent = SilentBoard {
            unique_id: new,
            node: node(5),
            holder: Some(there),
        };
        assert_eq!(bus.told_silent(), [silent], "told once");
        assert_eq!(bus.silent(), [silent]);
        assert_eq!(bus.roster.get(node(5)).unwrap().unique_id, Some(there));

        bus.set_node_id(new, node(6));
        // sooner than its last report runs out
        bus.run(3_000);
        assert_eq!(bus.id_of(holder), Some(node(5)));
        assert_eq!(bus.id_of(newcomer), Some(node(6)));
        assert_eq!(bus.conflict_of(newcomer), None);
        assert_eq!(bus.roster.online().count(), 2);
        assert!(bus.silent().is_empty());
    }
}

#[test]
fn a_person_can_move_the_other_board_and_give_the_silent_one_its_id_back() {
    let (low, high) = by_hash();
    let mut bus = Bus::new();
    let holder = bus.plug(low, FIXED);
    bus.run(3_000);
    let newcomer = bus.plug(high, FIXED);
    bus.run(3_000);
    bus.set_node_id(low, node(6));
    bus.run(3_000);
    assert_eq!(bus.conflict_of(newcomer), Some(node(5)), "until it is told");
    bus.set_node_id(high, node(5));
    bus.run(3_000);
    assert_eq!(bus.id_of(holder), Some(node(6)));
    assert_eq!(bus.id_of(newcomer), Some(node(5)));
}

#[test]
fn an_id_set_to_one_in_use_leaves_the_board_silent() {
    let (low, high) = by_hash();
    let mut bus = Bus::new();
    let holder = bus.plug(high, FIXED);
    let moved = bus.plug(low, Some(KeptId::set(node(8))));
    bus.run(3_000);
    bus.set_node_id(low, node(5));
    bus.run(3_000);
    assert_eq!(bus.id_of(holder), Some(node(5)));
    assert_eq!(bus.conflict_of(moved), Some(node(5)));
    assert_eq!(bus.told_silent().len(), 1);
}

#[test]
fn of_two_boards_with_a_fixed_id_that_start_together_the_lower_hash_gets_it() {
    let (low, high) = by_hash();
    for swap in [false, true] {
        let mut bus = Bus::new();
        let (first, second) = if swap { (high, low) } else { (low, high) };
        let boards = [bus.plug(first, FIXED), bus.plug(second, FIXED)];
        bus.run(5_000);
        let [first, second] = boards;
        let (keeps, silent) = if swap {
            (second, first)
        } else {
            (first, second)
        };
        assert_eq!(bus.id_of(keeps), Some(node(5)));
        assert_eq!(bus.conflict_of(silent), Some(node(5)));
        assert_eq!(bus.told_silent()[0].unique_id, high);
    }
}

#[test]
fn a_fixed_id_stays_and_the_allocated_one_moves() {
    let (low, high) = by_hash();
    for (fixed, allocated) in [(low, high), (high, low), equal_hashes()] {
        for fixed_first in [false, true] {
            let mut bus = Bus::new();
            let (first, second) = if fixed_first {
                ((fixed, FIXED), (allocated, ALLOCATED))
            } else {
                ((allocated, ALLOCATED), (fixed, FIXED))
            };
            let first = bus.plug(first.0, first.1);
            bus.run(3_000);
            let second = bus.plug(second.0, second.1);
            bus.run(6_000);
            let (stays, moves) = if fixed_first {
                (first, second)
            } else {
                (second, first)
            };
            assert_eq!(bus.id_of(stays), Some(node(5)));
            let moved = bus.id_of(moves).expect("allocated");
            assert_ne!(moved, node(5));
            assert!(bus.told_silent().is_empty());
            assert_eq!(bus.roster.online().count(), 2);
        }
    }
}

#[test]
fn equal_hashes_on_a_fixed_id_started_together_are_told_and_a_person_resolves_them() {
    let mut bus = Bus::new();
    let (a, b) = equal_hashes();
    let (ia, ib) = (bus.plug(a, FIXED), bus.plug(b, FIXED));
    bus.run(5_000);
    let told = |event: &RosterEvent<'_>| matches!(event, RosterEvent::Conflict { node: at, .. } if *at == node(5));
    assert!(bus.events.iter().any(told), "{:?}", bus.events);
    // the allocator leaves both
    assert_eq!(bus.id_of(ia), Some(node(5)));
    assert_eq!(bus.id_of(ib), Some(node(5)));

    bus.set_node_id(b, node(6));
    bus.run(3_000);
    assert_eq!(bus.id_of(ia), Some(node(5)));
    assert_eq!(bus.id_of(ib), Some(node(6)));
}

#[test]
fn a_silent_board_is_told_again_after_it_was_gone_and_a_full_table_loses_none() {
    let mut roster = roster();
    let anonymous = Source::Anonymous(PseudoId(3));
    let report = |roster: &mut Roster<N>, at: u64, byte: u8| {
        let mut args_buf = [0u8; 32];
        let args = IdConflictArgs {
            unique_id: unique_id(byte),
            node: node(5),
        };
        let args = args.to_ww_bytes(&mut args_buf).unwrap();
        let call = ChorusMessage::Call {
            seq: UNib32(0),
            target: ChorusTarget::Item {
                trait_gid: ww_chorus::discovery::ALLOCATOR_GID,
                item: ResourceIndex::new(UNib32(allocator::ID_CONFLICT)),
            },
            args: wire_weaver::shrink_wrap::tail_bytes::TailBytes(args),
        };
        roster.handle(ms(at), anonymous, &call).is_some()
    };
    assert!(report(&mut roster, 0, 1));
    assert!(!report(&mut roster, 2_000, 1));
    assert_eq!(roster.silent(ms(8_000)).count(), 1);
    assert_eq!(roster.silent(ms(8_201)).count(), 0);
    assert!(report(&mut roster, 8_201, 1));

    for byte in 2..=10 {
        assert!(report(&mut roster, 9_000, byte), "board {byte}");
    }
    assert_eq!(roster.silent(ms(9_000)).count(), 8);
}

#[test]
fn a_roster_told_to_reads_the_infos_it_lacks() {
    let mut roster = roster().listen_only();
    let (known, unknown) = (unique_id(1), unique_id(2));
    for (at, board) in [(5, known), (6, unknown)] {
        let heard = heartbeat(1, board.hash(), 0xabcd);
        roster.handle(ms(0), Source::Node(node(at)), &heard);
    }
    assert!(reads(&mut roster, ms(1)).is_empty());
    assert!(!roster.told(node(5), unknown), "node 5 is another board");
    assert!(!roster.told(node(7), known), "never heard");
    assert!(roster.told(node(5), known));
    assert_eq!(roster.get(node(5)).unwrap().unique_id, Some(known));
    roster.set_reads_info(true);
    let asked: Vec<_> = reads(&mut roster, ms(2))
        .iter()
        .map(|read| read.0)
        .collect();
    assert_eq!(asked, [Destination::Node(node(6))]);
}

#[test]
fn a_roster_takes_the_request_ids_it_is_given() {
    let mut roster = roster();
    roster.set_seqs(0x4000..0x4003, 7);
    let seqs: Vec<_> = (0..4).map(|_| roster.next_seq().0).collect();
    assert_eq!(seqs, [0x4001, 0x4002, 0x4000, 0x4001]);
}
