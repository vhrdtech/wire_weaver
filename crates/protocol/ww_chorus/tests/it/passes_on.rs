//! The bus's time where the leader is not on every bus (TR-49): nodes on several buses pass it on, without a medium.

use std::cell::Cell;

use ww_chorus::discovery::Source;
use ww_chorus::time::{
    Candidate, NodeTime, PERIOD, SILENCE, SYNC_LEN, SlewClock, Steer, TAKEOVER, TimeSource,
};
use ww_chorus::ww_chorus_api::TimeQuality;
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Ppb};

use crate::discovery::node;

/// UTC at the start of a test, in µs.
const EPOCH: u64 = 1_798_000_000_000_000;
/// A step of the simulation, in µs.
const TICK: u64 = 1_000;
const SECOND: u64 = 1_000_000;
/// The longest time between two syncs of a leader or a node that passes them on, in µs.
const PAUSE: u64 = 2 * PERIOD.get() as u64 * 1_000;

fn at(us: u64) -> DeviceMicros<u64> {
    DeviceMicros::from_raw(us)
}

/// A sync on its way: when it started on each bus it went out on, and the bytes there.
struct Sent {
    from: usize,
    copies: Vec<(usize, u64, [u8; SYNC_LEN])>,
}

/// A node's time on any number of buses.
trait Time {
    fn heard_on(&mut self, bus: usize, now: DeviceMicros<u64>);
    fn receive(
        &mut self,
        now: DeviceMicros<u64>,
        from: Source,
        copies: &[(usize, DeviceMicros<u64>, [u8; SYNC_LEN])],
        clock: &Cell<SlewClock>,
    );
    fn poll(
        &mut self,
        now: DeviceMicros<u64>,
        own: Candidate,
        clock: &Cell<SlewClock>,
    ) -> Option<(u8, Vec<[u8; SYNC_LEN]>)>;
    fn started_on(&mut self, bus: usize, mark: u8, at: DeviceMicros<u64>, clock: &Cell<SlewClock>);
    fn poll_at(&self, now: DeviceMicros<u64>) -> DeviceMicros<u64>;
    fn is_leader(&self) -> bool;
    fn passes_on(&self) -> bool;
    fn follows(&self) -> Option<u32>;
}

impl<const BUSES: usize> Time for NodeTime<BUSES> {
    fn heard_on(&mut self, bus: usize, now: DeviceMicros<u64>) {
        NodeTime::heard_on(self, bus, now);
    }

    fn receive(
        &mut self,
        now: DeviceMicros<u64>,
        from: Source,
        copies: &[(usize, DeviceMicros<u64>, [u8; SYNC_LEN])],
        mut clock: &Cell<SlewClock>,
    ) {
        let Some((_, _, first)) = copies.iter().min_by_key(|(_, stamp, _)| stamp.raw()) else {
            return;
        };
        assert!(NodeTime::receive(self, now, from, None, first, &mut clock));
        for (bus, stamp, bytes) in copies {
            self.receive_copy(*bus, now, from, *stamp, bytes, &mut clock);
        }
    }

    fn poll(
        &mut self,
        now: DeviceMicros<u64>,
        own: Candidate,
        mut clock: &Cell<SlewClock>,
    ) -> Option<(u8, Vec<[u8; SYNC_LEN]>)> {
        let out = self.poll_each(now, Some(own), &mut clock)?;
        Some((out.mark, out.bytes.to_vec()))
    }

    fn started_on(&mut self, bus: usize, mark: u8, at: DeviceMicros<u64>, clock: &Cell<SlewClock>) {
        NodeTime::started_on(self, bus, mark, at, &clock);
    }

    fn poll_at(&self, now: DeviceMicros<u64>) -> DeviceMicros<u64> {
        NodeTime::poll_at(self, now)
    }

    fn is_leader(&self) -> bool {
        NodeTime::is_leader(self)
    }

    fn passes_on(&self) -> bool {
        NodeTime::passes_on(self)
    }

    fn follows(&self) -> Option<u32> {
        NodeTime::follows(self).map(|node| node.0.0)
    }
}

