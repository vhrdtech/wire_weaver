//! A node's side of discovery, driven by hand: heartbeats, plug-and-play, configuration by unique id, roll calls
//! and conflicts.

use wire_weaver::lifecycle::{Instant, ResetCause};
use wire_weaver::lock::{AccessMode, BUTTON_WINDOW_DEFAULT, NodeLock};
use wire_weaver::shrink_wrap::{UNib32, prelude::*, tail_bytes::TailBytes};
use ww_chorus::discovery::{
    ALLOCATOR_GID, BUS_NODE_GID, Destination, Event, IdPolicy, KeptId, MovableNode, NodeConfig,
    NodeDiscovery, NodeKind, PseudoId, Source, Taken, request,
};
use ww_chorus::ww_chorus_api::args::{
    AllocateArgs, IdConflictArgs, SetBitRateArgs, SetNodeIdArgs, SwitchBitRateArgs, allocator,
    bus_node,
};
use ww_chorus::ww_chorus_api::{
    BitRate, BusBitRates, GroupId, Heartbeat, IdOrigin, Membership, Mode, NodeId, NodeInfoOwned,
    Rank, SwitchStep, UidHash, UniqueId,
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

/// The serial number of the tests' boards.
const SERIAL: &str = "1E0038000A50315448313520";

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
        serial: Some(SERIAL),
        max_node_id: NodeId(UNib32(63)),
        id_policy: IdPolicy::ByOrigin,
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
fn sent<K: NodeKind>(
    d: &mut NodeDiscovery<'_, K>,
    now: DeviceMicros<u64>,
) -> Option<(Source, Destination, Vec<u8>)> {
    let mut buf = [0u8; 128];
    d.poll_transmit(now, &mut buf)
        .map(|t| (t.source, t.destination, t.bytes.to_vec()))
}

fn all_sent<K: NodeKind>(
    d: &mut NodeDiscovery<'_, K>,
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

fn set_node_id(seq: u32, unique_id: UniqueId, kept: KeptId) -> Vec<u8> {
    let mut buf = [0u8; 32];
    let args = SetNodeIdArgs {
        unique_id,
        node: kept.node,
        origin: kept.origin,
    }
    .to_ww_bytes(&mut buf)
    .unwrap()
    .to_vec();
    bus_node_call(seq, bus_node::SET_NODE_ID, &args)
}

/// What discovery makes of `bytes`, which are its own.
fn handle<K: NodeKind>(
    d: &mut NodeDiscovery<'_, K>,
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
    let mut d = NodeDiscovery::new(config(uid), Some(KeptId::allocated(node(5))), None, 7);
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
    let other = set_node_id(0, unique_id(3), KeptId::allocated(node(10)));
    assert_eq!(handle(&mut d, now, Source::Node(HOST), &other), None);
    assert_eq!(d.node(), None);
    let ours = set_node_id(0, uid, KeptId::allocated(node(9)));
    assert_eq!(
        handle(&mut d, now, Source::Node(HOST), &ours),
        Some(Event::NodeId(Some(KeptId::allocated(node(9)))))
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
    let mut d = NodeDiscovery::new(config(uid), Some(KeptId::allocated(node(5))), None, 7);
    all_sent(&mut d, ms(0));
    let event = handle(
        &mut d,
        ms(10),
        Source::Node(HOST),
        &set_node_id(3, uid, KeptId::set(node(12))),
    );
    assert_eq!(event, Some(Event::NodeId(Some(KeptId::set(node(12))))));
    assert_eq!(d.node(), None, "it listens first");
    let from = listened(&mut d, ms(10), uid);
    let replies = all_sent(&mut d, from);
    assert_eq!(replies.len(), 2, "the answer and a heartbeat");
    let (source, destination, bytes) = &replies[0];
    assert_eq!(*source, Source::Node(node(12)));
    assert_eq!(*destination, Destination::Node(HOST));
    assert_eq!(reply_of(bytes), (UNib32(3), Ok(vec![])));
    assert!(heartbeat_of(&replies[1].2).fixed);

    // the same id again changes nothing, out of range is refused
    let now = DeviceMicros::from_raw(from.raw() + 10_000);
    let same = set_node_id(5, uid, KeptId::set(node(12)));
    assert_eq!(handle(&mut d, now, Source::Node(HOST), &same), None);
    let above = set_node_id(4, uid, KeptId::set(node(64)));
    assert_eq!(handle(&mut d, now, Source::Node(HOST), &above), None);
    assert_eq!(d.node(), Some(node(12)));
    let replies = all_sent(&mut d, now);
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
    let mut d = NodeDiscovery::new(config(uid), Some(KeptId::allocated(node(5))), None, 7);
    let mut buf = [0u8; 32];
    let set = SetBitRateArgs {
        unique_id: uid,
        rates: rates(),
    }
    .to_ww_bytes(&mut buf)
    .unwrap()
    .to_vec();
    let call = bus_node_call(1, bus_node::SET_BIT_RATE, &set);
    assert_eq!(
        handle(&mut d, ms(0), Source::Node(HOST), &call),
        Some(Event::TryBitRate(rates()))
    );
    let other = SetBitRateArgs {
        unique_id: unique_id(8),
        rates: rates(),
    }
    .to_ww_bytes(&mut buf)
    .unwrap()
    .to_vec();
    let call = bus_node_call(1, bus_node::SET_BIT_RATE, &other);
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

#[test]
fn bit_rates_set_alone_are_kept_only_when_confirmed() {
    let uid = unique_id(7);
    let mut d = NodeDiscovery::new(config(uid), Some(KeptId::allocated(node(5))), None, 7);
    all_sent(&mut d, ms(0));
    let free = SharedTime::Free;
    let other = BusBitRates {
        nominal: BitRate::new(250_000),
        ..rates()
    };
    // the event, and whether the node said yes
    let ask = |d: &mut NodeDiscovery<'_>, now, unique_id, rates, keep: bool| {
        let mut buf = [0u8; 64];
        let write = match keep {
            true => request::keep_bit_rate,
            false => request::set_bit_rate,
        };
        let message = write(UNib32(6), unique_id, rates, &mut buf).unwrap();
        let event = handle(d, now, Source::Node(HOST), message);
        let answer = all_sent(d, now).iter().find_map(|(.., bytes)| {
            match ChorusMessage::from_ww_bytes(bytes).unwrap() {
                ChorusMessage::Value { .. } => Some(true),
                ChorusMessage::Refused { .. } => Some(false),
                _ => None,
            }
        });
        (event, answer)
    };
    let (yes, no) = (Some(true), Some(false));
    let tries = |rates| (Some(Event::TryBitRate(rates)), yes);

    // nothing to keep
    assert_eq!(ask(&mut d, ms(1), uid, rates(), true), (None, no));
    // on trial, without a shared time; a repeated request doesn't lengthen it
    assert_eq!(ask(&mut d, ms(10), uid, rates(), false), tries(rates()));
    assert_eq!(d.sleep(ms(10), free).unwrap().get(), 4_000_000);
    assert_eq!(ask(&mut d, ms(1_000), uid, rates(), false), (None, yes));
    assert_eq!(d.sleep(ms(1_010), free).unwrap().get(), 3_000_000);
    // others are kept by neither the node nor another one
    assert_eq!(ask(&mut d, ms(1_020), uid, other, true), (None, no));
    let stranger = unique_id(8);
    assert_eq!(
        ask(&mut d, ms(1_030), stranger, rates(), true),
        (None, None)
    );
    assert_eq!(d.due(ms(4_009), free), None);
    assert_eq!(d.due(ms(4_010), free), Some(Event::ReturnBitRate));
    assert_eq!(d.sleep(ms(4_010), free), None);
    assert_eq!(ask(&mut d, ms(4_020), uid, rates(), true), (None, no));

    // confirmed, and again because the answer was lost
    assert_eq!(ask(&mut d, ms(5_000), uid, rates(), false), tries(rates()));
    let kept = (Some(Event::SetBitRate(rates())), yes);
    assert_eq!(ask(&mut d, ms(6_000), uid, rates(), true), kept);
    assert_eq!(ask(&mut d, ms(6_100), uid, rates(), true), (None, yes));
    assert_eq!(d.due(ms(20_000), free), None);

    // other bit rates in the middle of a trial start one of their own
    assert_eq!(ask(&mut d, ms(21_000), uid, rates(), false), tries(rates()));
    assert_eq!(ask(&mut d, ms(23_000), uid, other, false), tries(other));
    assert_eq!(d.due(ms(26_999), free), None);
    assert_eq!(d.due(ms(27_000), free), Some(Event::ReturnBitRate));
}

/// Both came at the old bit rates, back to back: the keep proves nothing about the new ones.
#[test]
fn a_keep_that_waited_in_the_queue_with_its_set_keeps_nothing() {
    let uid = unique_id(7);
    let mut d = NodeDiscovery::new(config(uid), Some(KeptId::allocated(node(5))), None, 7);
    all_sent(&mut d, ms(0));
    let host = Source::Node(HOST);
    let keep = |seq| {
        let mut buf = [0u8; 96];
        let keep = request::keep_bit_rate(UNib32(seq), uid, rates(), &mut buf);
        keep.unwrap().to_vec()
    };
    let queue = [set_bit_rate(3, uid), keep(4)];
    let events = queue.map(|message| handle(&mut d, ms(10), host, &message));
    assert_eq!(events, [Some(Event::TryBitRate(rates())), None]);
    let answers = all_sent(&mut d, ms(10));
    let refused = |bytes: &[u8]| {
        let message = ChorusMessage::from_ww_bytes(bytes).unwrap();
        matches!(message, ChorusMessage::Refused { seq, .. } if seq == UNib32(4))
    };
    assert!(answers.iter().any(|(.., bytes)| refused(bytes)));
    // the trial goes on, and nobody confirms it
    assert_eq!(handle(&mut d, ms(59), host, &keep(5)), None);
    let free = SharedTime::Free;
    assert_eq!(d.due(ms(4_010), free), Some(Event::ReturnBitRate));

    // the first one that counts
    let tried = handle(&mut d, ms(5_000), host, &set_bit_rate(6, uid));
    assert_eq!(tried, Some(Event::TryBitRate(rates())));
    let kept = handle(&mut d, ms(5_050), host, &keep(7));
    assert_eq!(kept, Some(Event::SetBitRate(rates())));
}

#[test]
fn bit_rates_set_alone_and_a_switch_of_the_bus_exclude_each_other() {
    let uid = unique_id(7);
    let mut d = NodeDiscovery::new(config(uid), Some(KeptId::allocated(node(5))), None, 7);
    all_sent(&mut d, ms(0));
    let host = Source::Node(HOST);
    let t = UnixMicros::from_raw(10_000_000);
    let before = SharedTime::Locked(UnixMicros::from_raw(9_000_000));
    let after = SharedTime::Locked(t);
    let mut buf = [0u8; 96];
    let stage = request::switch_bit_rate_at(UNib32(4), t, rates(), &mut buf).unwrap();
    let stage = stage.to_vec();
    let mut buf = [0u8; 64];
    let alone = request::set_bit_rate(UNib32(5), uid, rates(), &mut buf).unwrap();
    let alone = alone.to_vec();
    let refused = |d: &mut NodeDiscovery<'_>, now| {
        let (_, _, bytes) = sent(d, now).unwrap();
        let error = reply_of(&bytes).1.expect_err("refused");
        assert!(error.contains("another bit-rate switch runs"), "{error}");
    };

    // committed, and on trial with the bus: no trial alone
    d.receive(ms(1), host, &stage, || before);
    all_sent(&mut d, ms(1));
    let committed = switch_step(&mut d, ms(2), t, SwitchStep::Commit);
    assert_eq!(committed, (Ok(vec![]), None));
    assert_eq!(handle(&mut d, ms(3), host, &alone), None);
    refused(&mut d, ms(3));
    assert_eq!(d.due(ms(4), after), Some(Event::TryBitRate(rates())));
    assert_eq!(handle(&mut d, ms(5), host, &alone), None);
    refused(&mut d, ms(5));
    assert_eq!(d.due(ms(4_004), after), Some(Event::ReturnBitRate));

    // on trial alone: no switch of the bus
    all_sent(&mut d, ms(4_005));
    let tried = handle(&mut d, ms(4_005), host, &alone);
    assert_eq!(tried, Some(Event::TryBitRate(rates())));
    all_sent(&mut d, ms(4_005));
    d.receive(ms(4_006), host, &stage, || before);
    refused(&mut d, ms(4_006));
    assert_eq!(d.due(ms(8_005), before), Some(Event::ReturnBitRate));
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
    let mut d = NodeDiscovery::new(config(uid), Some(KeptId::allocated(node(5))), None, 7);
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
fn switch_step<K: NodeKind>(
    d: &mut NodeDiscovery<'_, K>,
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
    let mut d = NodeDiscovery::new(
        config(unique_id(15)),
        Some(KeptId::allocated(node(5))),
        None,
        7,
    );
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
    let mut d = NodeDiscovery::new(
        config(unique_id(16)),
        Some(KeptId::allocated(node(5))),
        None,
        7,
    );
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
    let mut d = NodeDiscovery::new(config(uid), Some(KeptId::allocated(node(5))), None, 7);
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
    assert_eq!(info.serial.as_deref(), Some(SERIAL));

    // a node without an id doesn't answer
    let mut anonymous = NodeDiscovery::new(config(unique_id(10)), None, None, 7);
    handle(&mut anonymous, ms(5), Source::Node(HOST), &read);
    assert!(
        all_sent(&mut anonymous, ms(5))
            .iter()
            .all(|(_, destination, _)| *destination == Destination::Allocator)
    );
}

pub(crate) fn heartbeat_from(uid_hash: UidHash, fixed: bool) -> Vec<u8> {
    heartbeat_at(100, uid_hash, fixed)
}

/// The board's next one after [heartbeat_from]'s.
fn next_heartbeat_from(uid_hash: UidHash, fixed: bool) -> Vec<u8> {
    heartbeat_at(101, uid_hash, fixed)
}

/// A heartbeat sent at `uptime` seconds of its board.
fn heartbeat_at(uptime: u32, uid_hash: UidHash, fixed: bool) -> Vec<u8> {
    let mut buf = [0u8; 8];
    ChorusMessage::Heartbeat(Heartbeat {
        fixed,
        uptime: ww_chorus::ww_chorus_api::Uptime::new(
            wire_weaver::shrink_wrap::un::U23::new(uptime).unwrap(),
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
    let mut keeper = NodeDiscovery::new(config(low), Some(KeptId::allocated(node(5))), None, 7);
    let mut loser = NodeDiscovery::new(
        config(high),
        Some(KeptId::allocated(node(5))),
        Some(node(5)),
        7,
    );
    all_sent(&mut keeper, ms(0));
    all_sent(&mut loser, ms(0));

    let now = ms(300);
    assert_eq!(
        handle(
            &mut keeper,
            now,
            Source::Node(node(5)),
            &heartbeat_from(high.hash(), false)
        ),
        Some(Event::OwnIdHeard(node(5)))
    );
    assert_eq!(keeper.node(), Some(node(5)));
    let (source, _, bytes) = sent(&mut keeper, now).expect("a heartbeat at once");
    assert_eq!(source, Source::Node(node(5)));
    assert_eq!(heartbeat_of(&bytes).uid_hash, low.hash());

    // the first one makes it speak up, which a keeper that is there answers at once. That answer may be a copy of the
    // first one, from another bus, so the keeper's next heartbeat decides
    let first = handle(&mut loser, now, Source::Node(node(5)), &bytes);
    assert_eq!(first, Some(Event::OwnIdHeard(node(5))));
    assert_eq!(loser.node(), Some(node(5)));
    let (source, _, own) = sent(&mut loser, now).expect("a heartbeat at once");
    assert_eq!(source, Source::Node(node(5)));
    handle(&mut keeper, now, source, &own);
    let (_, _, again) = sent(&mut keeper, now).expect("a heartbeat at once");
    assert_eq!(handle(&mut loser, now, Source::Node(node(5)), &again), None);
    assert_eq!(loser.node(), Some(node(5)));
    let now = keeper.poll_at();
    assert!(now <= ms(1_300), "{now:?}");
    let (_, _, next) = sent(&mut keeper, now).expect("a heartbeat");
    assert_eq!(
        handle(&mut loser, now, Source::Node(node(5)), &next),
        Some(Event::NodeId(None))
    );
    assert_eq!(keeper.node(), Some(node(5)));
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
    let mut d = NodeDiscovery::new(config(uid), Some(KeptId::allocated(node(5))), None, 7);
    all_sent(&mut d, ms(0));
    let next = d.poll_at();
    let other = heartbeat_from(UidHash(0), false);
    assert_eq!(handle(&mut d, ms(1), Source::Node(node(6)), &other), None);
    let same = heartbeat_from(uid.hash(), false);
    assert_eq!(handle(&mut d, ms(1), Source::Node(node(5)), &same), None);
    assert_eq!(d.poll_at(), next);
    assert_eq!(d.node(), Some(node(5)));
}

#[test]
fn uptime_counts_whole_seconds_since_boot() {
    let mut d = NodeDiscovery::new(
        config(unique_id(14)),
        Some(KeptId::allocated(node(5))),
        None,
        7,
    );
    let five_hours = 5 * 3_600_000;
    let (_, _, bytes) = sent(&mut d, ms(five_hours + 999)).unwrap();
    assert_eq!(heartbeat_of(&bytes).uptime.get().value(), 18_000);
    let next = d.poll_at();
    let (_, _, bytes) = sent(&mut d, next).unwrap();
    assert_eq!(heartbeat_of(&bytes).uptime.get().value(), 18_001);
}

/// When `d`, which starts to listen at `from`, takes its fixed id: silent until then.
fn listened(
    d: &mut NodeDiscovery<'_>,
    from: DeviceMicros<u64>,
    unique_id: UniqueId,
) -> DeviceMicros<u64> {
    assert_eq!(sent(d, from), None);
    let until = d.poll_at();
    let hash = u64::from(unique_id.hash().0);
    assert_eq!(until.raw(), from.raw() + 1_500_000 + 4 * hash);
    let before = DeviceMicros::from_raw(until.raw() - 1);
    assert_eq!(sent(d, before), None);
    until
}

/// A node that uses the fixed id 5, and the time it took it.
fn settled(unique_id: UniqueId) -> (NodeDiscovery<'static>, DeviceMicros<u64>) {
    let kept = Some(KeptId::set(node(5)));
    let mut d = NodeDiscovery::new(config(unique_id), kept, None, 7);
    assert_eq!(d.node(), None);
    let now = listened(&mut d, ms(0), unique_id);
    assert_eq!(all_sent(&mut d, now).len(), 1);
    assert_eq!(d.node(), Some(node(5)));
    (d, now)
}

#[test]
fn a_newcomer_with_a_fixed_id_in_use_reports_it_and_sends_nothing_else() {
    let uid = unique_id(17);
    let kept = Some(KeptId::set(node(5)));
    // whatever the hash of the board there, its own included
    for hash in [UidHash(0), UidHash(0xffff), uid.hash()] {
        let mut d = NodeDiscovery::new(config(uid), kept, None, 7);
        assert_eq!(sent(&mut d, ms(0)), None);
        let there = heartbeat_from(hash, true);
        // it listens on after the first, whose second comes a period later
        let event = handle(&mut d, ms(700), Source::Node(node(5)), &there);
        assert_eq!((event, d.node(), d.conflict()), (None, None, None));
        assert!(d.poll_at() > ms(1700), "{:?}", d.poll_at());
        assert_eq!(sent(&mut d, ms(1700)), None);
        let next = next_heartbeat_from(hash, true);
        let event = handle(&mut d, ms(1700), Source::Node(node(5)), &next);
        assert_eq!(event, Some(Event::IdConflict(node(5))));
        assert_eq!((d.node(), d.conflict()), (None, Some(node(5))));

        // reported at once and again, from an anonymous source to the allocator
        let mut last = ms(1700);
        for wait in [0..=65_535, 1_000_000..=2_048_575, 1_000_000..=2_048_575] {
            let at = d.poll_at();
            assert!(wait.contains(&(at.raw() - last.raw())), "{at:?}");
            last = at;
            let [(source, destination, bytes)] = &all_sent(&mut d, at)[..] else {
                panic!("one message");
            };
            assert!(matches!(source, Source::Anonymous(_)), "{source:?}");
            assert_eq!(*destination, Destination::Allocator);
            let ChorusMessage::Call {
                target: ChorusTarget::Item { trait_gid, item },
                args,
                ..
            } = ChorusMessage::from_ww_bytes(bytes).unwrap()
            else {
                panic!("not a call");
            };
            assert_eq!(trait_gid, ALLOCATOR_GID);
            assert_eq!(item.get().0, allocator::ID_CONFLICT);
            let args = IdConflictArgs::from_ww_bytes(args.0).unwrap();
            let expected = IdConflictArgs {
                unique_id: uid,
                node: node(5),
            };
            assert_eq!(args, expected);
        }

        // the allocator can't move it, a person can
        let allocated = set_node_id(8, uid, KeptId::allocated(node(9)));
        assert_eq!(handle(&mut d, last, Source::Node(HOST), &allocated), None);
        assert_eq!(d.conflict(), Some(node(5)));
        let set = KeptId::set(node(9));
        let event = handle(&mut d, last, Source::Node(HOST), &set_node_id(9, uid, set));
        assert_eq!(event, Some(Event::NodeId(Some(set))));
        assert_eq!(d.conflict(), None);
        let now = listened(&mut d, last, uid);
        assert_eq!(all_sent(&mut d, now).len(), 2, "the reply and a heartbeat");
        assert_eq!(d.node(), Some(node(9)));
    }
}

#[test]
fn of_two_fixed_ids_in_use_the_lower_uid_hash_keeps_it() {
    let uid = unique_id(18);
    let at_five = Source::Node(node(5));

    let (mut d, now) = settled(uid);
    let higher = UidHash(uid.hash().0 + 1);
    let event = handle(&mut d, now, at_five, &heartbeat_from(higher, true));
    let heard = Some(Event::OwnIdHeard(node(5)));
    assert_eq!((event, d.poll_at()), (heard, now), "a heartbeat at once");
    let lower = UidHash(uid.hash().0 - 1);
    let event = handle(&mut d, now, at_five, &heartbeat_from(lower, true));
    assert_eq!((event, d.poll_at()), (heard, now), "a heartbeat at once");
    assert_eq!(d.node(), Some(node(5)));
    let event = handle(&mut d, now, at_five, &next_heartbeat_from(lower, true));
    assert_eq!(event, Some(Event::IdConflict(node(5))));
    assert_eq!((d.node(), d.conflict()), (None, Some(node(5))));

    // the same hash looks like its own frame: the host's roll call finds it
    let (mut d, now) = settled(uid);
    let event = handle(&mut d, now, at_five, &heartbeat_from(uid.hash(), true));
    assert_eq!(event, None);
    assert_eq!(d.node(), Some(node(5)));
    assert_eq!(d.own_id_heard().get(), 1, "counted all the same");
}

/// What one false or stray heartbeat, or several of different boards, can do to a node that uses its id: nothing.
#[test]
fn a_single_heartbeat_from_its_own_id_takes_no_node_s_id() {
    let uid = unique_id(22);
    let at_five = Source::Node(node(5));
    for origin in [IdOrigin::Set, IdOrigin::Allocated] {
        let kept = KeptId {
            node: node(5),
            origin,
        };
        let mut d = NodeDiscovery::new(config(uid), Some(kept), None, 7);
        all_sent(&mut d, ms(0));
        all_sent(&mut d, ms(1_800));
        let heard = Some(Event::OwnIdHeard(node(5)));
        let mut now = 2_000;
        for hash in [0, 1, 0] {
            // another board's in between starts it over
            let event = handle(
                &mut d,
                ms(now),
                at_five,
                &heartbeat_from(UidHash(hash), true),
            );
            assert_eq!(event, heard);
            assert_eq!((d.node(), d.conflict()), (Some(node(5)), None));
            let beats = all_sent(&mut d, ms(now));
            assert_eq!(beats.len(), 1, "it tells the other board");
            now += 1_000;
        }
        now += 3_600;
        let event = handle(&mut d, ms(now), at_five, &heartbeat_from(UidHash(0), true));
        assert_eq!(event, heard);
        assert_eq!(d.node(), Some(node(5)));
        assert_eq!(d.own_id_heard().get(), 4);
        // the second within 3.5 periods takes it
        let event = handle(
            &mut d,
            ms(now + 3_500),
            at_five,
            &next_heartbeat_from(UidHash(0), true),
        );
        let lost = match origin {
            IdOrigin::Allocated => Event::NodeId(None),
            _ => Event::IdConflict(node(5)),
        };
        assert_eq!(event, Some(lost));
    }
}

/// A node that listens takes its fixed id after one heartbeat from it that never comes again.
#[test]
fn a_single_heartbeat_keeps_no_listening_node_from_its_fixed_id() {
    let uid = unique_id(23);
    let mut d = NodeDiscovery::new(config(uid), Some(KeptId::set(node(5))), None, 7);
    assert_eq!(sent(&mut d, ms(0)), None);
    let there = heartbeat_from(UidHash(0), true);
    assert_eq!(handle(&mut d, ms(700), Source::Node(node(5)), &there), None);
    let now = listened(&mut d, ms(700), uid);
    assert_eq!(all_sent(&mut d, now).len(), 1);
    assert_eq!(d.node(), Some(node(5)));
}

#[test]
fn a_fixed_id_beats_a_movable_one_whatever_the_hashes() {
    let uid = unique_id(19);
    let at_five = Source::Node(node(5));
    for hash in [UidHash(0), UidHash(0xffff), uid.hash()] {
        // in use
        let (mut d, now) = settled(uid);
        let movable = heartbeat_from(hash, false);
        let heard = Some(Event::OwnIdHeard(node(5)));
        assert_eq!(handle(&mut d, now, at_five, &movable), heard);
        assert_eq!((d.node(), d.poll_at()), (Some(node(5)), now));

        // while it listens: it takes the id at once
        let kept = Some(KeptId::set(node(5)));
        let mut d = NodeDiscovery::new(config(uid), kept, None, 7);
        assert_eq!(sent(&mut d, ms(0)), None);
        assert_eq!(handle(&mut d, ms(300), at_five, &movable), None);
        let (source, _, bytes) = sent(&mut d, ms(300)).expect("a heartbeat at once");
        assert_eq!(source, at_five);
        assert!(heartbeat_of(&bytes).fixed);

        // the movable one leaves
        let kept = Some(KeptId::allocated(node(5)));
        let mut d = NodeDiscovery::new(config(uid), kept, None, 7);
        all_sent(&mut d, ms(0));
        let fixed = heartbeat_from(hash, true);
        assert_eq!(handle(&mut d, ms(300), at_five, &fixed), heard);
        let next = next_heartbeat_from(hash, true);
        let event = handle(&mut d, ms(1_300), at_five, &next);
        assert_eq!(event, Some(Event::NodeId(None)));
        assert_eq!((d.node(), d.conflict()), (None, None));
    }
}

#[test]
fn a_setting_overrides_who_gave_the_id() {
    let uid = unique_id(20);
    let with = |id_policy, origin| {
        let config = NodeConfig {
            id_policy,
            ..config(uid)
        };
        let kept = KeptId {
            node: node(5),
            origin,
        };
        let mut d = NodeDiscovery::new(config, Some(kept), None, 7);
        all_sent(&mut d, ms(0));
        // past the listening: 1.5 s and up to 262 ms
        all_sent(&mut d, ms(1_800));
        let fixed = heartbeat_from(UidHash(0), true);
        let first = handle(&mut d, ms(1_900), Source::Node(node(5)), &fixed);
        assert_eq!(first, Some(Event::OwnIdHeard(node(5))));
        let next = next_heartbeat_from(UidHash(0), true);
        handle(&mut d, ms(2_900), Source::Node(node(5)), &next)
    };
    let moves = Some(Event::NodeId(None));
    let stays = Some(Event::IdConflict(node(5)));
    assert_eq!(with(IdPolicy::ByOrigin, IdOrigin::Set), stays);
    assert_eq!(with(IdPolicy::ByOrigin, IdOrigin::Allocated), moves);
    assert_eq!(with(IdPolicy::Fixed, IdOrigin::Allocated), stays);
    assert_eq!(with(IdPolicy::Movable, IdOrigin::Set), moves);
}

#[test]
fn a_node_with_a_fixed_id_refuses_another_from_the_allocator() {
    let uid = unique_id(21);
    let (mut d, now) = settled(uid);
    let allocated = set_node_id(6, uid, KeptId::allocated(node(9)));
    assert_eq!(handle(&mut d, now, Source::Node(HOST), &allocated), None);
    assert_eq!(d.node(), Some(node(5)));
    let (_, _, bytes) = sent(&mut d, now).unwrap();
    let error = Error::new(err_seq::USER_ERROR, ErrorKind::UserStr("node id is fixed"));
    let refused = format!("{:?}", ChorusError::Request(error));
    assert_eq!(reply_of(&bytes), (UNib32(6), Err(refused)));
}

/// A lock (CBUS-26) after a software reset, on a clock that stands still.
fn lock(mode: AccessMode) -> &'static NodeLock {
    let lock: &'static NodeLock = Box::leak(Box::new(NodeLock::new(|| Instant::from_millis(0))));
    lock.start(mode, ResetCause::Software);
    lock
}

fn set_bit_rate(seq: u32, unique_id: UniqueId) -> Vec<u8> {
    let mut buf = [0u8; 96];
    let rates = rates();
    let set = request::set_bit_rate(UNib32(seq), unique_id, rates, &mut buf);
    set.unwrap().to_vec()
}

/// Nobody could be told what became of such a request, so it changes nothing, in both modes.
#[test]
fn an_id_or_a_bit_rate_needs_a_sender_that_can_be_told() {
    let uid = unique_id(22);
    let anonymous = Source::Anonymous(PseudoId(3));
    let set = KeptId::set(node(12));
    for mode in [None, Some(AccessMode::Open), Some(AccessMode::Locked)] {
        let (mut d, now) = settled(uid);
        if let Some(mode) = mode {
            d = d.with_lock(lock(mode));
        }
        for (source, seq) in [(anonymous, 3), (anonymous, 0), (Source::Node(HOST), 0)] {
            for request in [set_node_id(seq, uid, set), set_bit_rate(seq, uid)] {
                let event = handle(&mut d, now, source, &request);
                assert_eq!(event, None, "{mode:?} {source:?} {seq}");
            }
        }
        assert_eq!(d.node(), Some(node(5)));
        assert!(all_sent(&mut d, now).is_empty(), "no reply");
    }
}

#[test]
fn a_locked_node_keeps_its_id_and_its_bit_rate() {
    let uid = unique_id(23);
    let (d, now) = settled(uid);
    let lock = lock(AccessMode::Locked);
    let mut d = d.with_lock(lock);
    let host = Source::Node(HOST);
    let set = KeptId::set(node(12));
    let at = |d: &mut NodeDiscovery<'_>, seq| {
        let mut buf = [0u8; 96];
        let t = UnixMicros::from_raw(10_000_000);
        let at = request::switch_bit_rate_at(UNib32(seq), t, rates(), &mut buf).unwrap();
        let before = SharedTime::Locked(UnixMicros::from_raw(9_000_000));
        assert_eq!(d.receive(now, host, at, || before), Taken::Mine(None));
    };
    let answer = |d: &mut NodeDiscovery<'_>| {
        let (_, _, bytes) = sent(d, now).expect("a reply");
        reply_of(&bytes)
    };
    let refused = |(seq, answer): (UNib32, Result<Vec<u8>, String>), expected: u32| {
        assert_eq!(seq, UNib32(expected));
        let why = answer.expect_err("refused");
        assert!(why.contains("Denied"), "{why}");
    };

    assert_eq!(handle(&mut d, now, host, &set_node_id(3, uid, set)), None);
    refused(answer(&mut d), 3);
    assert_eq!(handle(&mut d, now, host, &set_bit_rate(4, uid)), None);
    refused(answer(&mut d), 4);
    at(&mut d, 5);
    refused(answer(&mut d), 5);
    assert_eq!(d.node(), Some(node(5)));

    // a person at the board opens it
    lock.open_for(BUTTON_WINDOW_DEFAULT);
    at(&mut d, 6);
    assert_eq!(answer(&mut d), (UNib32(6), Ok(vec![])));
    let event = handle(&mut d, now, host, &set_bit_rate(7, uid));
    assert_eq!(event, Some(Event::TryBitRate(rates())));
    let event = handle(&mut d, now, host, &set_node_id(8, uid, set));
    assert_eq!(event, Some(Event::NodeId(Some(set))));
}

/// A board without a node id can't send a refusal, so the host would switch the bus without it: a locked one goes along.
#[test]
fn a_locked_node_without_an_id_goes_along_with_a_switch() {
    let new = NodeDiscovery::new(config(unique_id(26)), None, None, 7);
    let mut d = new.with_lock(lock(AccessMode::Locked));
    let host = Source::Node(HOST);
    let t = UnixMicros::from_raw(10_000_000);
    let before = SharedTime::Locked(UnixMicros::from_raw(9_000_000));
    let after = SharedTime::Locked(t);
    let mut buf = [0u8; 96];
    let at = request::switch_bit_rate_at(UNib32(5), t, rates(), &mut buf).unwrap();
    assert_eq!(d.receive(ms(1), host, at, || before), Taken::Mine(None));
    let mut buf = [0u8; 96];
    let commit = request::switch_step(UNib32(6), t, SwitchStep::Commit, &mut buf).unwrap();
    assert_eq!(handle(&mut d, ms(2), host, commit), None);
    assert_eq!(d.node(), None);
    assert_eq!(d.due(ms(3), before), None);
    assert_eq!(d.due(ms(4), after), Some(Event::TryBitRate(rates())));
}

/// The start of the trial was permitted, so its end is too. Nothing else passes the closed lock.
#[test]
fn a_lock_that_closes_in_a_trial_lets_its_keep_through() {
    let uid = unique_id(26);
    let (d, now) = settled(uid);
    let lock = lock(AccessMode::Locked);
    let mut d = d.with_lock(lock);
    let host = Source::Node(HOST);
    let other = BusBitRates {
        nominal: BitRate::new(250_000),
        ..rates()
    };
    let keep = |seq, rates| {
        let mut buf = [0u8; 96];
        let keep = request::keep_bit_rate(UNib32(seq), uid, rates, &mut buf);
        keep.unwrap().to_vec()
    };
    let refused = |d: &mut NodeDiscovery<'_>, now, message: &[u8]| {
        assert_eq!(handle(d, now, host, message), None);
        let (_, _, bytes) = sent(d, now).expect("a reply");
        let why = reply_of(&bytes).1.expect_err("refused");
        assert!(why.contains("Denied"), "{why}");
    };

    // no trial runs
    refused(&mut d, now, &keep(3, rates()));

    lock.open_for(BUTTON_WINDOW_DEFAULT);
    let tried = handle(&mut d, now, host, &set_bit_rate(4, uid));
    assert_eq!(tried, Some(Event::TryBitRate(rates())));
    all_sent(&mut d, now);
    lock.close();
    let now = DeviceMicros::from_raw(now.raw() + 50_000);

    // other bit rates, another trial, and a sender that can't be told
    refused(&mut d, now, &keep(5, other));
    refused(&mut d, now, &set_bit_rate(6, uid));
    let anonymous = Source::Anonymous(PseudoId(3));
    for (source, seq) in [(anonymous, 7), (host, 0)] {
        assert_eq!(handle(&mut d, now, source, &keep(seq, rates())), None);
        assert!(all_sent(&mut d, now).is_empty(), "no reply");
    }

    let kept = handle(&mut d, now, host, &keep(8, rates()));
    assert_eq!(kept, Some(Event::SetBitRate(rates())));
    let (_, _, bytes) = sent(&mut d, now).expect("a reply");
    assert_eq!(reply_of(&bytes), (UNib32(8), Ok(vec![])));
    // the next copy changes nothing, and gets the same answer
    assert_eq!(handle(&mut d, now, host, &keep(9, rates())), None);
    let (_, _, bytes) = sent(&mut d, now).expect("a reply");
    assert_eq!(reply_of(&bytes), (UNib32(9), Ok(vec![])));
    let later = DeviceMicros::from_raw(now.raw() + 5_000_000);
    assert_eq!(d.due(later, SharedTime::Free), None, "the trial is over");
}

/// A new board joins a bus with its lock closed: it takes the id it asked for, once.
#[test]
fn a_locked_node_takes_the_answer_of_the_allocator() {
    let uid = unique_id(24);
    let new = NodeDiscovery::new(config(uid), None, None, 7);
    let mut d = new.with_lock(lock(AccessMode::Locked));
    let now = ms(2_000);
    let host = Source::Node(HOST);
    let given = KeptId::allocated(node(9));
    let set = KeptId::set(node(12));
    assert_eq!(handle(&mut d, now, host, &set_node_id(0, uid, set)), None);
    assert_eq!(d.node(), None, "nobody else gives it one");
    let event = handle(&mut d, now, host, &set_node_id(0, uid, given));
    assert_eq!(event, Some(Event::NodeId(Some(given))));
    assert_eq!(d.node(), Some(node(9)));

    let other = KeptId::allocated(node(10));
    assert_eq!(handle(&mut d, now, host, &set_node_id(0, uid, other)), None);
    assert_eq!(d.node(), Some(node(9)));
}

/// An id conflict is no request to change the node: a locked one gives way and reports it, as an open one does.
#[test]
fn a_locked_node_gives_way_in_an_id_conflict() {
    let uid = unique_id(25);
    let (d, now) = settled(uid);
    let mut d = d.with_lock(lock(AccessMode::Locked));
    let lower = UidHash(uid.hash().0 - 1);
    for (uptime, expected) in [
        (100, Event::OwnIdHeard(node(5))),
        (101, Event::IdConflict(node(5))),
    ] {
        let heartbeat = heartbeat_at(uptime, lower, true);
        let event = handle(&mut d, now, Source::Node(node(5)), &heartbeat);
        assert_eq!(event, Some(expected));
    }
    let at = d.poll_at();
    let [(source, destination, _)] = &all_sent(&mut d, at)[..] else {
        panic!("one report");
    };
    assert!(matches!(source, Source::Anonymous(_)), "{source:?}");
    assert_eq!(*destination, Destination::Allocator);
}

/// A node of the movable kind, whatever its policy and whoever gave its id: it uses the id at once, takes another one
/// from a host, and asks for a new one when another node has the same.
#[test]
fn a_movable_node_keeps_no_id_against_others() {
    let uid = unique_id(40);
    let host = Source::Node(HOST);
    let fixed = NodeConfig {
        id_policy: IdPolicy::Fixed,
        ..config(uid)
    };
    let mut d = NodeDiscovery::movable(fixed, Some(KeptId::set(node(5))), None, 7);
    let (source, _, bytes) = sent(&mut d, ms(0)).expect("no listening first");
    assert_eq!(source, Source::Node(node(5)));
    assert!(!heartbeat_of(&bytes).fixed);

    let kept = KeptId::set(node(12));
    let event = handle(&mut d, ms(1), host, &set_node_id(3, uid, kept));
    assert_eq!(event, Some(Event::NodeId(Some(kept))));
    let replies = all_sent(&mut d, ms(1));
    assert!(replies.iter().any(|(_, _, bytes)| {
        matches!(ChorusMessage::from_ww_bytes(bytes), Ok(ChorusMessage::Value { seq, .. }) if seq == UNib32(3))
    }));
    assert_eq!(d.node(), Some(node(12)));

    // a node with a fixed id has the same one: its first heartbeat may be a stray, the next one decides
    let other = UidHash(!uid.hash().0);
    let at_twelve = Source::Node(node(12));
    let heard = handle(&mut d, ms(2), at_twelve, &heartbeat_from(other, true));
    assert_eq!(heard, Some(Event::OwnIdHeard(node(12))));
    all_sent(&mut d, ms(2));
    let lost = handle(&mut d, ms(3), at_twelve, &next_heartbeat_from(other, true));
    assert_eq!(lost, Some(Event::NodeId(None)));
    let at = d.poll_at();
    let (source, destination, _) = sent(&mut d, at).expect("asks for an id");
    assert!(matches!(source, Source::Anonymous(_)), "{source:?}");
    assert_eq!(destination, Destination::Allocator);
}

/// A node of the movable kind stays at its bit rate: it says yes to a request for the one it runs at, and nothing is
/// ever on trial.
#[test]
fn a_movable_node_stays_at_its_bit_rate() {
    let uid = unique_id(41);
    let host = Source::Node(HOST);
    let at_one_rate = NodeConfig {
        can_run_at: |asked| asked == rates(),
        ..config(uid)
    };
    let mut d = NodeDiscovery::movable(at_one_rate, Some(KeptId::allocated(node(5))), None, 7);
    all_sent(&mut d, ms(0));
    let answer = |d: &mut NodeDiscovery<'_, MovableNode>, seq: u32| {
        let (_, _, bytes) = sent(d, ms(1)).expect("a reply");
        let (of, answer) = reply_of(&bytes);
        assert_eq!(of, UNib32(seq));
        answer
    };
    let refusal = |why| {
        let error = Error::new(err_seq::USER_ERROR, ErrorKind::UserStr(why));
        Err(format!("{:?}", ChorusError::Request(error)))
    };
    let mut buf = [0u8; 96];

    let other = BusBitRates {
        nominal: BitRate::new(250_000),
        data: None,
    };
    for (seq, asked, expected) in [
        (3, rates(), Ok(vec![])),
        (4, other, refusal("bit rate not supported")),
    ] {
        let set = request::set_bit_rate(UNib32(seq), uid, asked, &mut buf).unwrap();
        assert_eq!(handle(&mut d, ms(1), host, set), None);
        assert_eq!(answer(&mut d, seq), expected);
        let keep = request::keep_bit_rate(UNib32(seq), uid, asked, &mut buf).unwrap();
        assert_eq!(handle(&mut d, ms(1), host, keep), None);
        assert_eq!(answer(&mut d, seq), expected);
    }

    // of the whole bus
    let locked = SharedTime::Locked(UnixMicros::from_raw(9_000_000));
    let t = UnixMicros::from_raw(10_000_000);
    let at = request::switch_bit_rate_at(UNib32(5), t, other, &mut buf).unwrap();
    assert_eq!(d.receive(ms(1), host, at, || locked), Taken::Mine(None));
    assert_eq!(answer(&mut d, 5), refusal("bit rate not supported"));
    let no_such = || refusal("no such bit-rate switch");
    for (step, expected) in [
        (SwitchStep::Commit, no_such()),
        (SwitchStep::Keep, no_such()),
        (SwitchStep::CallOff, Ok(vec![])),
    ] {
        assert_eq!(switch_step(&mut d, ms(1), t, step), (expected, None));
    }
    assert_eq!(d.due(ms(9_000), SharedTime::Locked(t)), None);
    assert_eq!(d.sleep(ms(1), locked), None);
}
