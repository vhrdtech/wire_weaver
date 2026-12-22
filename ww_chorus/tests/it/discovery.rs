//! A node's side of discovery, driven by hand: heartbeats, plug-and-play, configuration by unique id, roll calls
//! and conflicts.

use wire_weaver::shrink_wrap::{UNib32, prelude::*, tail_bytes::TailBytes};
use ww_chorus::discovery::{
    ALLOCATOR_GID, BUS_NODE_GID, Destination, Event, NodeConfig, NodeDiscovery, PseudoId, Source,
    Taken, request,
};
use ww_chorus::ww_chorus_api::args::{
    AllocateArgs, SetBitRateArgs, SetNodeIdArgs, SwitchBitRateArgs, allocator, bus_node,
};
use ww_chorus::ww_chorus_api::{
    BitRate, BusBitRates, GroupId, Heartbeat, Membership, Mode, NodeId, NodeInfoOwned, Rank,
    SwitchStep, UidHash, UniqueId,
};
use ww_chorus::{ChorusError, ChorusMessage, ChorusTarget};
use ww_client_server::held::SharedTime;
use ww_client_server::{Error, ErrorKind, ResourceIndex, err_seq};
use ww_si::Millis;
use ww_si::origins::{DeviceMicros, UnixMicros};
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
        can_run_at: |rates| rates.nominal.get() <= 1_000_000,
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

/// What discovery makes of `bytes`, which are its own.
fn handle(
    d: &mut NodeDiscovery<'_>,
    now: DeviceMicros<u64>,
    source: Source,
    bytes: &[u8],
) -> Option<Event> {
    match d.receive(now, source, bytes, || SharedTime::Free) {
        Taken::Mine(event) => event,
        Taken::NotMine => panic!("not discovery's: {bytes:02x?}"),
    }
}

/// The value or the error a node replied with.
fn reply_of(bytes: &[u8]) -> (UNib32, Result<Vec<u8>, String>) {
    match ChorusMessage::from_ww_bytes(bytes).unwrap() {
        ChorusMessage::Value { seq, data } => (seq, Ok(data.0.to_vec())),
        ChorusMessage::Refused { seq, error } => (seq, Err(format!("{error:?}"))),
        other => panic!("not a reply: {other:?}"),
    }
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

    // the whole bus only at a shared time
    all_sent(&mut d, ms(0));
    let switch = SwitchBitRateArgs { rates: rates() }
        .to_ww_bytes(&mut buf)
        .unwrap()
        .to_vec();
    let call = bus_node_call(2, bus_node::SWITCH_BIT_RATE, &switch);
    assert_eq!(handle(&mut d, ms(0), Source::Node(HOST), &call), None);
    let (_, _, bytes) = sent(&mut d, ms(0)).unwrap();
    assert_eq!(reply_of(&bytes), (UNib32(2), Err("NotTimed".into())));
}

/// Bit rates the node's controller can't run at ([config]).
fn too_fast() -> BusBitRates {
    BusBitRates {
        nominal: BitRate::new(2_000_000),
        ..rates()
    }
}

#[test]
fn refuses_bit_rates_its_controller_cannot_run_at() {
    let uid = unique_id(7);
    let mut d = NodeDiscovery::new(config(uid), Some(node(5)), None, 7);
    all_sent(&mut d, ms(0));
    let host = Source::Node(HOST);
    let refused = |d: &mut NodeDiscovery<'_>| {
        let (_, _, bytes) = sent(d, ms(0)).unwrap();
        match ChorusMessage::from_ww_bytes(&bytes).unwrap() {
            ChorusMessage::Refused {
                seq,
                error: ChorusError::Request(error),
            } => (seq, format!("{:?}", error.kind())),
            other => panic!("not refused: {other:?}"),
        }
    };
    let why = format!("{:?}", ErrorKind::UserStr("bit rate not supported"));

    let mut buf = [0u8; 96];
    let set = SetBitRateArgs {
        unique_id: uid,
        rates: too_fast(),
    }
    .to_ww_bytes(&mut buf)
    .unwrap()
    .to_vec();
    let call = bus_node_call(3, bus_node::SET_BIT_RATE, &set);
    assert_eq!(handle(&mut d, ms(0), host, &call), None);
    assert_eq!(refused(&mut d), (UNib32(3), why.clone()));

    let locked = SharedTime::Locked(UnixMicros::from_raw(9_000_000));
    let t = UnixMicros::from_raw(10_000_000);
    let at = request::switch_bit_rate_at(UNib32(4), t, too_fast(), &mut buf).unwrap();
    d.receive(ms(0), host, at, || locked);
    assert_eq!(refused(&mut d), (UNib32(4), why));
    assert_eq!(
        d.due(ms(0), SharedTime::Locked(t)),
        None,
        "nothing is staged"
    );
}