/// A board on the buses `on` of the world.
struct Board {
    id: u32,
    time: Box<dyn Time>,
    on: Vec<usize>,
    /// By place in `on`
    is_connected: Vec<bool>,
    clock: Cell<SlewClock>,
    ppm: i64,
    /// Where its clock has the time from by itself, and how far that is off in µs
    source: Option<(TimeSource, i64)>,
    is_on: bool,
    poll_at: u64,
    /// The syncs it sent
    syncs: usize,
}

impl Board {
    fn new<const BUSES: usize>(id: u32, on: [usize; BUSES], ppm: i64) -> Self {
        Board {
            id,
            time: Box::new(NodeTime::<BUSES>::on_buses(PERIOD)),
            on: on.to_vec(),
            is_connected: vec![true; BUSES],
            clock: Cell::default(),
            ppm,
            source: None,
            is_on: true,
            poll_at: 0,
            syncs: 0,
        }
    }

    fn with_source(mut self, source: TimeSource, off: i64) -> Self {
        self.source = Some((source, off));
        self
    }

    /// Its µs clock at `t`.
    fn local(&self, t: u64) -> DeviceMicros<u64> {
        at(7_000_000 + t.wrapping_add_signed(t as i64 * self.ppm / 1_000_000))
    }

    /// Its shared time minus UTC at `t`.
    fn off(&self, t: u64) -> i64 {
        let shown = self.clock.get().shared_at(self.local(t));
        let shown = shown.unwrap_or_else(|| panic!("node {} has no time", self.id));
        shown.raw() as i64 - (EPOCH + t) as i64
    }

    fn steer(&mut self, t: u64) {
        let Some((source, off)) = self.source else {
            return;
        };
        let quality = match source {
            TimeSource::Line => TimeQuality::LINE,
            _ => TimeQuality::HOST,
        };
        let steer = Steer {
            local: self.local(t),
            shared: UnixMicros::from_raw((EPOCH + t).wrapping_add_signed(off)),
            rate: Ppb::new(-self.ppm as i32 * 1_000),
            error: Micros::new(1),
            quality,
        };
        let mut clock = self.clock.get();
        clock.steer_from(source, steer);
        self.clock.set(clock);
    }

    fn sends(&self) -> bool {
        self.is_on && (self.time.is_leader() || self.time.passes_on())
    }

    /// The buses of the world it reaches, with its own numbers of them.
    fn reaches(&self, works: &[bool]) -> Vec<(usize, usize)> {
        let on = self.on.iter().copied().enumerate();
        let on = on.filter(|(own, bus)| self.is_on && self.is_connected[*own] && works[*bus]);
        on.collect()
    }
}

struct World {
    boards: Vec<Board>,
    /// By bus
    works: Vec<bool>,
    /// By bus, when the last sync went over it
    synced_at: Vec<u64>,
    /// By bus, the longest time without a sync since [World::watch]
    pause: Vec<u64>,
    t: u64,
    sent: Vec<Sent>,
}

impl World {
    fn new(buses: usize, boards: Vec<Board>) -> Self {
        World {
            boards,
            works: vec![true; buses],
            synced_at: vec![0; buses],
            pause: vec![0; buses],
            t: 0,
            sent: vec![],
        }
    }

    fn board(&mut self, id: u32) -> &mut Board {
        let board = self.boards.iter_mut().find(|board| board.id == id);
        board.expect("a board of the world")
    }

    /// Measures the pauses and counts the syncs from now on.
    fn watch(&mut self) {
        self.synced_at.fill(self.t);
        self.pause.fill(0);
        for board in &mut self.boards {
            board.syncs = 0;
        }
    }

    fn tick(&mut self) {
        self.t += TICK;
        let t = self.t;
        if t % SECOND == TICK {
            self.boards.iter_mut().for_each(|board| board.steer(t));
        }
        for from in 0..self.boards.len() {
            // a heartbeat, each at another time
            if t % SECOND == (from as u64 * 37 + 5) * TICK {
                self.note_heard(from);
            }
        }
        for sent in std::mem::take(&mut self.sent) {
            self.note_heard(sent.from);
            self.deliver(&sent);
        }
        for from in 0..self.boards.len() {
            self.poll(from);
        }
        for (pause, synced_at) in self.pause.iter_mut().zip(&self.synced_at) {
            *pause = (*pause).max(t - synced_at);
        }
        self.check_no_circle();
    }

