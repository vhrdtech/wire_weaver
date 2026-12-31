//! A node on two or three buses (TR-49), without a medium: the bus's time through every bus that works, and what the
//! node's own copies and a bit rate change do to its discovery.

use std::cell::Cell;

use wire_weaver::shrink_wrap::{UNib32, prelude::*};
use ww_chorus::ChorusMessage;
use ww_chorus::discovery::{Event, KeptId, NodeConfig, NodeDiscovery, Source, Taken, request};
use ww_chorus::time::{
    Candidate, NodeTime, PERIOD, SlewClock, Steer, TimeLeader, TimeSource, is_sync,
};
use ww_chorus::ww_chorus_api::{BitRate, BusBitRates, NodeId, TimeQuality, TimeSync};
use ww_client_server::held::SharedTime;
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Ppb};

use crate::discovery::{HOST, config, ms, node, unique_id};

/// UTC at the start of a test, in µs.
const EPOCH: u64 = 1_798_000_000_000_000;
/// The time between two syncs, in µs.
const STEP: u64 = 250_000;
const LEADER: u32 = 1;

fn at(us: u64) -> DeviceMicros<u64> {
    DeviceMicros::from_raw(us)
}

/// A clock with the time of a host, right at 0 on a crystal without an error.
fn hosted() -> Cell<SlewClock> {
    let mut clock = SlewClock::new();
    let steer = Steer {
        local: at(0),
        shared: UnixMicros::from_raw(EPOCH),
        rate: Ppb::new(0),
        error: Micros::new(1),
        quality: TimeQuality::HOST,
    };
    assert!(clock.steer_from(TimeSource::Host, steer));
    Cell::new(clock)
}

fn candidate() -> Option<Candidate> {
    Some(Candidate {
        node: node(LEADER),
        uid_hash: None,
    })
}

/// How long after the sync was queued its frame starts on `bus`, in µs: other traffic holds it up, another time on each.
fn wait(bus: usize, sync: u64) -> u64 {
    20 + (sync * 37 + bus as u64 * 53) % 11 * 47
}

/// A node that follows on `BUSES` buses, with a crystal of its own.
struct Follower<const BUSES: usize> {
    time: NodeTime<BUSES>,
    clock: Cell<SlewClock>,
    ppm: i64,
}

impl<const BUSES: usize> Follower<BUSES> {
    fn new(ppm: i64) -> Self {
        Follower {
            time: NodeTime::on_buses(PERIOD),
            clock: Cell::default(),
            ppm,
        }
    }

    /// Its µs clock at `t` of the leader's.
    fn local(&self, t: u64) -> DeviceMicros<u64> {
        at(7_000_000 + t.wrapping_add_signed(t as i64 * self.ppm / 1_000_000))
    }

    /// Its shared time minus the leader's at `t`, `None` without the time.
    fn off(&self, t: u64) -> Option<i64> {
        let shown = self.clock.get().shared_at(self.local(t))?;
        Some(shown.raw() as i64 - (EPOCH + t) as i64)
    }

    /// Takes the copies of one sync: the bus of each, when it started there and its bytes.
    fn take(&mut self, copies: &[(usize, u64, [u8; 8])]) {
        let from = Source::Node(node(LEADER));
        let Some((_, start, first)) = copies.iter().min_by_key(|(_, start, _)| *start) else {
            return;
        };
        let now = self.local(start + 2_000);
        let mut clock = &self.clock;
        assert!(self.time.receive(now, from, None, first, &mut clock));
        for (bus, start, bytes) in copies {
            let stamp = self.local(*start);
            self.time
                .receive_copy(*bus, now, from, stamp, bytes, &mut clock);
        }
    }
}

/// A leader on `BUSES` buses, a follower on all of them and one on each alone.
struct World<const BUSES: usize> {
    leader: NodeTime<BUSES>,
    clock: Cell<SlewClock>,
    all: Follower<BUSES>,
    single: [Follower<1>; BUSES],
    t: u64,
    syncs: u64,
    /// The time of the follower on all buses may not move
    no_jumps: bool,
}