/// The node's answer to a step of the switch at `t`, and what it tells the firmware.
fn switch_step(
    d: &mut NodeDiscovery<'_>,
    now: DeviceMicros<u64>,
    t: UnixMicros<u64>,
    step: SwitchStep,
) -> (Result<Vec<u8>, String>, Option<Event>) {
    let mut buf = [0u8; 96];
    let step = request::switch_step(UNib32(9), t, step, &mut buf)
        .unwrap()
        .to_vec();
    let event = handle(d, now, Source::Node(HOST), &step);
    let (_, _, bytes) = sent(d, now).unwrap();
    let (seq, answer) = reply_of(&bytes);
    assert_eq!(seq, UNib32(9));
    (answer, event)
}

#[test]
fn a_bus_wide_switch_waits_for_its_commit_its_shared_time_and_its_keep() {
    let mut d = NodeDiscovery::new(config(unique_id(15)), Some(node(5)), None, 7);
    all_sent(&mut d, ms(0));
    let t = UnixMicros::from_raw(10_000_000);
    let mut buf = [0u8; 96];
    let at = request::switch_bit_rate_at(UNib32(4), t, rates(), &mut buf)
        .unwrap()
        .to_vec();
    let host = Source::Node(HOST);
    let before = SharedTime::Locked(UnixMicros::from_raw(9_000_000));
    let after = SharedTime::Holdover(t);
    let done = || Ok(vec![]);
    let refusal = |why| {
        let error = Error::new(err_seq::USER_ERROR, ErrorKind::UserStr(why));
        Err(format!("{:?}", ChorusError::Request(error)))
    };
    let no_such = refusal("no such bit-rate switch");
    let runs = refusal("another bit-rate switch runs");

    // refused without a locked shared clock
    let taken = d.receive(ms(1), host, &at, || SharedTime::Free);
    assert_eq!(taken, Taken::Mine(None));
    let (_, _, bytes) = sent(&mut d, ms(1)).unwrap();
    assert_eq!(reply_of(&bytes), (UNib32(4), Err("ClockNotLocked".into())));
    assert_eq!(d.sleep(ms(1), before), None);
    let refused = switch_step(&mut d, ms(1), t, SwitchStep::Commit);
    assert_eq!(refused, (no_such.clone(), None));

    let commit = |d: &mut NodeDiscovery<'_>| {
        let committed = switch_step(d, ms(3), t, SwitchStep::Commit);
        assert_eq!(committed, (done(), None));
    };
    let stage = |d: &mut NodeDiscovery<'_>, answer: Result<Vec<u8>, String>| {
        assert_eq!(d.receive(ms(2), host, &at, || before), Taken::Mine(None));
        let (_, _, bytes) = sent(d, ms(2)).unwrap();
        assert_eq!(reply_of(&bytes), (UNib32(4), answer));
    };

    // staged and not committed: forgotten at `t`
    stage(&mut d, done());
    let left = d.sleep(ms(2), before).unwrap().get();
    assert!((998_000..=1_000_000).contains(&left), "{left} µs");
    assert_eq!(d.due(ms(2), before), None);
    assert_eq!(d.due(ms(3), after), None);
    assert_eq!(d.sleep(ms(3), after), None);

    // committed: on trial at `t`, kept once told
    stage(&mut d, done());
    let other = UnixMicros::from_raw(11_000_000);
    let refused = switch_step(&mut d, ms(3), other, SwitchStep::Commit);
    assert_eq!(refused, (no_such.clone(), None), "another switch");
    commit(&mut d);
    stage(&mut d, runs.clone());
    let early = switch_step(&mut d, ms(3), t, SwitchStep::Keep);
    assert_eq!(early, (no_such.clone(), None));
    assert_eq!(d.due(ms(4), before), None);
    assert_eq!(d.due(ms(5), after), Some(Event::TryBitRate(rates())));
    assert_eq!(d.due(ms(5), after), None);
    assert_eq!(d.sleep(ms(5), after).unwrap().get(), 4_000_000);
    stage(&mut d, runs);
    let there = switch_step(&mut d, ms(6), t, SwitchStep::Commit);
    assert_eq!(there, (done(), None));
    let kept = switch_step(&mut d, ms(7), t, SwitchStep::Keep);
    assert_eq!(kept, (done(), Some(Event::SetBitRate(rates()))));
    let again = switch_step(&mut d, ms(8), t, SwitchStep::Keep);
    assert_eq!(again, (done(), None), "its answer was lost");
    let late = switch_step(&mut d, ms(8), t, SwitchStep::CallOff);
    assert_eq!(late, (no_such, None));
    assert_eq!(d.due(ms(9_000), after), None);

    // no keep: back after the trial, on the node's own clock
    stage(&mut d, done());
    commit(&mut d);
    assert_eq!(d.due(ms(5), after), Some(Event::TryBitRate(rates())));
    assert_eq!(d.due(ms(4_004), SharedTime::Free), None);
    let back = d.due(ms(4_005), SharedTime::Free);
    assert_eq!(back, Some(Event::ReturnBitRate));
    assert_eq!(d.sleep(ms(4_005), after), None);

    // called off, before the switch and after it
    for (now, event) in [(before, None), (after, Some(Event::ReturnBitRate))] {
        stage(&mut d, done());
        commit(&mut d);
        d.due(ms(5), now);
        let off = switch_step(&mut d, ms(6), t, SwitchStep::CallOff);
        assert_eq!(off, (done(), event));
        assert_eq!(d.due(ms(9_000), after), None);
    }

    // the shared clock lost before `t`: dropped
    stage(&mut d, done());
    commit(&mut d);
    assert_eq!(d.due(ms(4), SharedTime::Free), None);
    assert_eq!(d.due(ms(5), after), None);
}

