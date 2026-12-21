//! A node's side of discovery, driven by hand: heartbeats, plug-and-play, configuration by unique id, roll calls
//! and conflicts.

use wire_weaver::shrink_wrap::{UNib32, prelude::*, tail_bytes::TailBytes};
use ww_chorus::discovery::{
    ALLOCATOR_GID, BUS_NODE_GID, Destination, Event, NodeConfig, NodeDiscovery, PseudoId, Source,
};
use ww_chorus::ww_chorus_api::args::{
    AllocateArgs, SetBitRateArgs, SetNodeIdArgs, SwitchBitRateArgs, allocator, bus_node,
};
use ww_chorus::ww_chorus_api::{
    BitRate, BusBitRates, GroupId, Heartbeat, Membership, Mode, NodeId, NodeInfoOwned, Rank,
    UidHash, UniqueId,
};
use ww_chorus::{ChorusError, ChorusMessage, ChorusTarget};
use ww_client_server::{ErrorKind, ResourceIndex};
use ww_si::Millis;
use ww_si::origins::DeviceMicros;
use ww_version::{Version, WireVersion};

pub(crate) const API_HASH: [u8; 4] = [0xcd, 0xab, 0x12, 0x34];
const GROUPS: [Membership; 1] = [Membership {
    group: GroupId(2),
    rank: Rank::new(1),
}];
pub(crate) const HOST: NodeId = NodeId(UNib32(0x3f));

pub(crate) fn unique_id(byte: u8) -> UniqueId {
    UniqueId([byte; 16])
}

pub(crate) fn config(unique_id: UniqueId) -> NodeConfig<'static> {
    NodeConfig {
        unique_id,
        api_hash: &API_HASH,
        bus_wire: WireVersion::new(1, 0),
        firmware: Version::new(0, 3, 1),
        groups: &GROUPS,
        max_node_id: NodeId(UNib32(63)),
        heartbeat_period: Millis::new(1000),
    }
}

pub(crate) fn node(id: u32) -> NodeId {
    NodeId(UNib32(id))
}

pub(crate) fn ms(ms: u64) -> DeviceMicros<u64> {
    DeviceMicros::from_raw(ms * 1000)
}

/// What the node sends at `now`, decoded: source, destination, message bytes.
fn sent(
    d: &mut NodeDiscovery<'_>,
    now: DeviceMicros<u64>,
) -> Option<(Source, Destination, Vec<u8>)> {
    let mut buf = [0u8; 128];
    d.poll_transmit(now, &mut buf)
        .map(|t| (t.source, t.destination, t.bytes.to_vec()))
}

fn all_sent(
    d: &mut NodeDiscovery<'_>,
    now: DeviceMicros<u64>,
) -> Vec<(Source, Destination, Vec<u8>)> {
    core::iter::from_fn(|| sent(d, now)).collect()
}

fn heartbeat_of(bytes: &[u8]) -> Heartbeat {
    match ChorusMessage::from_ww_bytes(bytes).unwrap() {
        ChorusMessage::Heartbeat(heartbeat) => heartbeat,
        other => panic!("not a heartbeat: {other:?}"),
    }
}

fn bus_node_call(seq: u32, item: u32, args: &[u8]) -> Vec<u8> {
    let mut buf = [0u8; 64];
    ChorusMessage::Call {
        seq: UNib32(seq),
        target: ChorusTarget::Item {
            trait_gid: BUS_NODE_GID,
            item: ResourceIndex::new(UNib32(item)),
        },
        args: TailBytes(args),
    }
    .to_ww_bytes(&mut buf)
    .unwrap()
    .to_vec()
}

fn set_node_id(seq: u32, unique_id: UniqueId, id: NodeId) -> Vec<u8> {
    let mut buf = [0u8; 32];
    let args = SetNodeIdArgs {
        unique_id,
        node: id,
    }
    .to_ww_bytes(&mut buf)
    .unwrap()
    .to_vec();
    bus_node_call(seq, bus_node::SET_NODE_ID, &args)
}

fn handle(
    d: &mut NodeDiscovery<'_>,
    now: DeviceMicros<u64>,
    source: Source,
    bytes: &[u8],
) -> Option<Event> {
    let message = ChorusMessage::from_ww_bytes(bytes).unwrap();
    d.handle(now, source, &message)
}

pub(crate) fn rates() -> BusBitRates {
    BusBitRates {
        nominal: BitRate::new(1_000_000),
        data: Some(BitRate::new(5_000_000)),
    }
}

