//! The bus's time without a medium: nodes with crystals of their own on a bus that loses, delays and repeats syncs.

use ww_chorus::ChorusMessage;
use ww_chorus::discovery::Source;
use ww_chorus::time::{
    BoundedClock, BusClock, Candidate, HOLD, Lead, Leaders, Leadership, NodeTime, PERIOD,
    RefusedStep, Steer, TAKEOVER, TimeLeader, TimeSource,
};
use ww_chorus::wire_weaver::prelude::*;
use ww_chorus::wire_weaver::shrink_wrap::un::{U4, U23, U52};
use ww_chorus::ww_chorus_api::{
    ApiHashBits, Health, Heartbeat, Mode, NodeId, TimeQuality, TimeSync, TimeSyncSeq, UidHash,
    Uptime,
};
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Millis, Nanos, Ppb};

/// UTC at the start of a test.
const EPOCH: u64 = 1_798_000_000_000_000;

/// The step of the simulation, in ns.
const STEP: u64 = 1_000_000;

/// A second, in ns.
const SECOND: u64 = 1_000_000_000;

/// A frame of 8 bytes at 1 Mbit/s.
const FRAME: u64 = 130_000;

/// A board's shared clock, and how often the bus steered it.
struct Shared(BoundedClock, u32);

impl BusClock for Shared {
    const IS_BOUNDED: bool = true;

    fn source(&self, now: DeviceMicros<u64>) -> Option<TimeSource> {
        self.0.source(now)
    }

    fn line_at(&self, local: DeviceMicros<u64>) -> Option<UnixMicros<u64>> {
        self.0.line_at(local)
    }

    fn steer(&mut self, steer: Steer) {
        self.1 += u32::from(self.0.steer_from(TimeSource::Bus, steer));
    }

    fn lead(&mut self, lead: Option<Lead>) {
        self.0.lead(lead);
    }

    fn doubt(&mut self, off: Micros<u32>) {
        self.0.doubt(off);
    }

    fn overhear(&mut self, steer: Steer) {
        self.0.overhear(steer);
    }
}

struct Board {
    id: u8,
    time: NodeTime,
    clock: Shared,
    /// The source that steers its clock each second, a sync line or a host, and how many µs it is wrong
    own: Option<(TimeSource, i64)>,
    /// How fast its crystal runs, in ppm
    ppm: i32,
    /// Its µs clock at the start
    boot: u64,
    /// ns a frame takes to it
    delay: u64,
    on: bool,
    steers: u32,
    /// The hash of its unique id, which it tells in a heartbeat a second. `None` for a board without heartbeats
    uid: Option<u16>,
}

impl Board {
    fn new(id: u8, ppm: i32) -> Self {
        Board {
            id,
            time: NodeTime::new(PERIOD),
            clock: Shared(BoundedClock::new(), 0),
            own: None,
            ppm,
            boot: u64::from(id) * 7_777_777,
            delay: 0,
            on: true,
            steers: 0,
            uid: None,
        }
    }

    fn with_uid(mut self, uid: u16) -> Self {
        self.uid = Some(uid);
        self
    }

    fn with_leadership(mut self, leadership: Leadership) -> Self {
        self.time.set_leadership(leadership);
        self
    }

    fn candidate(&self) -> Candidate {
        Candidate {
            node: node(self.id),
            uid_hash: self.uid.map(UidHash),
        }
    }

    /// Its clock starts with UTC, `off` µs wrong, from `source`.
    fn with_time(mut self, source: TimeSource, off: i64) -> Self {
        self.set_time(source, off);
        self
    }

    fn set_time(&mut self, source: TimeSource, off: i64) {
        self.clock = Shared(BoundedClock::new(), 0);
        self.own = Some((source, off));
    }

    /// A point from its own source at each full second, and at once for a clock without the time.
    fn steer_own(&mut self, t: u64) {
        let Some((source, off)) = self.own else {
            return;
        };
        if !t.is_multiple_of(SECOND) && self.shown_off(t).is_some() {
            return;
        }
        // at a full second its clock shows a full µs
        let seconds = t / SECOND;
        let shared = EPOCH + seconds * 1_000_000;
        let steer = Steer {
            local: DeviceMicros::from_raw(
                self.boot + seconds * 1_000_000_u64.wrapping_add_signed(self.ppm.into()),
            ),
            shared: UnixMicros::from_raw(shared.wrapping_add_signed(off)),
            rate: Ppb::new(-self.ppm * 1000),
            error: Micros::new(1),
            quality: match source {
                TimeSource::Line => TimeQuality::LINE,
                _ => TimeQuality::HOST,
            },
        };
        self.clock.0.steer_from(source, steer);
    }

    /// Its µs clock at `t` ns of the simulation.
    fn local(&self, t: u64) -> DeviceMicros<u64> {
        let passed = t as f64 * (1.0 + f64::from(self.ppm) * 1e-6) / 1000.0;
        DeviceMicros::from_raw(self.boot + passed as u64)
    }

    /// Shared time it shows at `t` minus UTC, in µs.
    fn off(&self, t: u64) -> i64 {
        self.shown_off(t).expect("has the time")
    }

    /// [Self::off], `None` without the time.
    fn shown_off(&self, t: u64) -> Option<i64> {
        let shown = self.clock.0.shared_at(self.local(t))?;
        Some(shown.raw() as i64 - (EPOCH + t / 1000) as i64)
    }
}

/// What the bus does to the sync with this count, sent by a node: `None` loses it, else the RX stamp's error in ns.
type Fault = fn(u32) -> Option<i64>;

struct Bus {
    boards: Vec<Board>,
    t: u64,
    syncs: u32,
    fault: Fault,
    /// The boards on one part of a split bus, by id; the others are on the other part
    split: Option<Vec<u8>>,
    /// Checks at each step that no board's shared time jumped
    no_jumps: bool,
}