impl<const BUSES: usize> World<BUSES> {
    /// The leader sends its first sync at the next step.
    fn new() -> Self {
        World {
            leader: NodeTime::on_buses(PERIOD),
            clock: hosted(),
            all: Follower::new(40),
            single: core::array::from_fn(|bus| Follower::new(-30 * (bus as i64 + 1))),
            t: 0,
            syncs: 0,
            no_jumps: false,
        }
    }

    /// Sends one sync, which goes over each bus that `works` says.
    fn sync(&mut self, works: [bool; BUSES]) {
        let mut clock = &self.clock;
        let before = self.all.off(self.t);
        self.t += STEP;
        let out = self.leader.poll_each(at(self.t), candidate(), &mut clock);
        let Some(out) = out else {
            return;
        };
        self.syncs += 1;
        let mut copies = Vec::new();
        for (bus, bytes) in out.bytes.iter().enumerate() {
            assert!(is_sync(bytes));
            if !works[bus] {
                continue;
            }
            let start = self.t + wait(bus, self.syncs);
            self.leader
                .started_on(bus, out.mark, at(start), &&self.clock);
            copies.push((bus, start, *bytes));
            // a node of today on this bus alone
            let single = &mut self.single[bus];
            let mut clock = &single.clock;
            let (now, stamp) = (single.local(start + 130), single.local(start));
            let from = Source::Node(node(LEADER));
            assert!(
                single
                    .time
                    .receive(now, from, Some(stamp), bytes, &mut clock)
            );
        }
        self.all.take(&copies);
        if self.no_jumps
            && let (Some(before), Some(now)) = (before, self.all.off(self.t))
        {
            assert!((now - before).abs() <= 3, "{before} to {now} µs");
        }
    }

    fn run(&mut self, syncs: usize, works: [bool; BUSES]) {
        for _ in 0..syncs {
            self.sync(works);
        }
    }

    fn check_all(&self) {
        let off = self.all.off(self.t).expect("has the time");
        assert!(off.abs() <= 3, "{off} µs on {BUSES} buses");
    }

    /// Until the leader has sent for 5 s.
    fn started() -> Self {
        let mut world = Self::new();
        world.run(40, [true; BUSES]);
        assert!(world.leader.is_leader());
        world.check_all();
        world.no_jumps = true;
        world
    }
}

/// The time stays when a bus fails and when it comes back, whichever it is, and a node on one bus alone is as exact.
fn a_bus_fails_and_returns<const BUSES: usize>() {
    for failed in 0..BUSES {
        let mut world = World::<BUSES>::started();
        for single in &world.single {
            let off = single.off(world.t).expect("has the time");
            assert!(off.abs() <= 3, "{off} µs");
        }
        let left = core::array::from_fn(|bus| bus != failed);
        for _ in 0..80 {
            world.sync(left);
            world.check_all();
        }
        for _ in 0..80 {
            world.sync([true; BUSES]);
            world.check_all();
        }
        for (bus, single) in world.single.iter().enumerate() {
            let off = single.off(world.t).expect("has the time");
            assert!(off.abs() <= 3, "bus {bus}: {off} µs");
        }
        // and then on that bus alone
        let only = core::array::from_fn(|bus| bus == failed);
        for _ in 0..80 {
            world.sync(only);
            world.check_all();
        }
        assert_eq!(world.all.time.follows(), Some(node(LEADER)));
    }
}

#[test]
fn the_time_stays_when_a_bus_fails_and_returns() {
    a_bus_fails_and_returns::<2>();
    a_bus_fails_and_returns::<3>();
}

/// Every sync is lost on one bus or another, so that no bus brings many in a row.
#[test]
fn buses_that_lose_syncs_in_turn_give_the_time_together() {
    let mut world = World::<3>::started();
    for n in 0..200 {
        let gone = n / 2 % 3;
        world.sync(core::array::from_fn(|bus| bus != gone));
        world.check_all();
    }
}