#[test]
fn a_node_with_an_id_sends_a_heartbeat_each_period() {
    let uid = unique_id(1);
    let mut d = NodeDiscovery::new(config(uid), Some(node(5)), None, 7);
    let (source, destination, bytes) = sent(&mut d, ms(3_500)).unwrap();
    assert_eq!(source, Source::Node(node(5)));
    assert_eq!(destination, Destination::All);
    assert!(bytes.len() <= 8, "one classic frame: {} B", bytes.len());
    let heartbeat = heartbeat_of(&bytes);
    assert_eq!(heartbeat.uptime.get().value(), 3);
    assert_eq!(heartbeat.mode, Mode::Operational);
    assert_eq!(heartbeat.uid_hash, uid.hash());
    assert_eq!(heartbeat.api_hash.0, 0xabcd);

    assert_eq!(d.poll_at(), ms(4_500));
    assert_eq!(sent(&mut d, ms(4_499)), None);
    let (_, _, bytes) = sent(&mut d, ms(4_500)).unwrap();
    assert_eq!(heartbeat_of(&bytes).uptime.get().value(), 4);
}

#[test]
fn a_node_without_an_id_asks_the_allocator_until_it_answers() {
    let uid = unique_id(2);
    let mut d = NodeDiscovery::new(config(uid), None, Some(node(9)), 7);
    assert_eq!(sent(&mut d, ms(0)), None, "a random wait first");
    let first = d.poll_at();
    assert!(first <= ms(255), "{first:?}");
    let (source, destination, bytes) = sent(&mut d, first).unwrap();
    let Source::Anonymous(pseudo) = source else {
        panic!("{source:?}");
    };
    assert_eq!(destination, Destination::Allocator);
    let ChorusMessage::Call { seq, target, args } = ChorusMessage::from_ww_bytes(&bytes).unwrap()
    else {
        panic!("not a call");
    };
    assert_eq!(seq, UNib32(0));
    let ChorusTarget::Item { trait_gid, item } = target else {
        panic!("{target:?}");
    };
    assert_eq!(trait_gid, ALLOCATOR_GID);
    assert_eq!(item.get().0, allocator::ALLOCATE);
    assert_eq!(
        AllocateArgs::from_ww_bytes(args.0).unwrap(),
        AllocateArgs {
            unique_id: uid,
            preferred: Some(node(9)),
        }
    );

    // no answer: again after 1 to 2.05 s, from the same pseudo-id
    let again = d.poll_at();
    let wait = again.raw() - first.raw();
    assert!((1_000_000..2_048_576).contains(&wait), "{wait} µs");
    let (source, ..) = sent(&mut d, again).unwrap();
    assert_eq!(source, Source::Anonymous(pseudo));

    // the allocator's answer to All, for another node first
    let now = ms(2_000);
    let other = set_node_id(0, unique_id(3), node(10));
    assert_eq!(handle(&mut d, now, Source::Node(HOST), &other), None);
    assert_eq!(d.node(), None);
    let ours = set_node_id(0, uid, node(9));
    assert_eq!(
        handle(&mut d, now, Source::Node(HOST), &ours),
        Some(Event::NodeId(Some(node(9))))
    );
    let sent_now = all_sent(&mut d, now);
    assert_eq!(sent_now.len(), 1, "a heartbeat at once, no reply to seq 0");
    let (source, destination, bytes) = &sent_now[0];
    assert_eq!(
        (*source, *destination),
        (Source::Node(node(9)), Destination::All)
    );
    assert_eq!(heartbeat_of(bytes).mode, Mode::Operational);
}

#[test]
fn pseudo_ids_differ_between_boards() {
    let a = NodeDiscovery::new(config(unique_id(4)), None, None, 0);
    let b = NodeDiscovery::new(config(unique_id(5)), None, None, 0);
    let (Source::Anonymous(PseudoId(a)), Source::Anonymous(PseudoId(b))) = (a.source(), b.source())
    else {
        panic!("anonymous");
    };
    assert_ne!(a & 0x1f, b & 0x1f, "the bits CAN keeps");
}