impl Bus {
    fn new(boards: Vec<Board>) -> Self {
        Bus {
            boards,
            t: 0,
            syncs: 0,
            fault: |_| Some(0),
            split: None,
            no_jumps: false,
        }
    }

    /// Whether a frame of board `a` reaches board `b`.
    fn joined(&self, a: u8, b: u8) -> bool {
        let split = self.split.as_ref();
        split.is_none_or(|part| part.contains(&a) == part.contains(&b))
    }

    fn run(&mut self, seconds: f64) {
        let end = self.t + (seconds * 1e9) as u64;
        while self.t < end {
            let t = self.t;
            let before: Vec<_> = self.boards.iter().map(|board| board.shown_off(t)).collect();
            self.t += STEP;
            for board in self.boards.iter_mut().filter(|board| board.on) {
                board.steer_own(self.t);
            }
            for i in 0..self.boards.len() {
                self.heartbeat(i);
                self.poll(i);
            }
            for (board, before) in self.boards.iter().zip(before) {
                if self.no_jumps
                    && let (Some(before), Some(now)) = (before, board.shown_off(self.t))
                {
                    // 5 µs of slew, and the steps of the clocks
                    let moved = now - before;
                    assert!(moved.abs() <= 8, "board {} by {moved} µs", board.id);
                }
            }
        }
    }

    /// The heartbeat of board `i`, once a second for each at a time of its own.
    fn heartbeat(&mut self, i: usize) {
        let board = &self.boards[i];
        let due = self.t / STEP % 1000 == u64::from(board.id) * 97 % 1000;
        let Some(uid) = board.uid.filter(|_| due && board.on) else {
            return;
        };
        let message = ChorusMessage::Heartbeat(Heartbeat {
            fixed: false,
            uptime: Uptime::new(U23::new(1).unwrap()),
            health: Health::Nominal,
            mode: Mode::Operational,
            uid_hash: UidHash(uid),
            api_hash: ApiHashBits(0),
        });
        let mut buf = [0; 8];
        let bytes = message.to_ww_bytes(&mut buf).unwrap();
        let id = board.id;
        for j in 0..self.boards.len() {
            if j == i || !self.boards[j].on || !self.joined(id, self.boards[j].id) {
                continue;
            }
            let other = &mut self.boards[j];
            let now = other.local(self.t);
            let from = Source::Node(node(id));
            let time = &mut other.time;
            assert!(!time.receive(now, from, None, bytes, &mut other.clock));
        }
    }

    fn poll(&mut self, i: usize) {
        let board = &mut self.boards[i];
        let now = board.local(self.t);
        if !board.on {
            return;
        }
        let own = Some(board.candidate());
        let mut buf = [0; 8];
        let Some(sync) = board
            .time
            .poll_transmit(now, own, &mut board.clock, &mut buf)
        else {
            return;
        };
        let (mark, bytes) = (sync.mark, sync.bytes.to_vec());
        // it waits for the bus, for another time each
        let start = self.t + 20_000 + u64::from(self.syncs * 37 % 11) * 13_370;
        let id = board.id;
        let from = Source::Node(node(id));
        let started = board.local(start);
        board.time.started(mark, started, &board.clock);
        self.syncs += 1;
        let Some(error) = (self.fault)(self.syncs) else {
            return;
        };
        for j in 0..self.boards.len() {
            if j == i || !self.boards[j].on || !self.joined(id, self.boards[j].id) {
                continue;
            }
            let other = &mut self.boards[j];
            let stamp = other.local((start + other.delay).wrapping_add_signed(error));
            let now = other.local(start + other.delay + FRAME);
            let before = other.clock.1;
            assert!(
                other
                    .time
                    .receive(now, from, Some(stamp), &bytes, &mut other.clock)
            );
            other.steers += other.clock.1 - before;
        }
    }

    fn leaders(&self) -> Vec<u8> {
        let on = self.boards.iter().filter(|board| board.on);
        on.filter(|board| board.time.is_leader())
            .map(|board| board.id)
            .collect()
    }

    /// The largest error of the boards' shared times now, in µs.
    fn worst(&self) -> i64 {
        let on = self.boards.iter().filter(|board| board.on);
        on.map(|board| board.off(self.t).abs()).max().unwrap()
    }
}

fn node(id: u8) -> NodeId {
    NodeId(UNib32(u32::from(id)))
}

/// A board without heartbeats.
fn candidate(id: u8) -> Candidate {
    Candidate {
        node: node(id),
        uid_hash: None,
    }
}

#[test]
fn drifting_nodes_agree_within_two_microseconds() {
    let mut bus = Bus::new(vec![
        Board::new(1, 30).with_time(TimeSource::Host, 0),
        Board::new(2, -40),
        Board::new(9, 100),
    ]);
    // the leader starts after 3.12 s of silence, a node has a line 1 s later
    bus.run(3.0);
    assert!(bus.leaders().is_empty());
    bus.run(2.2);
    assert_eq!(bus.leaders(), [1]);
    assert_eq!(bus.boards[2].time.follows(), Some(node(1)));
    for _ in 0..200 {
        bus.run(0.1);
        assert!(bus.worst() <= 3, "{} µs after {} ns", bus.worst(), bus.t);
    }
    // with a full window
    for _ in 0..200 {
        bus.run(0.1);
        assert!(bus.worst() <= 2, "{} µs after {} ns", bus.worst(), bus.t);
    }
}

#[test]
fn lost_and_late_syncs_dont_move_a_node() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0).with_time(TimeSource::Host, 0),
        Board::new(2, 50),
    ]);
    bus.run(10.0);
    // every third is lost, every seventh stamp is read a counter wrap late
    bus.fault = |n| match n {
        n if n.is_multiple_of(3) => None,
        n if n.is_multiple_of(7) => Some(65_536_000),
        _ => Some(0),
    };
    for _ in 0..300 {
        bus.run(0.1);
        assert!(bus.worst() <= 3, "{} µs after {} ns", bus.worst(), bus.t);
    }
    assert!(bus.boards[1].steers > 30);
}