    /// All boards that share a bus with `from` heard it there.
    fn note_heard(&mut self, from: usize) {
        let buses = self.boards[from].reaches(&self.works);
        for (n, board) in self.boards.iter_mut().enumerate() {
            let now = board.local(self.t);
            for (own, bus) in board.reaches(&self.works) {
                if n != from && buses.iter().any(|(_, other)| *other == bus) {
                    board.time.heard_on(own, now);
                    board.poll_at = 0;
                }
            }
        }
    }

    fn deliver(&mut self, sent: &Sent) {
        let from = Source::Node(node(self.boards[sent.from].id));
        for (n, board) in self.boards.iter_mut().enumerate() {
            if n == sent.from {
                continue;
            }
            let mut copies = Vec::new();
            for (own, bus) in board.reaches(&self.works) {
                let copy = sent.copies.iter().find(|(other, ..)| *other == bus);
                copies.extend(copy.map(|(_, start, bytes)| (own, board.local(*start), *bytes)));
            }
            let now = board.local(self.t);
            board.time.receive(now, from, &copies, &board.clock);
            board.poll_at = 0;
        }
    }

    fn poll(&mut self, from: usize) {
        let board = &mut self.boards[from];
        let now = board.local(self.t);
        if !board.is_on || now.raw() < board.poll_at {
            return;
        }
        let own = Candidate {
            node: node(board.id),
            uid_hash: None,
        };
        if let Some((mark, bytes)) = board.time.poll(now, own, &board.clock) {
            board.syncs += 1;
            let mut copies = Vec::new();
            for (own, bus) in board.reaches(&self.works) {
                // other traffic holds it up, another time on each bus
                let start = self.t + 20 + (board.syncs * 37 + bus * 53) as u64 % 11 * 47;
                let stamp = board.local(start);
                board.time.started_on(own, mark, stamp, &board.clock);
                copies.push((bus, start, bytes[own]));
                self.synced_at[bus] = self.t;
            }
            self.sent.push(Sent { from, copies });
        }
        board.poll_at = board.time.poll_at(now).raw();
    }

    /// Of the nodes that send, none has its time from itself.
    fn check_no_circle(&self) {
        for board in self.boards.iter().filter(|board| board.sends()) {
            let mut source = board;
            for _ in 0..self.boards.len() {
                let id = source.time.follows();
                let next = self.boards.iter().find(|board| Some(board.id) == id);
                match next.filter(|next| next.sends()) {
                    Some(next) => source = next,
                    None => break,
                }
                assert_ne!(source.id, board.id, "a circle at {} µs", self.t);
            }
        }
    }

    fn run(&mut self, seconds: u64) {
        for _ in 0..seconds * SECOND / TICK {
            self.tick();
        }
    }

    /// Runs as [World::run], and the time of each board stays within `limit` µs of UTC plus `off`.
    fn run_close(&mut self, seconds: u64, off: i64, limit: i64) {
        for _ in 0..seconds * 10 {
            for _ in 0..SECOND / TICK / 10 {
                self.tick();
            }
            self.check_close(off, limit);
        }
    }

    fn check_close(&self, off: i64, limit: i64) {
        for board in self.boards.iter().filter(|board| board.is_on) {
            let is_off = board.off(self.t) - off;
            let (id, t) = (board.id, self.t);
            assert!(is_off.abs() <= limit, "node {id}: {is_off} µs at {t} µs");
        }
    }

    fn check_pauses(&self, limit: u64) {
        for (bus, pause) in self.pause.iter().enumerate() {
            assert!(*pause <= limit, "{pause} µs without a sync on bus {bus}");
        }
    }

    /// The time of board `id` minus UTC.
    fn off(&self, id: u32) -> i64 {
        let board = self.boards.iter().find(|board| board.id == id);
        board.expect("a board of the world").off(self.t)
    }

    fn leaders(&self) -> Vec<u32> {
        let boards = self.boards.iter();
        let leaders = boards.filter(|board| board.is_on && board.time.is_leader());
        leaders.map(|board| board.id).collect()
    }

    fn passing_on(&self) -> Vec<u32> {
        let boards = self.boards.iter();
        let passing = boards.filter(|board| board.is_on && board.time.passes_on());
        passing.map(|board| board.id).collect()
    }
}

/// The time stays this close through a node that passes it on, in µs: each fit and each µs stamp adds a little.
const CLOSE: i64 = 10;

