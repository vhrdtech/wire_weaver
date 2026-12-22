//! The bus's time without a medium: nodes with crystals of their own on a bus that loses, delays and repeats syncs.

use ww_chorus::discovery::Source;
use ww_chorus::time::{BusClock, NodeTime, PERIOD, Steer, TimeMaster, TimeSource};
use ww_chorus::wire_weaver::prelude::*;
use ww_chorus::ww_chorus_api::{NodeId, TimeQuality};
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Millis, Nanos, Ppb};

/// UTC at the start of a test.
const EPOCH: u64 = 1_798_000_000_000_000;

/// The step of the simulation, in ns.
const STEP: u64 = 1_000_000;

/// A frame of 8 bytes at 1 Mbit/s.
const FRAME: u64 = 130_000;

/// A shared clock that takes each point at once.
struct Shared {
    source: Option<TimeSource>,
    line: Option<Steer>,
}

impl BusClock for Shared {
    fn source(&self) -> Option<TimeSource> {
        self.source
    }

    fn shared_at(&self, local: DeviceMicros<u64>) -> Option<UnixMicros<u64>> {
        let line = self.line?;
        let passed = local.raw() as i64 - line.local.raw() as i64;
        let ahead = passed as f64 * (1.0 + f64::from(line.rate.get()) * 1e-9);
        Some(UnixMicros::from_raw(
            (line.shared.raw() as i64 + ahead.round() as i64) as u64,
        ))
    }

    fn steer(&mut self, steer: Steer) {
        if self.source != Some(TimeSource::Line) {
            self.source = Some(TimeSource::Bus);
            self.line = Some(steer);
        }
    }
}

struct Board {
    id: u8,
    time: NodeTime,
    clock: Shared,
    /// How fast its crystal runs, in ppm
    ppm: f64,
    /// Its µs clock at the start
    boot: u64,
    /// ns a frame takes to it
    delay: u64,
    on: bool,
    steers: u32,
}

impl Board {
    fn new(id: u8, ppm: f64) -> Self {
        Board {
            id,
            time: NodeTime::new(PERIOD),
            clock: Shared {
                source: None,
                line: None,
            },
            ppm,
            boot: u64::from(id) * 7_777_777,
            delay: 0,
            on: true,
            steers: 0,
        }
    }

    /// Its clock has UTC, `off` µs wrong, from `source`.
    fn with_time(mut self, source: TimeSource, off: i64) -> Self {
        self.clock = Shared {
            source: Some(source),
            line: Some(Steer {
                local: self.local(0),
                shared: UnixMicros::from_raw(EPOCH.wrapping_add_signed(off)),
                rate: Ppb::new((-self.ppm * 1000.0) as i32),
                error: Micros::new(1),
            }),
        };
        self
    }

    /// Its µs clock at `t` ns of the simulation.
    fn local(&self, t: u64) -> DeviceMicros<u64> {
        let passed = t as f64 * (1.0 + self.ppm * 1e-6) / 1000.0;
        DeviceMicros::from_raw(self.boot + passed as u64)
    }

    /// Shared time it shows at `t` minus UTC, in µs.
    fn off(&self, t: u64) -> i64 {
        let shown = self.clock.shared_at(self.local(t)).expect("has the time");
        shown.raw() as i64 - (EPOCH + t / 1000) as i64
    }
}

/// What the bus does to the sync with this count, sent by a node: `None` loses it, else the RX stamp's error in ns.
type Fault = fn(u32) -> Option<i64>;

struct Bus {
    boards: Vec<Board>,
    t: u64,
    syncs: u32,
    fault: Fault,
}

impl Bus {
    fn new(boards: Vec<Board>) -> Self {
        Bus {
            boards,
            t: 0,
            syncs: 0,
            fault: |_| Some(0),
        }
    }

    fn run(&mut self, seconds: f64) {
        let end = self.t + (seconds * 1e9) as u64;
        while self.t < end {
            self.t += STEP;
            for i in 0..self.boards.len() {
                self.poll(i);
            }
        }
    }

    fn poll(&mut self, i: usize) {
        let board = &mut self.boards[i];
        let now = board.local(self.t);
        if !board.on {
            return;
        }
        let own = Some(node(board.id));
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
        let from = Source::Node(node(board.id));
        let started = board.local(start);
        board.time.started(mark, started, &board.clock);
        self.syncs += 1;
        let Some(error) = (self.fault)(self.syncs) else {
            return;
        };
        for (j, other) in self.boards.iter_mut().enumerate() {
            if j == i || !other.on {
                continue;
            }
            let stamp = other.local((start + other.delay).wrapping_add_signed(error));
            let now = other.local(start + other.delay + FRAME);
            let before = other.clock.line;
            assert!(
                other
                    .time
                    .receive(now, from, Some(stamp), &bytes, &mut other.clock)
            );
            other.steers += u32::from(other.clock.line != before);
        }
    }

    fn masters(&self) -> Vec<u8> {
        let on = self.boards.iter().filter(|board| board.on);
        on.filter(|board| board.time.is_master())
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

#[test]
fn drifting_nodes_agree_within_two_microseconds() {
    let mut bus = Bus::new(vec![
        Board::new(1, 30.0).with_time(TimeSource::Host, 0),
        Board::new(2, -40.0),
        Board::new(9, 100.0),
    ]);
    // the master starts after 3.02 s of silence, a node has a line 1 s later
    bus.run(3.0);
    assert!(bus.masters().is_empty());
    bus.run(2.2);
    assert_eq!(bus.masters(), [1]);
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
        Board::new(1, 0.0).with_time(TimeSource::Host, 0),
        Board::new(2, 50.0),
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
        Board::new(1, 0.0).with_time(TimeSource::Host, 0),
        Board::new(2, 50.0),
    ]);
    bus.fault = |n| Some(if n == 3 { 65_536_000 } else { 0 });
    bus.run(8.0);
    assert!(bus.worst() <= 3, "{} µs", bus.worst());
}