#[test]
fn a_late_stamp_among_the_first_is_dropped() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0).with_time(TimeSource::Host, 0),
        Board::new(2, 50),
    ]);
    bus.fault = |n| Some(if n == 3 { 65_536_000 } else { 0 });
    bus.run(8.0);
    assert!(bus.worst() <= 3, "{} µs", bus.worst());
}

#[test]
fn the_delay_is_taken_off() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0).with_time(TimeSource::Host, 0),
        Board::new(2, 10),
    ]);
    // far more than a cable has, to see it
    bus.boards[1].delay = 20_000;
    bus.run(10.0);
    let off = bus.boards[1].off(bus.t);
    assert!((-22..=-18).contains(&off), "{off} µs");
    bus.boards[1].time.set_delay(Nanos::new(20_000));
    bus.run(10.0);
    assert!(bus.worst() <= 2, "{} µs", bus.worst());
}

#[test]
fn a_follower_carries_the_time_on_and_gives_it_back() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0).with_time(TimeSource::Host, 0),
        Board::new(2, 50),
        Board::new(3, -50),
    ]);
    bus.run(10.0);
    bus.boards[0].on = false;
    bus.run(3.5);
    assert_eq!(bus.leaders(), [2]);
    bus.run(20.0);
    assert_eq!(bus.leaders(), [2]);
    assert_eq!(bus.boards[2].time.follows(), Some(node(2)));
    // the rate it knew holds the time, and the two agree
    assert!(bus.worst() <= 25, "{} µs", bus.worst());
    let apart = bus.boards[1].off(bus.t) - bus.boards[2].off(bus.t);
    assert!(apart.abs() <= 2, "{apart} µs");
    // the host starts again: its clock is better, it needs no silence but takes over only after a while
    bus.no_jumps = true;
    bus.boards[0] = Board::new(1, 0).with_time(TimeSource::Host, 0);
    bus.run(4.5);
    assert_eq!(bus.leaders(), [2]);
    bus.run(1.0);
    assert_eq!(bus.leaders(), [1]);
    bus.run(5.0);
    assert!(bus.worst() <= 3, "{} µs", bus.worst());
}

#[test]
fn a_host_that_comes_back_steers_a_board_that_followed() {
    // the leader itself, and a board that follows it
    for steered in [1, 2] {
        let mut bus = Bus::new(vec![
            Board::new(1, 0).with_time(TimeSource::Host, 0),
            Board::new(2, 50),
            Board::new(3, -50),
        ]);
        bus.run(10.0);
        bus.boards[0].on = false;
        bus.run(5.0);
        assert_eq!(bus.leaders(), [2]);
        bus.no_jumps = true;
        bus.boards[steered].own = Some((TimeSource::Host, 200));
        bus.run(2.0);
        let board = &bus.boards[steered];
        let source = board.clock.source(board.local(bus.t));
        assert_eq!(source, Some(TimeSource::Host));
        bus.run(8.0);
        assert_eq!(bus.leaders(), [bus.boards[steered].id]);
        for board in &bus.boards[1..] {
            let off = board.off(bus.t);
            assert!((197..=203).contains(&off), "board {} {off} µs", board.id);
        }
    }
}

#[test]
fn a_stepped_leader_is_followed_after_three_syncs() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0).with_time(TimeSource::Host, 0),
        Board::new(2, 50),
    ]);
    bus.run(10.0);
    bus.boards[0] = Board::new(1, 0).with_time(TimeSource::Host, 0);
    bus.boards[0].set_time(TimeSource::Host, 1_000_000);
    // the same leader restarted: it listens first, the other takes over, and gives the bus back
    bus.run(11.0);
    assert_eq!(bus.leaders(), [1]);
    let off = bus.boards[1].off(bus.t);
    assert!((999_997..=1_000_003).contains(&off), "{off} µs");
    // it steps while it sends
    bus.boards[0].set_time(TimeSource::Host, 0);
    bus.run(2.0);
    assert_eq!(bus.leaders(), [1]);
    assert!(bus.worst() <= 3, "{} µs", bus.worst());
}

#[test]
fn a_leader_that_slews_tells_the_line_it_goes_to() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0).with_time(TimeSource::Host, 0),
        Board::new(2, 50),
    ]);
    bus.run(10.0);
    // a sync line locks, 100 ms away: 20 s of slew
    bus.no_jumps = true;
    bus.boards[1].own = Some((TimeSource::Line, 100_000));
    bus.run(7.0);
    assert_eq!(bus.leaders(), [2]);
    // a board that boots meanwhile
    bus.boards.push(Board::new(3, -30));
    bus.run(3.0);
    assert!(bus.boards[1].off(bus.t) < 60_000, "it still slews");
    for _ in 0..30 {
        let off = bus.boards[2].off(bus.t);
        assert!((99_997..=100_003).contains(&off), "{off} µs");
        bus.run(1.0);
    }
    for board in &bus.boards {
        let off = board.off(bus.t);
        assert!((99_997..=100_003).contains(&off), "{} {off} µs", board.id);
    }
}

#[test]
fn a_wrong_rate_is_learned_again() {
    // the leader's time runs 0.5 % fast for 10 s, and then right
    let shared = |i: u64| EPOCH + i * 250_000 + i.min(40) * 1250;
    let local = |i: u64| DeviceMicros::from_raw(1_000_000 + i * 250_000);
    let mut time = NodeTime::new(PERIOD);
    let mut clock = Shared(BoundedClock::new(), 0);
    let mut buf = [0; 8];
    for i in 1..=80 {
        let sync = TimeSync {
            seq: TimeSyncSeq::new(U4::new((i % 16) as u8).unwrap()),
            quality: TimeQuality::HOST,
            prev: UnixMicros::from_raw(U52::new(shared(i - 1)).unwrap()),
        };
        let message = ChorusMessage::TimeSync(sync);
        let bytes = message.to_ww_bytes(&mut buf).unwrap();
        let from = Source::Node(node(1));
        assert!(time.receive(local(i), from, Some(local(i)), bytes, &mut clock));
        if i == 40 || i == 80 {
            let shown = clock.0.shared_at(local(i)).expect("has the time").raw();
            let off = shown.abs_diff(shared(i));
            assert!(off <= 2, "{off} µs after sync {i}");
        }
    }
}