/// The node ids of the boards that are on one bus alone: 10 for bus 0, 11 for bus 1.
fn single(bus: usize) -> u32 {
    10 + bus as u32
}

/// Two boards on all buses, the first with a host's time, and one on each bus alone.
fn all_and_singles<const BUSES: usize>() -> World {
    let all = core::array::from_fn(|bus| bus);
    let mut boards = vec![
        Board::new::<BUSES>(1, all, 20).with_source(TimeSource::Host, 0),
        Board::new::<BUSES>(2, all, -30),
    ];
    boards.extend((0..BUSES).map(|bus| Board::new(single(bus), [bus], 10 * bus as i64 - 40)));
    World::new(BUSES, boards)
}

/// A better clock on one bus takes the bus over from the leader, which goes on for the other buses. When it is gone,
/// another node does.
fn a_leader_gives_way_on_one_bus<const BUSES: usize>() {
    let mut world = all_and_singles::<BUSES>();
    world.run(10);
    assert_eq!(world.leaders(), [1]);
    assert_eq!(world.passing_on(), [0; 0], "all buses have a leader");
    let better = single(BUSES - 1);
    world.board(better).source = Some((TimeSource::Line, 2_000));
    world.watch();
    world.run(20);
    assert_eq!(world.leaders(), [better]);
    assert_eq!(world.passing_on(), [1]);
    world.check_pauses(PAUSE);
    world.run_close(10, 2_000, CLOSE);
    for bus in 0..BUSES - 1 {
        assert_eq!(world.board(single(bus)).time.follows(), Some(1));
    }
    // the one that passed it on goes
    world.board(1).is_on = false;
    world.watch();
    world.run_close(10, 2_000, CLOSE);
    assert_eq!(world.leaders(), [better]);
    assert_eq!(world.passing_on(), [2]);
    world.check_pauses(u64::from(TAKEOVER.get()) + PAUSE);
}

#[test]
fn a_leader_that_gives_way_on_one_bus_goes_on_for_the_others() {
    a_leader_gives_way_on_one_bus::<2>();
    a_leader_gives_way_on_one_bus::<3>();
}

/// The leader loses one bus and gets it back: its time stays on all buses, whoever is the first to send there.
fn a_leader_loses_a_bus<const BUSES: usize>(failed: usize, is_single_first: bool) {
    let mut world = all_and_singles::<BUSES>();
    if is_single_first {
        // the lower id waits less, so that board starts to lead on its own crystal
        world.board(2).id = 19;
    }
    let helper = if is_single_first { 19 } else { 2 };
    world.run(12);
    assert_eq!(world.leaders(), [1]);
    world.check_close(0, CLOSE);
    world.board(1).is_connected[failed] = false;
    world.watch();
    world.run_close(7, 0, CLOSE);
    let first = match is_single_first {
        true => vec![1, single(failed)],
        false => vec![1],
    };
    assert_eq!(world.leaders(), first);
    // its crystal counts as good for 10 s, and then the time of the leader comes there too
    world.run(60);
    assert_eq!(world.leaders(), [1]);
    assert_eq!(world.passing_on(), [helper]);
    assert_eq!(world.board(single(failed)).time.follows(), Some(helper));
    world.run_close(5, 0, CLOSE);
    world.check_pauses(u64::from(TAKEOVER.get()) + PAUSE);

    world.board(1).is_connected[failed] = true;
    world.watch();
    world.run_close(10, 0, CLOSE);
    assert_eq!(world.leaders(), [1]);
    assert_eq!(world.passing_on(), [0; 0]);
    assert_eq!(world.board(single(failed)).time.follows(), Some(1));
    world.check_pauses(PAUSE);
}

#[test]
fn a_bus_that_the_leader_lost_keeps_its_time() {
    for is_single_first in [false, true] {
        for failed in 0..2 {
            a_leader_loses_a_bus::<2>(failed, is_single_first);
        }
        for failed in 0..3 {
            a_leader_loses_a_bus::<3>(failed, is_single_first);
        }
    }
}