#[test]
fn the_delay_is_taken_off() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0.0).with_time(TimeSource::Host, 0),
        Board::new(2, 10.0),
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
        Board::new(1, 0.0).with_time(TimeSource::Host, 0),
        Board::new(2, 50.0),
        Board::new(3, -50.0),
    ]);
    bus.run(10.0);
    bus.boards[0].on = false;
    bus.run(3.5);
    assert_eq!(bus.masters(), [2]);
    bus.run(20.0);
    assert_eq!(bus.masters(), [2]);
    assert_eq!(bus.boards[2].time.follows(), Some(node(2)));
    // the rate it knew holds the time, and the two agree
    assert!(bus.worst() <= 25, "{} µs", bus.worst());
    let apart = bus.boards[1].off(bus.t) - bus.boards[2].off(bus.t);
    assert!(apart.abs() <= 2, "{apart} µs");
    // the host is back: its clock is better, it needs no silence
    bus.boards[0].on = true;
    bus.run(1.5);
    assert_eq!(bus.masters(), [1]);
    bus.run(5.0);
    assert!(bus.worst() <= 3, "{} µs", bus.worst());
}

#[test]
fn a_stepped_master_is_followed_after_three_syncs() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0.0).with_time(TimeSource::Host, 0),
        Board::new(2, 50.0),
    ]);
    bus.run(10.0);
    bus.boards[0] = Board::new(1, 0.0).with_time(TimeSource::Host, 0);
    if let Some(line) = &mut bus.boards[0].clock.line {
        line.shared = UnixMicros::from_raw(EPOCH + 1_000_000);
    }
    // the same master restarted: it listens first, and starts as the bus is silent
    bus.run(5.5);
    assert_eq!(bus.masters(), [1]);
    let off = bus.boards[1].off(bus.t);
    assert!((999_997..=1_000_003).contains(&off), "{off} µs");
    // it steps while it sends
    if let Some(line) = &mut bus.boards[0].clock.line {
        line.shared = UnixMicros::from_raw(EPOCH);
    }
    bus.run(1.5);
    assert_eq!(bus.masters(), [1]);
    assert!(bus.worst() <= 3, "{} µs", bus.worst());
}

#[test]
fn a_better_clock_takes_over_and_an_equal_one_waits() {
    let mut bus = Bus::new(vec![
        Board::new(1, 0.0).with_time(TimeSource::Host, 0),
        Board::new(2, 5.0).with_time(TimeSource::Host, 0),
        Board::new(7, 5.0),
    ]);
    bus.boards[0].on = false;
    bus.run(4.0);
    assert_eq!(bus.masters(), [2]);
    // a lower id with an equal clock
    bus.boards[0].on = true;
    bus.run(8.0);
    assert_eq!(bus.masters(), [2]);
    // a sync line locks
    bus.boards[2] = Board::new(7, 5.0).with_time(TimeSource::Line, 0);
    bus.run(1.5);
    assert_eq!(bus.masters(), [7]);
    assert_eq!(bus.boards[0].time.follows(), Some(node(7)));
}

#[test]
fn without_the_time_or_an_id_nobody_sends() {
    let mut bus = Bus::new(vec![Board::new(1, 0.0), Board::new(2, 0.0)]);
    bus.run(10.0);
    assert_eq!(bus.syncs, 0);

    let mut master = TimeMaster::new(PERIOD);
    let at = |s: u64| DeviceMicros::from_raw(s * 1_000_000);
    let host = Some(TimeQuality::HOST);
    assert_eq!(master.poll(at(0), None, host), None);
    assert_eq!(master.poll(at(10), None, host), None);
    assert_eq!(master.poll_at(at(10), None), at(11));
    // its id comes: the bus was silent for long
    let first = master.poll(at(10), Some(node(5)), host).expect("master");
    assert_eq!(first.prev.raw().value(), 0);
    // one sync late: its time isn't that of the sync before the next
    master.started(first.seq.get().value() + 1, UnixMicros::from_raw(EPOCH));
    let next = master.poll(at(11), Some(node(5)), host).expect("master");
    assert_eq!(next.prev.raw().value(), 0);
    master.started(next.seq.get().value(), UnixMicros::from_raw(EPOCH));
    let next = master.poll(at(12), Some(node(5)), host).expect("master");
    assert_eq!(next.prev.raw().value(), EPOCH);
    // its id goes, and it is silent
    assert_eq!(master.poll(at(13), None, host), None);
    assert!(!master.is_master());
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
        let mut master = TimeMaster::new(Millis::new(period));
        let own = Some(node(1));
        master.poll(DeviceMicros::from_raw(0), own, quality);
        let start = DeviceMicros::from_raw(3_020_000);
        let first = master.poll(start, own, quality).expect("master");
        master.started(first.seq.get().value(), UnixMicros::from_raw(EPOCH));
        assert_eq!(master.poll_at(start, own).raw(), start.raw() + us);
    }
}