#[test]
fn a_host_re_addresses_a_node_by_its_unique_id() {
    let uid = unique_id(6);
    let mut d = NodeDiscovery::new(config(uid), Some(node(5)), None, 7);
    all_sent(&mut d, ms(0));
    let event = handle(
        &mut d,
        ms(10),
        Source::Node(HOST),
        &set_node_id(3, uid, node(12)),
    );
    assert_eq!(event, Some(Event::NodeId(Some(node(12)))));
    let replies = all_sent(&mut d, ms(10));
    let (source, destination, bytes) = &replies[0];
    assert_eq!(*source, Source::Node(node(12)));
    assert_eq!(*destination, Destination::Node(HOST));
    let ChorusMessage::Value { seq, data } = ChorusMessage::from_ww_bytes(bytes).unwrap() else {
        panic!("not a value");
    };
    assert_eq!((seq, data.0), (UNib32(3), &[][..]));

    // the same id again changes nothing, out of range is refused
    assert_eq!(
        handle(
            &mut d,
            ms(20),
            Source::Node(HOST),
            &set_node_id(0, uid, node(12))
        ),
        None
    );
    assert_eq!(
        handle(
            &mut d,
            ms(20),
            Source::Node(HOST),
            &set_node_id(4, uid, node(64))
        ),
        None
    );
    assert_eq!(d.node(), Some(node(12)));
    let replies = all_sent(&mut d, ms(20));
    let refused = replies
        .iter()
        .map(|(.., bytes)| ChorusMessage::from_ww_bytes(bytes).unwrap())
        .find_map(|message| match message {
            ChorusMessage::Refused {
                seq,
                error: ChorusError::Request(error),
            } => Some((seq, format!("{:?}", error.kind()))),
            _ => None,
        });
    let expected = format!("{:?}", ErrorKind::UserStr("node id out of range"));
    assert_eq!(refused, Some((UNib32(4), expected)));
}

#[test]
fn bit_rates_by_unique_id_and_for_the_whole_bus() {
    let uid = unique_id(7);
    let mut d = NodeDiscovery::new(config(uid), Some(node(5)), None, 7);
    let mut buf = [0u8; 32];
    let set = SetBitRateArgs {
        unique_id: uid,
        rates: rates(),
    }
    .to_ww_bytes(&mut buf)
    .unwrap()
    .to_vec();
    let call = bus_node_call(0, bus_node::SET_BIT_RATE, &set);
    assert_eq!(
        handle(&mut d, ms(0), Source::Node(HOST), &call),
        Some(Event::SetBitRate(rates()))
    );
    let other = SetBitRateArgs {
        unique_id: unique_id(8),
        rates: rates(),
    }
    .to_ww_bytes(&mut buf)
    .unwrap()
    .to_vec();
    let call = bus_node_call(0, bus_node::SET_BIT_RATE, &other);
    assert_eq!(handle(&mut d, ms(0), Source::Node(HOST), &call), None);

    let switch = SwitchBitRateArgs { rates: rates() }
        .to_ww_bytes(&mut buf)
        .unwrap()
        .to_vec();
    let call = bus_node_call(0, bus_node::SWITCH_BIT_RATE, &switch);
    assert_eq!(
        handle(&mut d, ms(0), Source::Node(HOST), &call),
        Some(Event::SwitchBitRate(rates()))
    );
}

#[test]
fn a_roll_call_gets_the_node_info() {
    let uid = unique_id(9);
    let mut d = NodeDiscovery::new(config(uid), Some(node(5)), None, 7);
    all_sent(&mut d, ms(0));
    let mut buf = [0u8; 16];
    let read = ChorusMessage::Read {
        seq: UNib32(21),
        target: ChorusTarget::Item {
            trait_gid: BUS_NODE_GID,
            item: ResourceIndex::new(UNib32(bus_node::INFO)),
        },
    }
    .to_ww_bytes(&mut buf)
    .unwrap()
    .to_vec();
    assert_eq!(handle(&mut d, ms(5), Source::Node(HOST), &read), None);
    // a random wait first, up to 65 ms
    let at = d.poll_at();
    assert!(
        at > ms(5) && at <= DeviceMicros::from_raw(5_000 + 0xffff),
        "{at:?}"
    );
    assert!(all_sent(&mut d, DeviceMicros::from_raw(at.raw() - 1)).is_empty());
    let replies = all_sent(&mut d, at);
    assert_eq!(replies.len(), 1);
    let (_, destination, bytes) = &replies[0];
    assert_eq!(*destination, Destination::Node(HOST));
    let ChorusMessage::Value { seq, data } = ChorusMessage::from_ww_bytes(bytes).unwrap() else {
        panic!("not a value");
    };
    assert_eq!(seq, UNib32(21));
    let info = NodeInfoOwned::from_ww_bytes_owned(data.0).unwrap();
    assert_eq!(info.unique_id, uid);
    assert_eq!(info.api_hash.hash, API_HASH);
    assert_eq!(info.groups, GROUPS);

    // a node without an id doesn't answer
    let mut anonymous = NodeDiscovery::new(config(unique_id(10)), None, None, 7);
    handle(&mut anonymous, ms(5), Source::Node(HOST), &read);
    assert!(
        all_sent(&mut anonymous, ms(5))
            .iter()
            .all(|(_, destination, _)| *destination == Destination::Allocator)
    );
}