/// The other copies of a sync may be read only with the next one.
#[test]
fn a_copy_read_late_fits() {
    let mut world = World::<2>::started();
    let mut late = None;
    for _ in 0..80 {
        world.t += STEP;
        world.syncs += 1;
        let mut clock = &world.clock;
        let out = world.leader.poll_each(at(world.t), candidate(), &mut clock);
        let out = out.expect("a sync is due");
        let starts = [0, 1].map(|bus| world.t + wait(bus, world.syncs));
        for (bus, start) in starts.into_iter().enumerate() {
            world
                .leader
                .started_on(bus, out.mark, at(start), &&world.clock);
        }
        let from = Source::Node(node(LEADER));
        let now = world.all.local(starts[0] + 200);
        let mut clock = &world.all.clock;
        let time = &mut world.all.time;
        assert!(time.receive(now, from, None, &out.bytes[0], &mut clock));
        if let Some((start, bytes)) = late.replace((starts[1], out.bytes[1])) {
            let stamp = world.all.local(start);
            let time = &mut world.all.time;
            time.receive_copy(1, now, from, stamp, &bytes, &mut clock);
        }
        let stamp = world.all.local(starts[0]);
        let time = &mut world.all.time;
        time.receive_copy(0, now, from, stamp, &out.bytes[0], &mut clock);
        world.check_all();
    }
}

/// Copies carry the start on their own bus, and nothing for a bus that did not send the sync before.
#[test]
fn each_copy_tells_the_start_on_its_own_bus() {
    let mut leader = TimeLeader::<3>::on_buses(PERIOD);
    let quality = Some(TimeQuality::HOST);
    assert_eq!(leader.poll_each(at(0), candidate(), quality), None);
    let first = leader.poll_each(at(5_000_000), candidate(), quality);
    let first = first.expect("nobody else has the time");
    assert!(first.iter().all(|sync| sync.prev.raw().value() == 0));
    let seq = first[0].seq.get().value();
    let asked = leader.poll_at(at(5_000_000));
    leader.started_on(0, seq, UnixMicros::from_raw(EPOCH + 10));
    assert_eq!(leader.poll_at(at(5_000_000)), asked, "bus 1 may still tell");
    leader.started_on(2, seq, UnixMicros::from_raw(EPOCH + 700));
    // a bus it does not have, and a sync of before
    leader.started_on(3, seq, UnixMicros::from_raw(EPOCH));
    leader.started_on(1, seq.wrapping_sub(1), UnixMicros::from_raw(EPOCH));
    let next = leader.poll_each(at(5_250_000), candidate(), quality);
    let next = next.expect("a sync is due");
    let started = next.map(|sync: TimeSync| sync.prev.raw().value());
    assert_eq!(started, [EPOCH + 10, 0, EPOCH + 700]);
    assert!(next.iter().all(|sync| sync.seq == next[0].seq));
}

/// A leader whose time steps is followed once three syncs told it, not once three copies did.
#[test]
fn copies_of_one_sync_are_one_doubt() {
    let mut world = World::<3>::started();
    let step = |world: &World<3>, by: u64| {
        let mut clock = SlewClock::new();
        let steer = Steer {
            local: at(world.t),
            shared: UnixMicros::from_raw(EPOCH + world.t + by),
            rate: Ppb::new(0),
            error: Micros::new(1),
            quality: TimeQuality::HOST,
        };
        assert!(clock.steer_from(TimeSource::Host, steer));
        world.clock.set(clock);
    };
    step(&world, 1_000_000);
    // the first sync after the step still tells a time from before it, and two are no proof
    world.run(3, [true; 3]);
    world.check_all();
    world.no_jumps = false;
    world.run(20, [true; 3]);
    let off = world.all.off(world.t).expect("has the time");
    assert!((999_997..=1_000_003).contains(&off), "{off} µs");
}