#[test]
fn a_better_clock_takes_over_and_an_equal_one_waits() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0).with_time(TimeSource::Host, 0),
        Board::new(2, 5).with_time(TimeSource::Host, 0),
        Board::new(7, 5),
    ]);
    bus.boards[0].on = false;
    bus.run(4.0);
    assert_eq!(bus.leaders(), [2]);
    // a lower id with an equal clock
    bus.boards[0].on = true;
    bus.run(8.0);
    assert_eq!(bus.leaders(), [2]);
    // a sync line locks
    bus.boards[2] = Board::new(7, 5).with_time(TimeSource::Line, 0);
    bus.run(4.5);
    assert_eq!(bus.leaders(), [2]);
    bus.run(1.5);
    assert_eq!(bus.leaders(), [7]);
    assert_eq!(bus.boards[0].time.follows(), Some(node(7)));
}

#[test]
fn without_the_time_or_an_id_nobody_sends() {
    let mut bus = Bus::new(vec![Board::new(1, 0), Board::new(2, 0)]);
    bus.run(10.0);
    assert_eq!(bus.syncs, 0);

    let mut leader = TimeLeader::new(PERIOD);
    let at = |s: u64| DeviceMicros::from_raw(s * 1_000_000);
    let host = Some(TimeQuality::HOST);
    assert_eq!(leader.poll(at(0), None, host), None);
    assert_eq!(leader.poll(at(10), None, host), None);
    assert_eq!(leader.poll_at(at(10)), at(11));
    // its id comes: the bus was silent for long
    let first = leader
        .poll(at(10), Some(candidate(5)), host)
        .expect("leader");
    assert_eq!(first.prev.raw().value(), 0);
    // one sync late: its time isn't that of the sync before the next
    leader.started(first.seq.get().value() + 1, UnixMicros::from_raw(EPOCH));
    let next = leader
        .poll(at(11), Some(candidate(5)), host)
        .expect("leader");
    assert_eq!(next.prev.raw().value(), 0);
    leader.started(next.seq.get().value(), UnixMicros::from_raw(EPOCH));
    let next = leader
        .poll(at(12), Some(candidate(5)), host)
        .expect("leader");
    assert_eq!(next.prev.raw().value(), EPOCH);
    // its id goes, and it is silent
    assert_eq!(leader.poll(at(13), None, host), None);
    assert!(!leader.is_leader());
}

#[test]
fn a_period_is_ten_to_one_a_second() {
    let quality = Some(TimeQuality::HOST);
    for (period, us) in [
        (1, 100_000),
        (100, 100_000),
        (400, 400_000),
        (9999, 1_000_000),
    ] {
        let mut leader = TimeLeader::new(Millis::new(period));
        let own = Some(candidate(1));
        leader.poll(DeviceMicros::from_raw(0), own, quality);
        let start = DeviceMicros::from_raw(3_121_000);
        let first = leader.poll(start, own, quality).expect("leader");
        leader.started(first.seq.get().value(), UnixMicros::from_raw(EPOCH));
        assert_eq!(leader.poll_at(start).raw(), start.raw() + us);
    }
}

#[test]
fn the_lowest_unique_id_takes_over_in_time_when_the_leader_leaves() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0)
            .with_time(TimeSource::Host, 0)
            .with_uid(0x4000),
        Board::new(2, 50).with_uid(0xffff),
        Board::new(3, -50).with_uid(0x0001),
        Board::new(4, 20).with_uid(0x8000),
    ]);
    bus.run(20.0);
    assert_eq!(bus.leaders(), [1]);
    bus.no_jumps = true;
    bus.boards[0].on = false;
    let left = bus.t;
    while bus.leaders().is_empty() {
        bus.run(0.001);
    }
    let silent = (bus.t - left) / 1000;
    assert!(silent <= u64::from(TAKEOVER.get()), "{silent} µs");
    assert_eq!(bus.leaders(), [3]);
    bus.run(30.0);
    assert_eq!(bus.leaders(), [3]);
    let offs: Vec<_> = bus.boards[1..].iter().map(|b| b.off(bus.t)).collect();
    let apart = offs.iter().max().unwrap() - offs.iter().min().unwrap();
    assert!(apart <= 3, "{offs:?} µs");
}

#[test]
fn no_standby_waits_longer_than_stated() {
    let wait = |uid_hash, id: u8| {
        let mut leader = TimeLeader::new(PERIOD);
        let own = Some(Candidate {
            node: node(id),
            uid_hash,
        });
        let quality = Some(TimeQuality::WORST);
        let mut now = DeviceMicros::from_raw(0);
        while leader.poll(now, own, quality).is_none() {
            now = leader.poll_at(now);
        }
        now.raw()
    };
    let longest = u64::from(TAKEOVER.get());
    assert_eq!(wait(Some(UidHash(0xffff)), 1), longest);
    assert_eq!(wait(None, 63), longest);
    assert!(wait(Some(UidHash(1)), 63) < wait(None, 1));
}