#[test]
fn messages_of_the_node_s_own_roles_are_not_discovery_s() {
    let mut d = NodeDiscovery::new(config(unique_id(16)), Some(node(5)), None, 7);
    let mut buf = [0u8; 64];
    let joint = ww_version::GlobalTypeId::new(517);
    let call = ChorusMessage::Call {
        seq: UNib32(1),
        target: ChorusTarget::Item {
            trait_gid: joint,
            item: ResourceIndex::new(UNib32(0)),
        },
        args: TailBytes(&[]),
    };
    let bytes = call.to_ww_bytes(&mut buf).unwrap().to_vec();
    let locked = || SharedTime::Locked(UnixMicros::from_raw(0));
    let host = Source::Node(HOST);
    assert_eq!(d.receive(ms(0), host, &bytes, locked), Taken::NotMine);
    let at = ChorusMessage::At {
        seq: UNib32(2),
        t: UnixMicros::from_raw(5),
        inner: wire_weaver::shrink_wrap::RefBox::new(&call),
    };
    let bytes = at.to_ww_bytes(&mut buf).unwrap().to_vec();
    assert_eq!(d.receive(ms(0), host, &bytes, locked), Taken::NotMine);
    let read = request::read_info(UNib32(3), &mut buf).unwrap().to_vec();
    assert_eq!(
        d.receive(ms(0), host, &read[..read.len() - 1], locked),
        Taken::NotMine,
        "cut short"
    );
    assert_eq!(d.sleep(ms(0), locked()), None);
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