/// Two nodes that can both pass the time on: one does. When the leader goes, one of them has the time of its own.
fn two_pass_on<const BUSES: usize>() {
    let all = core::array::from_fn(|bus| bus);
    let mut boards = vec![
        Board::new(1, [0], 20).with_source(TimeSource::Host, 0),
        Board::new::<BUSES>(2, all, -30),
        Board::new::<BUSES>(3, all, 45),
    ];
    boards.extend((0..BUSES).map(|bus| Board::new(single(bus), [bus], 10 * bus as i64 - 40)));
    let mut world = World::new(BUSES, boards);
    world.run(15);
    assert_eq!(world.leaders(), [1]);
    assert_eq!(world.passing_on(), [2]);
    world.check_close(0, CLOSE);

    world.board(1).is_on = false;
    world.watch();
    world.run(60);
    assert_eq!(world.leaders().len(), 1, "{:?}", world.leaders());
    assert_eq!(world.passing_on(), [0; 0], "the leader is on all buses");
    world.check_pauses(u64::from(TAKEOVER.get()) + PAUSE);
    let leader = world.leaders()[0];
    let off = world.off(leader);
    world.check_close(off, CLOSE);
}

#[test]
fn two_nodes_between_the_same_buses_end_with_one_source() {
    two_pass_on::<2>();
    two_pass_on::<3>();
}

/// From bus to bus through two nodes. The first one leads once the leader is gone, and doesn't take its own time back
/// from the second one when its crystal counts as bad.
#[test]
fn a_time_passed_on_twice_never_goes_in_a_circle() {
    for ids in [[2, 3], [3, 2]] {
        let boards = vec![
            Board::new(1, [0], 20).with_source(TimeSource::Host, 0),
            Board::new(ids[0], [0, 1], -30),
            Board::new(ids[1], [1, 2], 45),
            Board::new(single(2), [2], 15),
        ];
        let mut world = World::new(3, boards);
        world.run(25);
        assert_eq!(world.leaders(), [1]);
        assert_eq!(world.board(single(2)).time.follows(), Some(ids[1]));
        world.check_close(0, 2 * CLOSE);

        world.board(1).is_on = false;
        // no circle at any step of it
        world.run(60);
        assert_eq!(world.leaders().len(), 1, "{:?}", world.leaders());
        let leader = world.leaders()[0];
        let off = world.off(leader);
        world.check_close(off, 2 * CLOSE);

        // and back to the first source
        world.board(1).is_on = true;
        world.run(40);
        assert_eq!(world.leaders(), [1]);
        world.check_close(0, 2 * CLOSE);
    }
}

/// A node that has a cut bus sends nothing: nobody is there to need it. The bus gets the time soon after it is back.
fn a_cut_bus<const BUSES: usize>(cut: usize) {
    let mut world = all_and_singles::<BUSES>();
    world.board(1).is_connected[cut] = false;
    world.board(2).is_connected[cut] = false;
    world.run(30);
    assert_eq!(world.board(2).syncs, 0);
    world.board(single(cut)).is_on = false;
    // it hears nobody on that bus even when it is on it again
    world.board(2).is_connected[cut] = true;
    world.run(10);
    assert_eq!(world.board(2).syncs, 0);
    world.board(single(cut)).is_on = true;
    world.watch();
    // its first heartbeat comes within a second
    world.run(1 + u64::from(TAKEOVER.get()).div_ceil(SECOND));
    world.check_pauses(SECOND + u64::from(TAKEOVER.get()) + TICK);
    assert!(world.pause[cut] >= u64::from(SILENCE.get()), "not at once");
    assert_eq!(world.passing_on(), [2]);
}

#[test]
fn a_cut_bus_gets_nothing_and_a_returning_one_the_time() {
    for cut in 0..2 {
        a_cut_bus::<2>(cut);
    }
    for cut in 0..3 {
        a_cut_bus::<3>(cut);
    }
}

/// A clock of a line's quality that is new waits its hold also where it passes on the time of a worse leader.
#[test]
fn a_better_clock_that_passes_on_waits_before_it_leads() {
    let boards = vec![
        Board::new(1, [0], 20).with_source(TimeSource::Host, 0),
        Board::new(2, [0, 1], -30),
        Board::new(single(1), [1], 5),
    ];
    let mut world = World::new(2, boards);
    world.run(15);
    assert_eq!(world.passing_on(), [2]);
    world.board(2).source = Some((TimeSource::Line, 0));
    world.run(4);
    assert_eq!(world.leaders(), [1], "better, but not for long enough");
    world.run(4);
    assert_eq!(world.leaders(), [2]);
    assert_eq!(world.passing_on(), [0; 0]);
}