#[test]
fn two_leaders_of_a_joined_bus_become_one_without_a_jump() {
    let mut bus = Bus::new(vec![
        Board::new(1, 10)
            .with_time(TimeSource::Host, 0)
            .with_uid(0x9000),
        Board::new(2, -10)
            .with_time(TimeSource::Host, 300)
            .with_uid(0x1000),
        Board::new(3, 40).with_uid(0x0001),
        Board::new(4, -40),
    ]);
    bus.split = Some(vec![1, 3]);
    bus.run(12.0);
    assert_eq!(bus.leaders(), [1, 2]);
    assert_eq!(bus.boards[2].time.follows(), Some(node(1)));
    assert_eq!(bus.boards[3].time.follows(), Some(node(2)));
    assert!(bus.boards[2].off(bus.t).abs() <= 3);

    bus.no_jumps = true;
    bus.split = None;
    // the heartbeats tell which unique id is the lower one
    bus.run(1.5);
    assert_eq!(bus.leaders(), [2]);
    for i in [0, 2, 3] {
        assert_eq!(bus.boards[i].time.follows(), Some(node(2)));
    }
    bus.run(5.0);
    assert_eq!(bus.leaders(), [2]);
    for board in &bus.boards {
        let off = board.off(bus.t);
        assert!((297..=303).contains(&off), "board {} {off} µs", board.id);
    }

    // split again: the part without a leader gets one, and gives way to the better one
    bus.split = Some(vec![1, 3]);
    bus.run(6.0);
    assert_eq!(bus.leaders(), [2, 3]);
    bus.split = None;
    bus.run(1.0);
    assert_eq!(bus.leaders(), [2]);
}

#[test]
fn a_clock_that_comes_and_goes_does_not_move_the_leader() {
    let mut bus = Bus::new(vec![
        Board::new(1, 5)
            .with_time(TimeSource::Host, 0)
            .with_uid(0x2000),
        Board::new(2, 20).with_uid(0x3000),
        Board::new(7, -5).with_uid(0x1000),
    ]);
    bus.run(10.0);
    assert_eq!(bus.leaders(), [1]);
    bus.no_jumps = true;
    let mut takeovers = 0;
    for _ in 0..12 {
        // its sync line locks for 6 s, and counts for the holdover after that
        bus.boards[2].own = Some((TimeSource::Line, 0));
        for step in 0..300 {
            if step == 60 {
                bus.boards[2].own = None;
            }
            let was = bus.boards[2].time.is_leader();
            bus.run(0.1);
            takeovers += u32::from(!was && bus.boards[2].time.is_leader());
        }
        assert_eq!(bus.leaders(), [1]);
    }
    assert_eq!(takeovers, 2);
    // it stays: the next time it has to hold four times as long, from its first point a second later on
    bus.boards[2].own = Some((TimeSource::Line, 0));
    let hold = f64::from(HOLD.get()) / 1e6;
    bus.run(4.0 * hold + 0.5);
    assert_eq!(bus.leaders(), [1]);
    bus.run(1.0);
    assert_eq!(bus.leaders(), [7]);
}

/// Polls `leader` each 100 ms from `from` to `to`, in ms, while node 9 sends syncs of `theirs`. Tells when it
/// was leader first.
fn hold_against(
    leader: &mut TimeLeader,
    (from, to): (u64, u64),
    quality: Option<TimeQuality>,
    theirs: Option<TimeQuality>,
) -> Option<u64> {
    let own = Some(candidate(1));
    let mut first = None;
    for ms in (from..to).step_by(100) {
        let now = DeviceMicros::from_raw(ms * 1000);
        if let Some(theirs) = theirs {
            let sync = TimeSync {
                seq: TimeSyncSeq::new(U4::new(0).unwrap()),
                quality: theirs,
                prev: UnixMicros::from_raw(U52::new(0).unwrap()),
            };
            leader.receive(now, own, quality, node(9), &sync);
        }
        leader.poll(now, own, quality);
        if leader.is_leader() {
            first = first.or(Some(ms));
        }
    }
    first
}

#[test]
fn a_minute_as_the_leader_makes_the_hold_short_again() {
    let (line, host) = (Some(TimeQuality::LINE), Some(TimeQuality::HOST));
    let mut leader = TimeLeader::new(PERIOD);
    // it takes over and loses its clock soon after, twice
    assert_eq!(
        hold_against(&mut leader, (0, 6_000), line, host),
        Some(5_000)
    );
    assert_eq!(hold_against(&mut leader, (6_000, 7_000), None, host), None);
    let first = hold_against(&mut leader, (7_000, 18_000), line, host);
    assert_eq!(first, Some(17_000));
    assert_eq!(
        hold_against(&mut leader, (18_000, 19_000), None, host),
        None
    );
    // the other leader goes, and it is the leader for longer than a minute
    let first = hold_against(&mut leader, (19_000, 90_000), line, None);
    assert!(first.is_some_and(|first| first < 23_000), "{first:?}");
    assert_eq!(
        hold_against(&mut leader, (90_000, 91_000), None, host),
        None
    );
    let first = hold_against(&mut leader, (91_000, 100_000), line, host);
    assert_eq!(first, Some(96_000));
}

#[test]
fn a_leader_that_gives_way_with_a_good_clock_keeps_its_hold() {
    let mut leader = TimeLeader::new(PERIOD);
    let (host, worst) = (Some(TimeQuality::HOST), Some(TimeQuality::WORST));
    let first = hold_against(&mut leader, (0, 6_000), host, worst);
    assert_eq!(first, Some(5_000));
    let line = Some(TimeQuality::LINE);
    assert_eq!(hold_against(&mut leader, (6_000, 7_000), host, line), None);
    let first = hold_against(&mut leader, (7_000, 13_000), host, worst);
    assert_eq!(first, Some(12_000));
}

#[test]
fn a_leader_whose_sync_line_goes_leaves_the_bus_to_a_host() {
    let mut bus = Bus::new(vec![
        Board::new(1, 5).with_time(TimeSource::Line, 0),
        Board::new(2, 20),
        Board::new(3, -5).with_time(TimeSource::Host, 0),
    ]);
    bus.run(10.0);
    assert_eq!(bus.leaders(), [1]);
    bus.no_jumps = true;
    bus.boards[0].own = None;
    // the holdover, and the hold of the host's board
    bus.run(15.0);
    assert_eq!(bus.leaders(), [1]);
    bus.run(2.5);
    assert_eq!(bus.leaders(), [3]);
}