/// Syncs of a node that is not the leader followed give no time, on any bus.
#[test]
fn copies_of_another_leader_are_dropped() {
    let mut world = World::<2>::started();
    let before = world.all.clock.get();
    let far = {
        let mut other = World::<2>::started();
        let mut clock = &other.clock;
        let t = other.t + STEP;
        let out = other.leader.poll_each(at(t), candidate(), &mut clock);
        out.expect("a sync is due").bytes
    };
    let mut clock = &world.all.clock;
    for (bus, from) in [
        (0, Source::Node(node(9))),
        (1, Source::Node(node(9))),
        (7, Source::Node(node(LEADER))),
    ] {
        let (now, stamp) = (world.all.local(world.t), world.all.local(world.t));
        let time = &mut world.all.time;
        time.receive_copy(bus, now, from, stamp, &far[0], &mut clock);
    }
    assert_eq!(world.all.clock.get(), before);
}

/// What `d` sends at `now`.
fn sent(d: &mut NodeDiscovery<'_>, now: DeviceMicros<u64>) -> Vec<Vec<u8>> {
    let mut buf = [0; 128];
    core::iter::from_fn(|| d.poll_transmit(now, &mut buf).map(|t| t.bytes.to_vec())).collect()
}

fn heard(
    d: &mut NodeDiscovery<'_>,
    now: DeviceMicros<u64>,
    from: NodeId,
    bytes: &[u8],
) -> Option<Event> {
    match d.receive(now, Source::Node(from), bytes, || SharedTime::Free) {
        Taken::Mine(event) => event,
        Taken::NotMine => panic!("not discovery's: {bytes:02x?}"),
    }
}

/// Two buses that touch bring a node its own heartbeat back.
#[test]
fn an_own_copy_from_another_bus_is_no_conflict() {
    for kept in [KeptId::set(node(5)), KeptId::allocated(node(5))] {
        let mut d = NodeDiscovery::new(config(unique_id(7)), Some(kept), None, 7);
        sent(&mut d, ms(0));
        let mut heartbeats = 0;
        for _ in 0..20 {
            let now = d.poll_at();
            for bytes in sent(&mut d, now) {
                heartbeats += 1;
                let next = d.poll_at();
                // from both of the other buses
                for _ in 0..2 {
                    assert_eq!(heard(&mut d, now, node(5), &bytes), None);
                }
                assert_eq!(d.poll_at(), next, "no answer to itself");
            }
            assert_eq!(d.conflict(), None);
        }
        assert!(heartbeats >= 18, "{heartbeats}");
        assert_eq!(d.node(), Some(node(5)));
    }
}

/// Two boards with one id find each other by a second heartbeat: the copies of the first one move nobody.
#[test]
fn two_boards_with_one_id_are_a_conflict_on_several_buses() {
    for copies in [2, 3] {
        let boards = [7, 8].map(unique_id);
        let mut all = boards.map(|uid| {
            let mut d = NodeDiscovery::new(config(uid), Some(KeptId::set(node(5))), None, 7);
            sent(&mut d, ms(0));
            // both listened on a bus of their own, and use the id
            sent(&mut d, ms(3_000));
            assert_eq!(d.node(), Some(node(5)));
            d
        });
        let lower = boards[0].hash().0 < boards[1].hash().0;
        let (keeps, leaves) = if lower { (0, 1) } else { (1, 0) };
        let own_id = Event::OwnIdHeard(node(5));
        for (at, told) in [(4_100, own_id), (5_300, Event::IdConflict(node(5)))] {
            let beats = all
                .each_mut()
                .map(|d| sent(d, ms(at)).pop().expect("a heartbeat"));
            // the last copy comes late
            let late = |copy| ms(at + if copy + 1 == copies { 800 } else { 1 });
            let hear = |d: &mut NodeDiscovery<'_>, beat: &[u8]| {
                let heard = (0..copies).filter_map(|copy| heard(d, late(copy), node(5), beat));
                heard.collect::<Vec<_>>()
            };
            let events = hear(&mut all[leaves], &beats[keeps]);
            assert_eq!(events, [told], "told once");
            let events = hear(&mut all[keeps], &beats[leaves]);
            assert!(events.iter().all(|event| *event == own_id), "{events:?}");
            assert_eq!(all[keeps].node(), Some(node(5)));
        }
        assert_eq!(all[leaves].conflict(), Some(node(5)));
        assert_eq!(all[leaves].node(), None);
    }
}