pub(crate) fn heartbeat_from(uid_hash: UidHash) -> Vec<u8> {
    let mut buf = [0u8; 8];
    ChorusMessage::Heartbeat(Heartbeat {
        uptime: ww_chorus::ww_chorus_api::Uptime::new(
            wire_weaver::shrink_wrap::un::U24::new(100).unwrap(),
        ),
        health: ww_chorus::ww_chorus_api::Health::Nominal,
        mode: Mode::Operational,
        uid_hash,
        api_hash: ww_chorus::ww_chorus_api::ApiHashBits(0),
    })
    .to_ww_bytes(&mut buf)
    .unwrap()
    .to_vec()
}

#[test]
fn the_lower_uid_hash_keeps_the_id() {
    let (a, b) = (unique_id(11), unique_id(12));
    let (low, high) = if a.hash() < b.hash() { (a, b) } else { (b, a) };
    let mut keeper = NodeDiscovery::new(config(low), Some(node(5)), None, 7);
    let mut loser = NodeDiscovery::new(config(high), Some(node(5)), Some(node(5)), 7);
    all_sent(&mut keeper, ms(0));
    all_sent(&mut loser, ms(0));

    let now = ms(300);
    assert_eq!(
        handle(
            &mut keeper,
            now,
            Source::Node(node(5)),
            &heartbeat_from(high.hash())
        ),
        None
    );
    assert_eq!(keeper.node(), Some(node(5)));
    let (source, _, bytes) = sent(&mut keeper, now).expect("a heartbeat at once");
    assert_eq!(source, Source::Node(node(5)));
    assert_eq!(heartbeat_of(&bytes).uid_hash, low.hash());

    assert_eq!(
        handle(&mut loser, now, Source::Node(node(5)), &bytes),
        Some(Event::NodeId(None))
    );
    assert_eq!(loser.node(), None);
    assert!(matches!(loser.source(), Source::Anonymous(_)));
    let retry = loser.poll_at();
    let (source, destination, bytes) = sent(&mut loser, retry).unwrap();
    assert!(matches!(source, Source::Anonymous(_)));
    assert_eq!(destination, Destination::Allocator);
    let ChorusMessage::Call { args, .. } = ChorusMessage::from_ww_bytes(&bytes).unwrap() else {
        panic!("not a call");
    };
    assert_eq!(
        AllocateArgs::from_ww_bytes(args.0).unwrap().preferred,
        None,
        "the lost id is not asked for again"
    );
}

#[test]
fn heartbeats_of_other_ids_and_equal_hashes_change_nothing() {
    let uid = unique_id(13);
    let mut d = NodeDiscovery::new(config(uid), Some(node(5)), None, 7);
    all_sent(&mut d, ms(0));
    let next = d.poll_at();
    let other = heartbeat_from(UidHash(0));
    assert_eq!(handle(&mut d, ms(1), Source::Node(node(6)), &other), None);
    let same = heartbeat_from(uid.hash());
    assert_eq!(handle(&mut d, ms(1), Source::Node(node(5)), &same), None);
    assert_eq!(d.poll_at(), next);
    assert_eq!(d.node(), Some(node(5)));
}

#[test]
fn uptime_counts_whole_seconds_since_boot() {
    let mut d = NodeDiscovery::new(config(unique_id(14)), Some(node(5)), None, 7);
    let five_hours = 5 * 3_600_000;
    let (_, _, bytes) = sent(&mut d, ms(five_hours + 999)).unwrap();
    assert_eq!(heartbeat_of(&bytes).uptime.get().value(), 18_000);
    let next = d.poll_at();
    let (_, _, bytes) = sent(&mut d, next).unwrap();
    assert_eq!(heartbeat_of(&bytes).uptime.get().value(), 18_001);
}