#[test]
fn a_board_that_carries_the_time_of_a_sync_line_leaves_the_bus_to_a_host() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0).with_time(TimeSource::Line, 0),
        Board::new(2, 5),
        Board::new(3, -5).with_time(TimeSource::Host, 0),
    ]);
    bus.run(10.0);
    bus.no_jumps = true;
    bus.boards[0].on = false;
    bus.run(9.0);
    assert_eq!(bus.leaders(), [2]);
    bus.run(8.5);
    assert_eq!(bus.leaders(), [3]);
}

#[test]
fn an_explicit_leader_wins_and_one_set_to_never_stays_silent() {
    let mut bus = Bus::new(vec![
        Board::new(1, 5).with_time(TimeSource::Line, 0),
        Board::new(5, -5)
            .with_time(TimeSource::Host, 200)
            .with_leadership(Leadership::Explicit),
        Board::new(6, 0)
            .with_time(TimeSource::Line, 0)
            .with_leadership(Leadership::Never),
    ]);
    bus.boards[1].on = false;
    bus.run(4.0);
    assert_eq!(bus.leaders(), [1]);
    bus.no_jumps = true;
    bus.boards[1].on = true;
    bus.run(4.5);
    assert_eq!(bus.leaders(), [1]);
    bus.run(1.0);
    assert_eq!(bus.leaders(), [5]);
    // it kept the time of its host
    assert!((198..=202).contains(&bus.boards[1].off(bus.t)));

    // it leaves: whoever is left goes on, but for the one that never may
    bus.boards[1].on = false;
    bus.run(4.0);
    assert_eq!(bus.leaders(), [1]);
    bus.boards[0].on = false;
    bus.run(10.0);
    assert!(bus.leaders().is_empty());
}

/// A leader that knows the unique ids `known`.
fn leader_of(own: Candidate, known: &[(u8, u16)]) -> TimeLeader {
    let mut leader = TimeLeader::new(PERIOD);
    for (id, uid) in known {
        leader.heartbeat(node(*id), UidHash(*uid));
    }
    let quality = Some(TimeQuality::HOST);
    leader.poll(DeviceMicros::from_raw(0), Some(own), quality);
    let start = DeviceMicros::from_raw(5_000_000);
    assert!(leader.poll(start, Some(own), quality).is_some());
    leader
}

#[test]
fn two_leaders_never_both_stop() {
    let quality = TimeQuality::HOST;
    let now = DeviceMicros::from_raw(5_100_000);
    let sync = TimeSync {
        seq: TimeSyncSeq::new(U4::new(0).unwrap()),
        quality,
        prev: UnixMicros::from_raw(U52::new(0).unwrap()),
    };
    let uids = [None, Some(0x1000), Some(0x1000), Some(0x9000)];
    for (uid_a, uid_b) in uids.iter().flat_map(|a| uids.iter().map(move |b| (*a, *b))) {
        // what each heard of the other
        for heard in 0..4 {
            let (a, b) = (1, 2);
            let of = |id, uid: Option<u16>| Candidate {
                node: node(id),
                uid_hash: uid.map(UidHash),
            };
            let known = |id, uid: Option<u16>, heard: bool| -> Vec<(u8, u16)> {
                uid.filter(|_| heard)
                    .map(|uid| (id, uid))
                    .into_iter()
                    .collect()
            };
            let mut one = leader_of(of(a, uid_a), &known(b, uid_b, heard & 1 != 0));
            let mut two = leader_of(of(b, uid_b), &known(a, uid_a, heard & 2 != 0));
            one.receive(now, Some(of(a, uid_a)), Some(quality), node(b), &sync);
            two.receive(now, Some(of(b, uid_b)), Some(quality), node(a), &sync);
            let leaders = [one.is_leader(), two.is_leader()];
            assert_ne!(leaders, [false, false], "{uid_a:?} {uid_b:?} {heard}");
            if heard == 3 {
                assert_ne!(leaders, [true, true], "{uid_a:?} {uid_b:?}");
            }
        }
    }
}

/// How far the boards that have a bound are from each other, and what their bounds allow, at each ms of `seconds`. The
/// largest bound at the end.
fn check_bounds(bus: &mut Bus, seconds: u32) -> Option<u32> {
    let mut last = None;
    for _ in 0..seconds * 1000 {
        bus.run(0.001);
        let on = bus.boards.iter().filter(|board| board.on);
        let shown: Vec<_> = on
            .map(|board| {
                let reading = board.clock.0.read(board.local(bus.t))?;
                let utc = EPOCH + bus.t / 1000;
                let off = reading.shared.raw().wrapping_sub(utc) as i64;
                Some((board.id, off, reading.bound.get()))
            })
            .collect();
        let known = shown.iter().flatten();
        for (a, a_off, a_bound) in known.clone() {
            for (b, b_off, b_bound) in known.clone() {
                // 2 µs for the clocks' whole µs
                let allowed = i64::from(a_bound + b_bound) + 2;
                let apart = (a_off - b_off).abs();
                assert!(
                    apart <= allowed,
                    "{a} and {b} are {apart} µs apart, not {allowed}, at {} ms",
                    bus.t / STEP
                );
            }
        }
        let bounds: Option<Vec<u32>> = shown.iter().map(|shown| Some(shown.as_ref()?.2)).collect();
        last = bounds.and_then(|bounds| bounds.into_iter().max());
    }
    last
}

#[test]
fn the_bounds_hold_when_a_leader_with_another_time_takes_over() {
    let mut bus = Bus::new(vec![
        Board::new(1, 50).with_time(TimeSource::Host, 0),
        Board::new(2, -50),
        Board::new(3, 20),
        Board::new(4, 0).with_time(TimeSource::Line, 1_000),
    ]);
    bus.boards[3].on = false;
    let settled = check_bounds(&mut bus, 8).expect("all have the time");
    assert!(settled <= 20, "{settled} µs is too far for slots");
    bus.boards[3].on = true;
    let settled = check_bounds(&mut bus, 20).expect("all have the time");
    assert_eq!(bus.leaders(), [4]);
    assert!(settled <= 20, "{settled} µs is too far for slots");
    assert!(bus.worst() >= 995, "all follow the new leader");
}