/// One stray heartbeat moves no board, whatever id it has and however many buses bring it.
#[test]
fn the_copies_of_one_stray_heartbeat_move_nobody() {
    for kept in [KeptId::set(node(5)), KeptId::allocated(node(5))] {
        let [low, high] = {
            let mut boards = [7, 8].map(unique_id);
            boards.sort_by_key(|uid| uid.hash().0);
            boards
        };
        let mut stray = NodeDiscovery::new(config(low), Some(kept), None, 7);
        sent(&mut stray, ms(0));
        let stray = sent(&mut stray, ms(3_000)).pop().expect("a heartbeat");
        let mut d = NodeDiscovery::new(config(high), Some(kept), None, 7);
        sent(&mut d, ms(0));
        sent(&mut d, ms(3_000));
        let events = [4_100, 4_101, 4_900].map(|at| heard(&mut d, ms(at), node(5), &stray));
        assert_eq!(events, [Some(Event::OwnIdHeard(node(5))), None, None]);
        assert_eq!(d.node(), Some(node(5)));
        assert_eq!(d.own_id_heard().get(), 3, "it counts the frames");
    }
}

/// The first controller of a node runs at up to 1 Mbit/s, the second one at up to 500 kbit/s.
fn on_all_buses() -> NodeConfig<'static> {
    NodeConfig {
        can_run_at: |rates| {
            [1_000_000, 500_000]
                .iter()
                .all(|max| rates.nominal.get() <= *max)
        },
        ..config(unique_id(7))
    }
}

/// Bit rates that one of the controllers can't run at are refused for all.
#[test]
fn a_bit_rate_is_for_all_buses_or_refused() {
    let host = Source::Node(HOST);
    let locked = |t: u64| SharedTime::Locked(UnixMicros::from_raw(t));
    for (rate, is_taken) in [(1_000_000, false), (500_000, true)] {
        let kept = Some(KeptId::allocated(node(5)));
        let mut d = NodeDiscovery::new(on_all_buses(), kept, None, 7);
        sent(&mut d, ms(0));
        let rates = BusBitRates {
            nominal: BitRate::new(rate),
            data: None,
        };
        let mut buf = [0; 96];
        let t = UnixMicros::from_raw(10_000_000);
        let stage = request::switch_bit_rate_at(UNib32(4), t, rates, &mut buf);
        let taken = d.receive(ms(1), host, stage.expect("it fits"), || locked(9_000_000));
        assert_eq!(taken, Taken::Mine(None));
        let answers = sent(&mut d, ms(1));
        let answer = ChorusMessage::from_ww_bytes(&answers[0]).unwrap();
        match (is_taken, &answer) {
            (true, ChorusMessage::Value { .. }) => {}
            (false, ChorusMessage::Refused { error, .. }) => {
                let error = format!("{error:?}");
                assert!(error.contains("bit rate not supported"), "{error}");
            }
            _ => panic!("{answer:?}"),
        }
        let commit = ww_chorus::ww_chorus_api::SwitchStep::Commit;
        let step = request::switch_step(UNib32(5), t, commit, &mut buf).expect("it fits");
        assert_eq!(heard(&mut d, ms(2), HOST, step), None);
        // one event for all controllers
        let event = d.due(ms(1_000), locked(10_000_000));
        assert_eq!(event, is_taken.then_some(Event::TryBitRate(rates)));
        assert_eq!(d.due(ms(1_001), locked(10_001_000)), None);
    }
}