#[test]
fn the_bounds_hold_when_a_follower_carries_the_time_on() {
    let mut bus = Bus::new(vec![
        Board::new(1, 50).with_time(TimeSource::Host, 0),
        Board::new(2, -50),
        Board::new(3, 20),
    ]);
    check_bounds(&mut bus, 6);
    bus.boards[0].on = false;
    // far longer than a node keeps a time without a leader
    let settled = check_bounds(&mut bus, 25).expect("the new leader needs no source");
    assert_eq!(bus.leaders(), [2]);
    assert!(settled <= 20, "{settled} µs is too far for slots");
}

#[test]
fn the_bounds_hold_when_the_leader_restarts_with_another_time() {
    let mut bus = Bus::new(vec![
        Board::new(1, 50).with_time(TimeSource::Host, 0),
        Board::new(2, -50)
            .with_uid(2)
            .with_leadership(Leadership::Never),
        Board::new(3, 20)
            .with_uid(3)
            .with_leadership(Leadership::Never),
    ]);
    let settled = check_bounds(&mut bus, 8).expect("all have the time");
    assert!(settled <= 20, "{settled} µs is too far for slots");
    // no other node takes over: it hears no sync, and its host tells another time than the one it gave the others
    let leader = &mut bus.boards[0];
    leader.time = NodeTime::new(PERIOD);
    leader.set_time(TimeSource::Host, 100);
    let settled = check_bounds(&mut bus, 20).expect("all have the time");
    assert_eq!(bus.leaders(), [1]);
    assert!(settled <= 20, "{settled} µs is too far for slots");
}

/// The bound a node with slots leaves them above, in µs.
const SLOTS_BOUND: u32 = 20;

/// The limit of the boards below.
const STEP_MAX: Micros<u32> = Micros::new(1000);

impl Board {
    fn with_leaders(mut self, ids: &[u8]) -> Self {
        let ids: Vec<NodeId> = ids.iter().map(|id| node(*id)).collect();
        self.time
            .set_leaders(Leaders::only(&ids).expect("node ids of CAN"));
        self
    }

    /// Only follows, and takes no step over [STEP_MAX].
    fn with_step_max(mut self) -> Self {
        self.time.set_leadership(Leadership::Never);
        self.time.set_step_max(Some(STEP_MAX));
        self
    }

    /// Whether it may send in its slots at `t`.
    fn is_in_slots(&self, t: u64) -> bool {
        let reading = self.clock.0.read(self.local(t));
        reading.is_some_and(|reading| reading.bound.get() <= SLOTS_BOUND)
    }

    /// Its time is `off` µs from UTC at `t`, and it is in its slots.
    fn assert_settled(&self, t: u64, off: i64) {
        let shown = self.off(t);
        assert!((shown - off).abs() <= 5, "{shown} µs, not {off}");
        assert_eq!(self.time.refused_step(), None);
        assert!(self.is_in_slots(t), "out of its slots");
    }

    /// It keeps UTC against `leader`, whose time is `off` µs wrong.
    fn assert_refuses(&self, t: u64, leader: u8, off: u32) {
        let shown = self.off(t);
        assert!(shown.abs() <= 10, "moved by {shown} µs");
        let Some(RefusedStep {
            leader: from,
            off: by,
        }) = self.time.refused_step()
        else {
            panic!("refuses nothing");
        };
        assert_eq!(from, node(leader));
        assert!(by.get().abs_diff(off) <= 10, "{by:?}, not {off} µs");
        assert!(!self.is_in_slots(t), "the others may have taken it");
    }
}

#[test]
fn a_wrong_leader_with_the_best_quality_moves_no_clock_with_a_list() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0)
            .with_time(TimeSource::Host, 0)
            .with_leaders(&[1, 2]),
        Board::new(2, 50).with_leaders(&[1, 2]),
        Board::new(3, -50),
        Board::new(4, 20)
            .with_time(TimeSource::Line, 1_000_000)
            .with_leadership(Leadership::Explicit),
    ]);
    bus.boards[3].on = false;
    bus.run(10.0);
    let refused = |bus: &Bus| {
        let board = &bus.boards[1];
        board.time.refused_leader(board.local(bus.t))
    };
    assert_eq!(refused(&bus), None);
    bus.boards[3].on = true;
    for _ in 0..200 {
        bus.run(0.1);
        for board in &bus.boards[..2] {
            let off = board.off(bus.t);
            assert!(off.abs() <= 3, "board {} by {off} µs", board.id);
        }
    }
    assert_eq!(bus.leaders(), [1, 4]);
    assert_eq!(bus.boards[1].time.follows(), Some(node(1)));
    assert_eq!(refused(&bus), Some(node(4)));
    // the one without a list, as before
    assert_eq!(bus.boards[2].time.follows(), Some(node(4)));

    // the listed leader goes: the standby of the list carries its time on beside the wrong one
    bus.boards[0].on = false;
    bus.run(5.0);
    assert_eq!(bus.leaders(), [2, 4]);
    assert!(bus.boards[1].off(bus.t).abs() <= 10);
    // the wrong one goes, and the note of it
    bus.boards[3].on = false;
    bus.run(3.5);
    assert_eq!(refused(&bus), None);
}

#[test]
fn a_step_over_the_limit_is_refused_until_it_is_taken_back_or_accepted() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0).with_time(TimeSource::Host, 0),
        Board::new(2, 50).with_step_max(),
        Board::new(3, -50).with_leadership(Leadership::Never),
    ]);
    bus.run(10.0);
    bus.boards[1].assert_settled(bus.t, 0);
    let step = |bus: &mut Bus, off: i64| {
        bus.boards[0].set_time(TimeSource::Host, off);
        bus.run(5.0);
        assert_eq!(bus.leaders(), [1]);
    };
    step(&mut bus, 500_000);
    bus.boards[1].assert_refuses(bus.t, 1, 500_000);
    bus.boards[2].assert_settled(bus.t, 500_000);

    // it steps back
    step(&mut bus, 0);
    bus.boards[1].assert_settled(bus.t, 0);
    // a step below the limit is taken as without one
    step(&mut bus, 800);
    bus.boards[1].assert_settled(bus.t, 800);
    step(&mut bus, 0);
    bus.boards[1].assert_settled(bus.t, 0);

    step(&mut bus, 500_000);
    bus.boards[1].assert_refuses(bus.t, 1, 500_000);
    let now = bus.boards[1].local(bus.t);
    bus.boards[1].time.accept_step(now);
    bus.run(5.0);
    bus.boards[1].assert_settled(bus.t, 500_000);
    // that was for one step
    step(&mut bus, 1_000_000);
    let refused = bus.boards[1].time.refused_step().expect("the next step");
    assert!(refused.off.get().abs_diff(500_000) <= 10, "{refused:?}");
}

#[test]
fn a_refused_leader_gets_no_step_through_by_a_worse_quality_in_between() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0).with_time(TimeSource::Line, 0),
        Board::new(2, 50).with_step_max(),
    ]);
    bus.run(10.0);
    bus.boards[1].assert_settled(bus.t, 0);
    for source in [TimeSource::Line, TimeSource::Host, TimeSource::Line] {
        bus.boards[0].set_time(source, 500_000);
        for _ in 0..50 {
            bus.run(0.1);
            let off = bus.boards[1].off(bus.t);
            assert!(off.abs() <= 10, "moved by {off} µs with {source:?}");
        }
        assert_eq!(bus.leaders(), [1]);
        bus.boards[1].assert_refuses(bus.t, 1, 500_000);
    }
}

#[test]
fn another_leader_gives_its_time_after_the_one_before_lost_its_source() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0)
            .with_time(TimeSource::Host, 0)
            .with_leadership(Leadership::Explicit),
        Board::new(2, 50).with_step_max(),
        Board::new(3, 20).with_time(TimeSource::Line, 200_000),
    ]);
    bus.boards[2].on = false;
    bus.run(10.0);
    bus.boards[1].assert_settled(bus.t, 0);
    // still there, and worse than before
    bus.boards[0].time.set_leadership(Leadership::Auto);
    bus.boards[2].on = true;
    bus.run(20.0);
    assert_eq!(bus.leaders(), [3]);
    bus.boards[1].assert_settled(bus.t, 200_000);
}

#[test]
fn a_leader_that_displaces_another_steps_no_clock_over_the_limit() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0).with_time(TimeSource::Host, 0),
        Board::new(2, 50).with_step_max(),
        Board::new(4, 20).with_time(TimeSource::Line, 200_000),
    ]);
    bus.boards[2].on = false;
    bus.run(10.0);
    let keeps_its_time = |bus: &mut Bus, seconds: u32| {
        for _ in 0..seconds * 10 {
            bus.run(0.1);
            let off = bus.boards[1].off(bus.t);
            assert!(off.abs() <= 10, "moved by {off} µs");
        }
    };
    bus.boards[2].on = true;
    keeps_its_time(&mut bus, 12);
    assert_eq!(bus.leaders(), [4]);
    bus.boards[1].assert_refuses(bus.t, 4, 200_000);

    // it goes: the first board carries the wrong time on, a real takeover. The silence before it ends the refusal, or
    // the bus could stay without the time for good
    bus.boards[2].on = false;
    keeps_its_time(&mut bus, 2);
    bus.run(6.0);
    assert_eq!(bus.leaders(), [1]);
    assert_eq!(bus.boards[1].time.refused_step(), None);
    let off = bus.boards[1].off(bus.t);
    assert!((off - 200_000).abs() <= 10, "{off} µs");
    // then the first board has its host's time again, and gives that
    bus.run(60.0);
    assert_eq!(bus.leaders(), [1]);
    bus.boards[1].assert_settled(bus.t, 0);
}

#[test]
fn the_limit_keeps_no_node_out_of_its_slots_after_a_real_takeover() {
    // the standby's host tells another time: it carries the old one on first, then gives its own
    let mut bus = Bus::new(vec![
        Board::new(1, 0).with_time(TimeSource::Host, 0),
        Board::new(2, 50).with_step_max(),
        Board::new(3, -20).with_time(TimeSource::Host, 100_000),
    ]);
    bus.run(10.0);
    assert_eq!(bus.leaders(), [1]);
    bus.boards[0].on = false;
    bus.run(50.0);
    assert_eq!(bus.leaders(), [3]);
    bus.boards[1].assert_settled(bus.t, 100_000);

    // the leader restarts with another time, and nobody else takes over
    let leader = &mut bus.boards[2];
    leader.time = NodeTime::new(PERIOD);
    leader.set_time(TimeSource::Host, 0);
    bus.run(40.0);
    assert_eq!(bus.leaders(), [3]);
    bus.boards[1].assert_settled(bus.t, 0);
}

#[test]
fn the_limit_keeps_no_node_out_of_its_slots_after_it_was_away() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0).with_time(TimeSource::Host, 0),
        Board::new(2, 50).with_step_max(),
    ]);
    bus.run(10.0);
    // off the bus for longer than it keeps the bus's time, and the time steps meanwhile
    bus.split = Some(vec![2]);
    bus.run(5.0);
    bus.boards[0].set_time(TimeSource::Host, 50_000);
    bus.run(10.0);
    assert!(!bus.boards[1].is_in_slots(bus.t));
    bus.split = None;
    bus.run(20.0);
    bus.boards[1].assert_settled(bus.t, 50_000);
}
