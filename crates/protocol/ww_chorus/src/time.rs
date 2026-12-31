//! The bus's shared time (CBUS-5), sans-IO: one time leader sends [TimeSync] to every node, and the nodes follow it with
//! their own clocks. No node needs a host on Data0 for a request at a shared time or a bit-rate switch of the bus.
//!
//! [NodeTime] is a node's part, [TimeLeader] alone a host's. Each sync carries the time at which the one before it
//! started on the wire, as the leader's controller measured it. A node measures the same moment with its own
//! controller, so software delays are in neither time.
//!
//! - **Who is leader (STD-51):** the clock with the best quality, and of equal ones that with the lowest hash of its
//!   unique id, which its heartbeat tells. A board without a heartbeat comes after those with one, by node id. When two
//!   leaders hear each other, as after a split bus is joined again, the worse one stops at once.
//! - **When a standby starts:** after a silence of [SILENCE] and up to 0.32 s more, the best quality first
//!   ([TAKEOVER]), or once its own quality was better than the leader's for [HOLD]. An equal one never takes over from a
//!   leader. A clock that never had the time never sends.
//! - **A clock that comes and goes:** a node that took over from a leader and lost its clock within a minute waits
//!   twice as long the next time, up to [HOLD_MAX]. After a minute as the leader it is [HOLD] again.
//! - **A source that goes:** a sync line, a host or a leader that gave no point for [HOLDOVER] counts no more. The clock
//!   runs on with the worst quality, so any clock with a source takes the bus from it.
//! - **A leader by configuration:** [Leadership].
//! - **When the leader goes:** a node that followed it carries its line on ([Steer] from the last fit), one quality
//!   worse, and gives the bus back once a better clock returns.
//! - **No jumps:** a node gets the line of another leader as a [Steer], and its clock slews to it. [SlewClock] is such
//!   a clock.
//! - **What a node drops:** a pair of times whose sync was lost between them, and one far off the line. Three far off
//!   in a row mean that the leader's time stepped: the node starts over, with the rate it knows. When that rate fits the
//!   next pairs neither, it learns a new one.
//! - **What a node refuses (CBUS-25, feature `time-limits`):** the syncs of a node that isn't in its list
//!   (`NodeTime::set_leaders`), as if they never came, and a step of the leader's time over its limit
//!   (`NodeTime::set_step_max`). It then keeps its own time. Both allow all by default. After a silence of about
//!   [SILENCE] the leader before went, or the node was away: it takes any time then, also from a leader it refused. So
//!   it does from the first clock with a source after a node carried the time on, or after the leader lost its source
//!   and another one took over.
//!
//! # Several buses
//!
//! `BUSES` is the number of redundant buses a node is on (TR-49), 1 by default. Each of them starts the frame of one
//! sync at another time. So the copy of a sync on each bus carries the start of the one before it **on that bus**
//! ([SyncsOut]), and a node pairs two syncs of one bus only ([NodeTime::receive_copy]). All pairs are on one line, for
//! the buses share the leader's clock and the node's. A bus that fails or returns takes pairs away or adds some, and the
//! line stays. A node on one of the buses only notices nothing of the others.
//!
//! A leader may be on some of the buses only, or lose one. So a node on several that follows it **passes its time on**
//! ([NodeTime::passes_on]):
//!
//! - **When:** a bus on which it hears other nodes ([NodeTime::heard_on]) had no leader for [SILENCE] and its own wait
//!   of up to 0.32 s, as at a takeover. A leader that gives way on one bus goes on for the others without a pause.
//! - **What:** syncs on all its buses, each one quality worse than the leader's. Where the leader itself is heard, the
//!   nodes drop them.
//! - **Until when:** each such bus has a leader that is better, or as good and before it in the order.
//! - **No circles:** it follows only a leader that comes before it in the order, and a time gets worse with each node it
//!   goes through. A node whose own clock got worse believes no sync worse than its last good ones for [SILENCE], for
//!   that may be its own time on its way back.
//!
//! Limit: two leaders of one quality on different buses, each with a source of its own, both stay. The nodes on several
//! buses follow the first in the order, and the two times differ by what the two sources do.

use core::time::Duration;

use exact_units::fixed;
use ww_chorus_api::{NodeId, TimeQuality, TimeSync, TimeSyncSeq, UidHash};
use ww_clock_fit::{Estimator, EstimatorConfig, Fit, Sample};
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Millis, Nanos, Ppb};

use wire_weaver::Priority;
use wire_weaver::shrink_wrap::un::{U4, U52};

use crate::discovery::Source;
use crate::wire;
use bounded::saturated;
use limits::Limits;

pub use bounded::{BoundedClock, Lead, Reading};
pub use divisor::Divisor;
pub use slew::{SLEW, STEP_FROM, SlewClock};

#[cfg(feature = "time-limits")]
pub use limits::{Leaders, RefusedStep};

mod bounded;
mod divisor;
#[cfg(feature = "time-limits")]
mod limits;
#[cfg(not(feature = "time-limits"))]
#[path = "time/no_limits.rs"]
mod limits;
mod slew;

/// How long the bus is without a time leader before a standby may take over.
pub const SILENCE: Micros<u32> = fixed!(3 s);

/// The longest time from a leader's last sync to the first one of the standby that takes over, 3.319 s: [SILENCE], 20 ms
/// for each of the 15 steps to the worst quality, and up to 19 ms by its unique id.
pub const TAKEOVER: Micros<u32> = Micros::new(
    SILENCE.get()
        + TimeQuality::WORST.get() as u32 * WAIT_PER_QUALITY as u32
        + (PLACES - 1) * WAIT_PER_PLACE as u32,
);
const _: () = assert!(TAKEOVER.get() == 3_319_000, "the docs name it");

/// How long a standby's clock has to be better than the leader's before it takes over.
pub const HOLD: Micros<u32> = fixed!(5 s);

/// The longest [HOLD], that of a standby whose better clock keeps coming and going.
pub const HOLD_MAX: Micros<u32> = fixed!(80 s);

/// How long a clock whose source went counts as good as before. Then it runs free: it has the worst quality.
pub const HOLDOVER: Micros<u32> = fixed!(10 s);

/// The time between two syncs by default. Four syncs a second take about 0.05 % of the time of a 1 Mbit/s bus, and about
/// 0.5 % of a 125 kbit/s one.
pub const PERIOD: Millis<u16> = fixed!(250 ms);

/// The priority every sync goes out at, one below the highest. Level 7 is left to a stop alone, and the frames of a
/// schedule share level 6 and its transfer count with the sync. A receiver takes a sync at any level: nodes of
/// versions before this constant send it at 7.
pub const SYNC_PRIORITY: Priority = Priority::saturating(6);

/// The wait of a standby after [SILENCE] for each step of its quality, in µs: the best clock starts alone.
const WAIT_PER_QUALITY: u64 = 20_000;

/// The wait of a standby for each step of its place among those of its quality, in µs: a sync is out by then.
const WAIT_PER_PLACE: u64 = 1_000;

/// The places among standbys of one quality. Two on one place start together, and the worse one stops.
const PLACES: u32 = 20;

/// How long a node is the leader for its next [HOLD] to be the shortest again, in µs.
const STEADY: u64 = 60_000_000;

/// The node ids whose unique ids are kept, those of CAN. A node with a higher one counts as without a heartbeat.
const NODES: usize = 64;

/// A leader asks for the time of its sync this long after it handed it to the medium, in µs: a clock that is steered
/// meanwhile still knows it well.
const STAMP_WAIT: u64 = 5_000;

/// How often a standby looks whether its clock got better, in µs: a sync line locks without a message.
const STANDBY_POLL: u64 = 1_000_000;

/// The longest time between the two syncs of a pair, in µs: below 16 periods of 100 ms, after which `seq` repeats.
const PAIR_MAX: u64 = 1_500_000;

/// A pair is far off the line from here on, in ns: more than any stamp's jitter, less than one frame at 1 Mbit/s, which
/// is what a repeated frame is off by.
const OUTLIER: u64 = 50_000;

/// What the pairs of a line may scatter at most, in ns: one with a stamp read too late among its first is dropped whole.
const SCATTER: u64 = 20_000;

/// Pairs far off the line in a row after which the leader's time stepped.
const OUTLIERS_MAX: u8 = 3;

/// The pairs a node fits its line to: 4 s at the default period.
const PAIRS: usize = 16;

const FIT: EstimatorConfig = EstimatorConfig {
    window: Duration::from_secs(30),
    max_samples: PAIRS,
    keep_percent: 100,
    min_samples: 4,
    min_span: Duration::from_millis(700),
    prior_span: Duration::from_secs(2),
};

/// Where a node's shared clock has its time from. The bus goes before a host while its leader's clock is as good as a
/// host's.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TimeSource {
    /// A sync line of the node itself.
    Line,
    /// The bus's time leader.
    Bus,
    /// A host that steers the node over its own link.
    Host,
    /// None any more: it runs on by its crystal since the last one went, longer ago than [HOLDOVER].
    Free,
}

/// A point of the line a node's shared clock follows, as `ww_timebase`'s `SteerPoint`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Steer {
    /// The node's own time at the point.
    pub local: DeviceMicros<u64>,
    /// Shared time at `local`.
    pub shared: UnixMicros<u64>,
    /// Shared rate minus local rate.
    pub rate: Ppb<i32>,
    /// How far `shared` may be off the leader's time.
    pub error: Micros<u32>,
    /// How good the clock is that gives the point: the time leader's on the bus, else [TimeQuality::LINE] or
    /// [TimeQuality::HOST].
    pub quality: TimeQuality,
}

/// A node's shared clock, which the firmware gives: the one it serves as `ww_timebase::Clock`.
pub trait BusClock {
    /// Whether it uses [Self::lead], [Self::doubt] and [Self::overhear], as [BoundedClock] does. False by default: a node then leaves
    /// out the code for them.
    const IS_BOUNDED: bool = false;

    /// Where its time is from at `now`, or was from last while it coasts, for [HOLDOVER]: then it is
    /// [TimeSource::Free]. `None` for a clock without the time.
    fn source(&self, now: DeviceMicros<u64>) -> Option<TimeSource>;

    /// The shared time of its line at `local`, some ms ago: what it slews to, not what it shows until it is there. A time
    /// leader sends it, so that the nodes learn its rate and not that of its slew. `None` without the time.
    fn line_at(&self, local: DeviceMicros<u64>) -> Option<UnixMicros<u64>>;

    /// A point of the bus's time at about now, once or more a second: the source [TimeSource::Bus]. The clock ranks its
    /// sources itself, a sync line before the bus and the bus before a host, but a host before a bus whose
    /// [quality](Steer::quality) is worse than [TimeQuality::HOST]. Else a host could never give its time to a bus again
    /// that a node carried on. It slews to the point: after a change of the leader, the point can be far from the time
    /// it shows.
    fn steer(&mut self, steer: Steer);

    /// The node became the bus's time leader, or `None`: it is the leader no more.
    fn lead(&mut self, _lead: Option<Lead>) {}

    /// The bus has another time leader, whose time is `off` from that of the line so far. The next [Self::steer] goes to
    /// it.
    fn doubt(&mut self, _off: Micros<u32>) {}

    /// A point of the bus's time as in [Self::steer], which the node doesn't follow: its own clock is better, and it waits
    /// to become the time leader.
    fn overhear(&mut self, _steer: Steer) {}
}

/// Whether a clock may be the bus's time leader, set by its owner.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Leadership {
    /// The best clock is.
    #[default]
    Auto,
    /// This one is while it has a time of its own, from a sync line or a host: it sends [TimeQuality::EXPLICIT], which
    /// comes before every other. Without one it is as with [Leadership::Auto].
    Explicit,
    /// Never: it only follows.
    Never,
}

impl Leadership {
    /// The quality to send for a clock of `quality` with a time of its own, `None` for one that never sends.
    pub const fn quality(self, quality: TimeQuality) -> Option<TimeQuality> {
        match self {
            Leadership::Auto => Some(quality),
            Leadership::Explicit => Some(TimeQuality::EXPLICIT),
            Leadership::Never => None,
        }
    }
}

/// Who a clock is on the bus, to be its time leader.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// The id its syncs go out from.
    pub node: NodeId,
    /// The hash of its unique id, `None` for one that sends no heartbeat: the others can't know it then.
    pub uid_hash: Option<UidHash>,
}

impl Candidate {
    /// Its unique id as the others know it.
    fn uid(&self) -> Option<UidHash> {
        let known = (self.node.0.0 as usize) < NODES;
        self.uid_hash.filter(|uid| known && uid.0 != 0)
    }

    fn rank(&self, quality: TimeQuality) -> Rank {
        rank(quality, self.uid(), self.node)
    }

    /// How long it waits for a leader before it takes over, in µs.
    fn wait(&self, quality: TimeQuality) -> u64 {
        let place = match self.uid() {
            Some(uid) => (u32::from(uid.0) * PLACES) >> 16,
            None => self.node.0.0.min(PLACES - 1),
        };
        u64::from(SILENCE.get())
            + WAIT_PER_QUALITY * u64::from(quality.get())
            + WAIT_PER_PLACE * u64::from(place)
    }
}

/// The order of the leaders, the best first.
///
/// Two leaders that know different things of each other never both stop: one whose unique id isn't known yet comes last,
/// so the one with a unique id goes on until it hears the other's heartbeat.
type Rank = (TimeQuality, u32, u32);

fn rank(quality: TimeQuality, uid: Option<UidHash>, node: NodeId) -> Rank {
    let uid = uid.map_or(u32::MAX, |uid| u32::from(uid.0));
    (quality, uid, node.0.0)
}

/// Another leader.
#[derive(Copy, Clone, Debug)]
struct Heard {
    from: NodeId,
    quality: TimeQuality,
    /// Raw µs of its last sync
    at: u64,
}

/// How this clock became the leader.
#[derive(Copy, Clone, Debug)]
struct Takeover {
    /// Raw µs when it did
    at: u64,
    /// Its quality then
    quality: TimeQuality,
    /// From a leader that still sent
    displaced: bool,
}

/// What a clock on several buses knows of one of them. All times in raw µs.
#[derive(Copy, Clone, Debug)]
struct OnBus {
    /// When another node was heard there last
    heard_at: u64,
    /// Since when it has no leader, while nobody there is
    since: u64,
    /// This clock gives it the time, or would
    is_ours: bool,
}

impl OnBus {
    const NEW: OnBus = OnBus {
        heard_at: 0,
        since: 0,
        is_ours: false,
    };

    /// Whether other nodes are there: a bus that is cut has none.
    fn is_alive(&self, now: u64) -> bool {
        now.saturating_sub(self.heard_at) < u64::from(SILENCE.get())
    }
}

/// Whether this clock is the bus's time leader, and its syncs. For a host by itself, for a node in [NodeTime]. Times
/// `now` are the owner's own, from any start.
pub struct TimeLeader<const BUSES: usize = 1> {
    period: Millis<u16>,
    /// The next sync's number
    seq: u8,
    /// Raw µs of the next sync while it sends: as the leader, or to pass on the time of the one in `heard`
    next_at: Option<u64>,
    /// Raw µs from when on the last sync's time can be asked for, until it is known
    stamp_at: Option<u64>,
    /// When the sync before `seq` started on each bus, raw UTC, 0 while not known
    started: [u64; BUSES],
    heard: Option<Heard>,
    /// Raw µs since when no leader was heard, `None` before the first poll
    silent_from: Option<u64>,
    /// Raw µs since when its clock is better than that of the leader it hears
    better_since: Option<u64>,
    /// How long it has to be, in µs
    hold: u64,
    /// While it is the leader
    takeover: Option<Takeover>,
    /// Raw µs when a standby takes over if nothing changes, as of the last poll
    start_at: Option<u64>,
    /// Of use on several buses only
    on_bus: [OnBus; BUSES],
    /// The best quality it sent within [SILENCE], and when last. On several buses only
    sent: Option<(TimeQuality, u64)>,
    /// The hashes of the unique ids of the nodes, by node id, 0 while not known
    uids: [u16; NODES],
}

impl TimeLeader {
    /// A standby on one bus that sends each `period` once it is leader: 100 ms to 1 s, a period outside is taken as the
    /// nearest one ([PERIOD] is the default).
    pub const fn new(period: Millis<u16>) -> Self {
        Self::on_buses(period)
    }

    /// The next sync to send, to every node at [SYNC_PRIORITY], as [TimeLeader::poll_each] on several buses.
    pub fn poll(
        &mut self,
        now: DeviceMicros<u64>,
        own: Option<Candidate>,
        quality: Option<TimeQuality>,
    ) -> Option<TimeSync> {
        self.poll_each(now, own, quality).map(|[sync]| sync)
    }

    /// The sync `seq` started on the wire at `at`, by the clock it tells the time of. One that isn't the last is
    /// ignored.
    pub fn started(&mut self, seq: u8, at: UnixMicros<u64>) {
        self.started_on(0, seq, at);
    }
}

impl<const BUSES: usize> TimeLeader<BUSES> {
    /// [TimeLeader::new] on `BUSES` redundant buses.
    pub const fn on_buses(period: Millis<u16>) -> Self {
        const { assert!(BUSES > 0, "at least one bus") };
        let period = match period.get() {
            0..100 => Millis::new(100),
            1001.. => Millis::new(1000),
            _ => period,
        };
        TimeLeader {
            period,
            seq: 0,
            next_at: None,
            stamp_at: None,
            started: [0; BUSES],
            heard: None,
            silent_from: None,
            better_since: None,
            hold: HOLD.get() as u64,
            takeover: None,
            start_at: None,
            on_bus: [OnBus::NEW; BUSES],
            sent: None,
            uids: [0; NODES],
        }
    }

    /// Whether it is the bus's time leader: it sends its own time.
    pub const fn is_leader(&self) -> bool {
        self.sends() && (BUSES == 1 || self.heard.is_none())
    }

    /// Whether it sends the time of the leader it hears to a bus without one. Never on one bus.
    pub const fn passes_on(&self) -> bool {
        BUSES > 1 && self.sends() && self.heard.is_some()
    }

    const fn sends(&self) -> bool {
        self.next_at.is_some()
    }

    /// The leader it hears, `None` while it is the leader itself or there is none.
    pub fn heard(&self) -> Option<(NodeId, TimeQuality)> {
        self.heard.map(|heard| (heard.from, heard.quality))
    }

    /// Takes the unique id's hash of `node`'s heartbeat: it breaks a tie between two leaders.
    pub fn heartbeat(&mut self, node: NodeId, uid_hash: UidHash) {
        if let Some(uid) = self.uids.get_mut(node.0.0 as usize) {
            *uid = uid_hash.0;
        }
    }

    fn rank_of(&self, quality: TimeQuality, node: NodeId) -> Rank {
        let uid = self.uids.get(node.0.0 as usize).copied();
        let uid = uid.filter(|uid| *uid != 0);
        rank(quality, uid.map(UidHash), node)
    }

    /// Takes the sync of another leader; `own` and `quality` as in [TimeLeader::poll_each]. Whether it is the one to follow.
    pub fn receive(
        &mut self,
        now: DeviceMicros<u64>,
        own: Option<Candidate>,
        quality: Option<TimeQuality>,
        from: NodeId,
        sync: &TimeSync,
    ) -> bool {
        if own.is_some_and(|own| own.node == from) {
            return false;
        }
        let theirs = self.rank_of(sync.quality, from);
        // the one it follows already is followed on, also when it got worse: the next poll decides
        let is_followed = BUSES > 1 && self.heard.is_some_and(|heard| heard.from == from);
        if BUSES > 1 && !is_followed && self.may_be_own(now.raw(), sync.quality) {
            return false;
        }
        let sends = self.sends() && !is_followed;
        if sends
            && let (Some(own), Some(quality)) = (own, quality)
            && own.rank(self.quality_to_send(quality)) < theirs
        {
            return false;
        }
        if (BUSES > 1 || !sends)
            && let Some(heard) = self.heard
            && heard.from != from
            && now.raw().saturating_sub(heard.at) < u64::from(SILENCE.get())
            && self.rank_of(heard.quality, heard.from) < theirs
        {
            return false;
        }
        if sends {
            self.give_way(now.raw(), quality);
            if BUSES == 1 {
                self.fall_silent();
            }
        }
        self.heard = Some(Heard {
            from,
            quality: sync.quality,
            at: now.raw(),
        });
        true
    }

    /// Whether a sync of `quality` may tell this clock's own time, which another node passed on.
    fn may_be_own(&self, now: u64, quality: TimeQuality) -> bool {
        self.sent.is_some_and(|(sent, at)| {
            quality > sent && now.saturating_sub(at) < u64::from(SILENCE.get())
        })
    }

    /// The quality it sends for a clock of `quality`: worse than that of the leader whose time it passes on, also with a
    /// clock of its own that is as good.
    fn quality_to_send(&self, quality: TimeQuality) -> TimeQuality {
        match self.heard {
            Some(heard) if BUSES > 1 => quality.max(heard.quality.follower()),
            _ => quality,
        }
    }

    /// Another node sent something on `bus`. Without it, a clock never passes a time on to that bus.
    pub fn heard_on(&mut self, bus: usize, now: DeviceMicros<u64>) {
        let now = now.raw();
        if let Some(on_bus) = self.on_bus.get_mut(bus) {
            if !on_bus.is_alive(now) {
                on_bus.since = now;
                on_bus.is_ours = false;
            }
            on_bus.heard_at = now;
        }
    }

    /// Notes for `bus` that the sync of another leader came there; the arguments as in [TimeLeader::receive], which is
    /// called before.
    pub fn receive_on(
        &mut self,
        bus: usize,
        now: DeviceMicros<u64>,
        own: Option<Candidate>,
        quality: Option<TimeQuality>,
        from: NodeId,
        sync: &TimeSync,
    ) {
        if own.is_some_and(|own| own.node == from) {
            return;
        }
        let is_followed = self.heard.is_some_and(|heard| heard.from == from);
        let is_enough = is_followed
            || match (own, quality.map(|quality| self.quality_to_send(quality))) {
                (Some(own), Some(quality)) if self.sends() => {
                    self.rank_of(sync.quality, from) < own.rank(quality)
                }
                (Some(_), Some(quality)) => sync.quality <= quality,
                _ => true,
            };
        if is_enough && let Some(on_bus) = self.on_bus.get_mut(bus) {
            on_bus.since = now.raw();
            on_bus.is_ours = false;
        }
    }

    /// Whether a bus with other nodes needs this clock's syncs. One without a leader for `wait` does from now on.
    fn is_needed(&mut self, now: u64, wait: u64) -> bool {
        let mut is_needed = false;
        for on_bus in &mut self.on_bus {
            on_bus.is_ours |= now >= on_bus.since + wait;
            is_needed |= on_bus.is_ours && on_bus.is_alive(now);
        }
        is_needed
    }

    /// When a bus with other nodes is without a leader for `wait`, if none comes.
    fn needed_at(&self, now: u64, wait: u64) -> Option<u64> {
        let alive = self.on_bus.iter().filter(|on_bus| on_bus.is_alive(now));
        alive.map(|on_bus| on_bus.since + wait).min()
    }

    /// Its clock has `quality` now. One that gives way to a better clock with its own as good as before didn't flap: it
    /// keeps its hold.
    fn give_way(&mut self, now: u64, quality: Option<TimeQuality>) {
        if let Some(takeover) = self.takeover.take() {
            let got_worse = quality.is_none_or(|quality| quality > takeover.quality);
            if now.saturating_sub(takeover.at) >= STEADY {
                self.hold = u64::from(HOLD.get());
            } else if takeover.displaced && got_worse {
                self.hold = (self.hold * 2).min(u64::from(HOLD_MAX.get()));
            }
        }
    }

    fn fall_silent(&mut self) {
        self.next_at = None;
        self.stamp_at = None;
        self.started = [0; BUSES];
    }

    /// The next sync to send, as each bus has it, to every node at [SYNC_PRIORITY]. `own` is who the sender
    /// is, `None` for one that can't be leader: without an id, or on a medium that doesn't tell when a frame started.
    /// `quality` is that of its clock now, `None` without the time.
    pub fn poll_each(
        &mut self,
        now: DeviceMicros<u64>,
        own: Option<Candidate>,
        quality: Option<TimeQuality>,
    ) -> Option<[TimeSync; BUSES]> {
        let now = now.raw();
        if let Some(heard) = self.heard
            && now.saturating_sub(heard.at) >= u64::from(SILENCE.get())
        {
            self.silent_from = Some(heard.at);
            self.heard = None;
        }
        let silent_from = *self.silent_from.get_or_insert(now);
        self.start_at = None;
        let (Some(own), Some(quality)) = (own, quality) else {
            if self.sends() {
                self.give_way(now, None);
                self.fall_silent();
                self.silent_from = Some(now);
            }
            self.better_since = None;
            return None;
        };
        let (quality, passes_on) = match BUSES {
            1 => (quality, false),
            _ => self.role(now, &own, quality),
        };
        let is_needed = BUSES > 1 && self.is_needed(now, own.wait(quality));
        if passes_on && self.sends() && !is_needed {
            self.fall_silent();
        }
        if self.next_at.is_none() && !is_needed {
            let start_at = self.starts_at(now, &own, quality, silent_from);
            if now < start_at {
                self.start_at = Some(start_at);
                return None;
            }
        }
        if !passes_on && (self.next_at.is_none() || (BUSES > 1 && self.heard.is_some())) {
            self.better_since = None;
            self.takeover = Some(Takeover {
                at: now,
                quality,
                displaced: self.heard.is_some(),
            });
            self.heard = None;
        }
        if self.next_at.is_some_and(|next_at| now < next_at) {
            return None;
        }
        if BUSES > 1 {
            self.note_sent(now, quality, passes_on);
        }
        let seq = TimeSyncSeq::new(U4::new(self.seq)?);
        let not_known = U52::new(0)?;
        let syncs = self.started.map(|started| TimeSync {
            seq,
            quality,
            prev: UnixMicros::from_raw(U52::new(started).unwrap_or(not_known)),
        });
        self.seq = (self.seq + 1) & 0xf;
        self.started = [0; BUSES];
        self.stamp_at = Some(now + STAMP_WAIT);
        // a late poll doesn't make the next one early
        self.next_at = Some(now + u64::from(self.period.get()) * 1000);
        Some(syncs)
    }

    /// The quality it sends, or would, and whether that is to pass on the time of the leader it hears. On several buses.
    fn role(&mut self, now: u64, own: &Candidate, quality: TimeQuality) -> (TimeQuality, bool) {
        let displaces = self
            .better_from(now, quality)
            .is_some_and(|better_from| now >= better_from);
        match self.heard {
            Some(heard) if !displaces => {
                let quality = self.quality_to_send(quality);
                let theirs = self.rank_of(heard.quality, heard.from);
                (quality, theirs < own.rank(quality))
            }
            _ => (quality, false),
        }
    }

    /// From when on its clock was better than that of the leader it hears for long enough, `None` if it isn't better.
    fn better_from(&mut self, now: u64, quality: TimeQuality) -> Option<u64> {
        match self.heard {
            Some(heard) if quality < heard.quality => {
                Some(*self.better_since.get_or_insert(now) + self.hold)
            }
            _ => {
                self.better_since = None;
                None
            }
        }
    }

    /// When a standby starts to send if nothing changes.
    fn starts_at(
        &mut self,
        now: u64,
        own: &Candidate,
        quality: TimeQuality,
        silent_from: u64,
    ) -> u64 {
        let silent_from = self.heard.map_or(silent_from, |heard| heard.at);
        let wait = own.wait(quality);
        let mut start_at = silent_from + wait;
        if BUSES == 1 {
            if let Some(better_from) = self.better_from(now, quality) {
                start_at = start_at.min(better_from);
            }
            return start_at;
        }
        // [Self::role] looked at its clock, whose quality isn't the one sent
        if let Some(better_since) = self.better_since {
            start_at = start_at.min(better_since + self.hold);
        }
        self.needed_at(now, wait)
            .map_or(start_at, |needed_at| start_at.min(needed_at))
    }

    fn note_sent(&mut self, now: u64, quality: TimeQuality, passes_on: bool) {
        if !passes_on {
            // it goes on for all of them when it gives way on one
            for on_bus in &mut self.on_bus {
                on_bus.is_ours = true;
            }
        }
        let was_better = self.sent.is_some_and(|(sent, at)| {
            sent < quality && now.saturating_sub(at) < u64::from(SILENCE.get())
        });
        if !was_better {
            self.sent = Some((quality, now));
        }
    }

    /// The sync `seq` started at `at` on the wire of `bus`, as [TimeLeader::started] on one bus.
    pub fn started_on(&mut self, bus: usize, seq: u8, at: UnixMicros<u64>) {
        if !self.sends() || seq != self.seq.wrapping_sub(1) & 0xf {
            return;
        }
        if let Some(started) = self.started.get_mut(bus) {
            *started = at.raw();
        }
        if !self.started.contains(&0) {
            self.stamp_at = None;
        }
    }

    /// When to ask for the time of the last sync, call [TimeLeader::started_on] with it and [TimeLeader::poll_each]
    /// next, at the latest.
    pub fn poll_at(&self, now: DeviceMicros<u64>) -> DeviceMicros<u64> {
        let now = now.raw();
        let at = match self.next_at {
            Some(next_at) => match self.stamp_at {
                Some(stamp_at) if stamp_at > now => stamp_at.min(next_at),
                _ => next_at,
            },
            None => {
                let start_at = self.start_at.filter(|at| *at > now);
                let look_at = now + STANDBY_POLL;
                start_at.map_or(look_at, |at| at.min(look_at))
            }
        };
        DeviceMicros::from_raw(at)
    }
}

/// How many syncs it takes the other nodes to learn a new line, with some that got lost: 3 to see that the old one is
/// wrong and 4 for the new one.
const FOLLOW_SYNCS: u32 = 10;

/// The sync a node waits for the time of.
#[derive(Copy, Clone, Debug)]
struct Last {
    seq: u8,
    /// Raw µs since boot when it started, by the node's controller
    stamp: u64,
    /// By this copy or one of another bus before it
    told: Told,
}

/// What the copies of a sync told so far. No copy tells more after the first good pair.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Told {
    Nothing,
    /// A pair far off the line, counted in the outliers
    Doubt,
    /// A pair of the line
    Time,
}

/// A node's line through the leader's times.
struct Follower<const BUSES: usize> {
    pairs: Estimator<PAIRS>,
    /// The last line, that of the leader before until `pairs` gave one
    fit: Option<Fit>,
    /// `fit` is the line of `pairs`
    fitted: bool,
    /// By bus
    last: [Option<Last>; BUSES],
    outliers: u8,
    delay: Nanos<u32>,
    limits: Limits,
}

impl<const BUSES: usize> Follower<BUSES> {
    const fn new() -> Self {
        Follower {
            pairs: Estimator::new(FIT),
            fit: None,
            fitted: false,
            last: [None; BUSES],
            outliers: 0,
            delay: Nanos::new(0),
            limits: Limits::new(),
        }
    }

    /// Another leader: its times are its own, the rate of the node's crystal stays.
    fn restart(&mut self) {
        self.drop_pairs();
        self.last = [None; BUSES];
        self.outliers = 0;
    }

    fn drop_pairs(&mut self) {
        self.pairs.clear();
        self.fitted = false;
    }

    /// The pairs don't fit `fit`, their line. A rate from before them goes too: it may be what is wrong.
    fn start_over(&mut self, fit: &Fit) {
        if fit.prior {
            self.pairs.set_prior(None);
        }
        self.drop_pairs();
    }

    /// The point of the line at `now`, once there is one: the clock slews from the time it shows now. `stamp` is when
    /// the sync's frame started on `bus`.
    fn receive(
        &mut self,
        bus: usize,
        now: DeviceMicros<u64>,
        sync: &TimeSync,
        stamp: DeviceMicros<u64>,
    ) -> Option<Steer> {
        let seq = sync.seq.get().value();
        let stamp = stamp.raw();
        let mut told = self.told(bus, seq, stamp);
        let last = Last { seq, stamp, told };
        let before = self.last.get_mut(bus)?.replace(last)?;
        let (prev, started) = pair_of(&before, sync, stamp)?;
        if told == Told::Time {
            // another bus brought this pair already
            return None;
        }
        let fit = self.pair(&mut told, prev, started);
        if BUSES > 1
            && let Some(Some(last)) = self.last.get_mut(bus)
        {
            last.told = told;
        }
        Some(steer(&fit?, now.raw(), sync.quality))
    }

    /// How far the time of a new leader is from the line of the one before, which the node goes on by until it has the
    /// new line, or as long as it refuses the time. `before` is the sync before `sync` on this bus, which started at
    /// `stamp`. `None` when they tell no time, and once the node has the new line.
    fn moved(
        &self,
        before: Option<Last>,
        sync: &TimeSync,
        stamp: DeviceMicros<u64>,
    ) -> Option<Micros<u32>> {
        if self.fitted && !self.limits.is_refusing() {
            return None;
        }
        let (shared, started) = pair_of(&before?, sync, stamp.raw())?;
        let local = started.saturating_sub(u64::from(self.delay.get()));
        let off = self.fit?.shared_at(local).abs_diff(shared as i64);
        Some(saturated(off.div_ceil(1000)))
    }

    /// What the copies of the sync `seq` on the buses other than `bus` told, one of which started about at `stamp`.
    fn told(&self, bus: usize, seq: u8, stamp: u64) -> Told {
        if BUSES == 1 {
            return Told::Nothing;
        }
        let others = self.last.iter().enumerate();
        let others = others.filter(|(other, _)| *other != bus);
        others
            .filter_map(|(_, last)| *last)
            .filter(|last| last.seq == seq && last.stamp.abs_diff(stamp) <= PAIR_MAX)
            .map(|last| last.told)
            .max()
            .unwrap_or(Told::Nothing)
    }

    /// Both times in ns, those of one sync on one bus. `told` is of the sync after it, whose copy brought them.
    fn pair(&mut self, told: &mut Told, shared: u64, stamp: u64) -> Option<Fit> {
        let local = stamp.saturating_sub(u64::from(self.delay.get()));
        if let Some(fit) = self.fit
            && self.fitted
        {
            let off = fit.shared_at(local).abs_diff(shared as i64);
            if off > OUTLIER + drift_since(&fit, local) {
                // once for a sync, whatever the number of its copies
                if *told == Told::Nothing {
                    self.outliers = self.outliers.saturating_add(1);
                    *told = Told::Doubt;
                }
                if self.outliers < OUTLIERS_MAX || self.limits.refuses(shared, local) {
                    return None;
                }
                self.start_over(&fit);
            }
        } else if self.limits.refuses(shared, local) {
            return None;
        }
        self.outliers = 0;
        *told = Told::Time;
        self.pairs.add(Sample::one_way(shared, local));
        let fit = self.pairs.fit()?;
        if fit.residual_rms > SCATTER {
            self.start_over(&fit);
            return None;
        }
        if !fit.prior && self.pairs.span() >= FIT.prior_span.as_micros() as u64 * 1000 {
            self.pairs.set_prior(Some(fit.rate_ppb));
        }
        self.fit = Some(fit);
        self.fitted = true;
        let is_settled = self.pairs.len() >= FIT.min_samples;
        self.limits.took(&fit, local, is_settled);
        Some(fit)
    }
}

/// How far the node's crystal may have run off `fit` since its last pair, in ns: 50 ppm of the time to `local`.
fn drift_since(fit: &Fit, local: u64) -> u64 {
    local.saturating_sub(fit.local) / 20_000
}

/// When the sync `before` started, by the leader's time and by the node's controller, in ns. `sync`, the next one, tells
/// it; `None` when it doesn't, or isn't the next one.
fn pair_of(before: &Last, sync: &TimeSync, stamp: u64) -> Option<(u64, u64)> {
    let prev = sync.prev.raw().value();
    let is_next = sync.seq.get().value() == (before.seq + 1) & 0xf;
    let is_near = stamp.saturating_sub(before.stamp) <= PAIR_MAX;
    (prev != 0 && is_next && is_near).then_some((prev * 1000, before.stamp * 1000))
}

/// The point of `fit` at the node's time `local`, in µs, from a clock of `quality`.
fn steer(fit: &Fit, local: u64, quality: TimeQuality) -> Steer {
    let shared = fit.shared_at(local * 1000).max(0) as u64;
    Steer {
        local: DeviceMicros::from_raw(local),
        shared: UnixMicros::from_raw((shared + 500) / 1000),
        rate: Ppb::new(fit.rate_ppb),
        // the stamps' own step, at both ends
        error: Micros::new(fit.error().get().saturating_add(1)),
        quality,
    }
}

/// A sync to send, to every node at [SYNC_PRIORITY].
#[derive(Debug, PartialEq, Eq)]
pub struct SyncOut<'b> {
    /// What the medium notes the time of its frame under, for [NodeTime::started].
    pub mark: u8,
    pub bytes: &'b [u8],
}

/// A sync to send on several buses, each copy with the times of its own bus.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SyncsOut<const BUSES: usize> {
    /// What each bus notes the time of its frame under, for [NodeTime::started_on].
    pub mark: u8,
    /// The message by bus.
    pub bytes: [[u8; SYNC_LEN]; BUSES],
}

/// The bytes of a sync.
pub const SYNC_LEN: usize = wire::TIME_SYNC_LEN;

/// Takes the start of the sync before out of the bytes of `sync`: they tell no time then, and the leader still.
pub fn forget_start(sync: &mut [u8; SYNC_LEN]) {
    let [_, high, rest @ ..] = sync;
    *high &= 0xf0;
    rest.fill(0);
}

/// Whether `message` is a sync, whose copies differ from bus to bus.
pub fn is_sync(message: &[u8]) -> bool {
    wire::read_time_sync(message).is_some()
}

/// A node's part in the bus's time: it follows the time leader, and is the leader when its clock is the best one. In a
/// `static` (`const fn new`, [NodeTime::on_buses] for a node on several).
pub struct NodeTime<const BUSES: usize = 1> {
    leader: TimeLeader<BUSES>,
    follower: Follower<BUSES>,
    /// Of the leader followed last
    followed: TimeQuality,
    /// Raw µs of its last sync
    synced_at: u64,
    /// Another node sent something since the start
    others_heard: bool,
    /// Who the node is at the last poll, `None` when it can't be leader
    own: Option<Candidate>,
    leadership: Leadership,
}

impl NodeTime {
    /// A standby that follows, and sends each `period` once it is leader, see [TimeLeader::new].
    pub const fn new(period: Millis<u16>) -> Self {
        Self::on_buses(period)
    }

    /// The sync to send now, written into `buf` (8 bytes); `own` as in [TimeLeader::poll_each]. First give
    /// [NodeTime::started] what the medium noted.
    pub fn poll_transmit<'b>(
        &mut self,
        now: DeviceMicros<u64>,
        own: Option<Candidate>,
        clock: &mut impl BusClock,
        buf: &'b mut [u8],
    ) -> Option<SyncOut<'b>> {
        let SyncsOut {
            mark,
            bytes: [sync],
        } = self.poll_each(now, own, clock)?;
        let bytes = buf.get_mut(..SYNC_LEN)?;
        bytes.copy_from_slice(&sync);
        Some(SyncOut { mark, bytes })
    }

    /// The sync marked `mark` started on the wire at `at`, by the node's controller.
    pub fn started(&mut self, mark: u8, at: DeviceMicros<u64>, clock: &impl BusClock) {
        self.started_on(0, mark, at, clock);
    }
}

impl<const BUSES: usize> NodeTime<BUSES> {
    /// [NodeTime::new] on `BUSES` redundant buses, whose controllers all stamp frames by the node's one clock.
    pub const fn on_buses(period: Millis<u16>) -> Self {
        NodeTime {
            leader: TimeLeader::on_buses(period),
            follower: Follower::new(),
            followed: TimeQuality::WORST,
            synced_at: 0,
            others_heard: false,
            own: None,
            leadership: Leadership::Auto,
        }
    }

    /// Whether the node may be the time leader: [Leadership::Auto] by default.
    pub fn set_leadership(&mut self, leadership: Leadership) {
        self.leadership = leadership;
    }

    /// How long a frame takes from the leader to this node: 5 ns per metre of cable and what the transceivers add. 0 by
    /// default.
    pub fn set_delay(&mut self, delay: Nanos<u32>) {
        self.follower.delay = delay;
    }

    /// The nodes whose time this one takes: [Leaders::ALL] by default. It hears no other as a leader, however good its
    /// clock is: without one of the list it is the leader itself, or keeps its time.
    #[cfg(feature = "time-limits")]
    pub fn set_leaders(&mut self, leaders: Leaders) {
        self.follower.limits.leaders = leaders;
    }

    /// The farthest step of the bus's time that the node takes while it follows a leader, `None` for any, the default.
    /// Over it the node keeps its own time and says so ([NodeTime::refused_step]), and a [BoundedClock] leaves its slots,
    /// for the others may have taken the step.
    ///
    /// It takes any time after a silence of the leader of about [SILENCE], as at a takeover or after the node was away:
    /// so silence ends a refusal too, or a bus could stay without the time for good. It also takes any time when it was
    /// the leader itself, when a node that carried the time on gives that of its own source, and when another leader
    /// takes over from one that lost its source. A leader that gets its own source back is no such case. What its
    /// crystal may have run off since it refuses, 50 ppm, comes on top of the limit. Set it above what the clocks of two
    /// good leaders differ by.
    #[cfg(feature = "time-limits")]
    pub fn set_step_max(&mut self, step_max: Option<Micros<u32>>) {
        self.follower.limits.step_max = step_max;
    }

    /// Takes the step that the node refuses now: somebody found the leader's time right.
    #[cfg(feature = "time-limits")]
    pub fn accept_step(&mut self, now: DeviceMicros<u64>) {
        self.follower.limits.open(now);
    }

    /// The node that sent a sync within [SILENCE] and isn't in the list of [NodeTime::set_leaders].
    #[cfg(feature = "time-limits")]
    pub fn refused_leader(&self, now: DeviceMicros<u64>) -> Option<NodeId> {
        self.follower.limits.stranger(now)
    }

    /// The step of the leader's time that the node refuses now, see [NodeTime::set_step_max].
    #[cfg(feature = "time-limits")]
    pub fn refused_step(&self) -> Option<RefusedStep> {
        let leader = self.follows()?;
        let off = self.follower.limits.step?;
        Some(RefusedStep { leader, off })
    }

    /// Whether the node is the bus's time leader.
    pub const fn is_leader(&self) -> bool {
        self.leader.is_leader()
    }

    /// Whether the node sends the time of the leader it follows to a bus that has none. Never on one bus.
    pub const fn passes_on(&self) -> bool {
        self.leader.passes_on()
    }

    /// Another node sent something on `bus`: with several, for each frame or once for some of them. A bus without other
    /// nodes, as one that is cut, needs no time from this one.
    pub fn heard_on(&mut self, bus: usize, now: DeviceMicros<u64>) {
        self.leader.heard_on(bus, now);
    }

    /// The leader the node follows, `None` while it is the leader itself or hears none.
    pub fn follows(&self) -> Option<NodeId> {
        self.leader.heard().map(|(node, _)| node)
    }

    fn quality(&self, now: DeviceMicros<u64>, clock: &impl BusClock) -> Option<TimeQuality> {
        match (clock.source(now)?, self.leadership) {
            (TimeSource::Bus | TimeSource::Free, Leadership::Never) => None,
            (TimeSource::Free, _) => Some(TimeQuality::WORST),
            (TimeSource::Bus, _) => {
                // as the leader it steers its clock itself, along the line it learned
                let coasts = now.raw().saturating_sub(self.synced_at);
                Some(match coasts < u64::from(HOLDOVER.get()) {
                    true => self.followed.follower(),
                    false => TimeQuality::WORST,
                })
            }
            (TimeSource::Line, leadership) => leadership.quality(TimeQuality::LINE),
            (TimeSource::Host, leadership) => leadership.quality(TimeQuality::HOST),
        }
    }

    /// Takes a Chorus message, and steers `clock` by it. `stamp` is when its frame started on the wire, by the node's
    /// controller; without one the node knows the leader and can't follow it. False for a message that is no sync, a
    /// heartbeat among them, whose unique id it notes.
    ///
    /// A clock that is better than the leader's isn't steered: the node waits to take over with it.
    ///
    /// On several buses it gets the first copy of each message, without a stamp, and [NodeTime::receive_copy] then gets
    /// every copy of a sync, and [NodeTime::heard_on] the buses on which other nodes are.
    pub fn receive(
        &mut self,
        now: DeviceMicros<u64>,
        from: Source,
        stamp: Option<DeviceMicros<u64>>,
        message: &[u8],
        clock: &mut impl BusClock,
    ) -> bool {
        self.others_heard |= matches!(from, Source::Node(_));
        let Some(sync) = wire::read_time_sync(message) else {
            if let Source::Node(from) = from
                && let Some((claim, _)) = wire::heartbeat_claim(message)
            {
                self.leader.heartbeat(from, claim.uid_hash);
            }
            return false;
        };
        let Source::Node(from) = from else {
            return true;
        };
        if !self.follower.limits.may_lead(now, from) {
            return true;
        }
        let before = self.follows();
        let led = self.is_leader();
        let quality = self.quality(now, clock);
        if !self.leader.receive(now, self.own, quality, from, &sync) {
            return true;
        }
        self.tell_lead(led, now, clock);
        let is_another = before != Some(from);
        if is_another {
            self.follower.restart();
        }
        // a leader that gives way had its own time, not that of a leader
        let silence = (!led).then(|| now.raw().saturating_sub(self.synced_at));
        self.follower
            .limits
            .heard_after(now, silence, is_another, self.followed, sync.quality);
        self.followed = sync.quality;
        self.synced_at = now.raw();
        if let Some(stamp) = stamp {
            self.follow(0, now, &sync, stamp, clock);
        }
        true
    }

    /// Takes the copy of a sync that `bus` brought, the first one too, and steers `clock` by it. `stamp` is when its
    /// frame started on that bus. Copies of one bus come in their order. One of a node that isn't the leader followed
    /// tells only that `bus` has a leader, and one of another message nothing.
    pub fn receive_copy(
        &mut self,
        bus: usize,
        now: DeviceMicros<u64>,
        from: Source,
        stamp: DeviceMicros<u64>,
        message: &[u8],
        clock: &mut impl BusClock,
    ) {
        let Source::Node(from) = from else {
            return;
        };
        let Some(sync) = wire::read_time_sync(message) else {
            return;
        };
        if !self.follower.limits.may_lead(now, from) {
            return;
        }
        if BUSES > 1 {
            let led = self.is_leader();
            let quality = self.quality(now, clock);
            self.leader
                .receive_on(bus, now, self.own, quality, from, &sync);
            self.tell_lead(led, now, clock);
        }
        if self.follows() == Some(from) {
            self.follow(bus, now, &sync, stamp, clock);
        }
    }

    /// Tells `clock` when the node became the time leader or is it no more. `led` is whether it was.
    fn tell_lead<C: BusClock>(&self, led: bool, now: DeviceMicros<u64>, clock: &mut C) {
        if !C::IS_BOUNDED || led == self.is_leader() {
            return;
        }
        let lead = (!led).then(|| Lead {
            off: self.others_off(now, clock),
            since: now,
            follow: self.follow_time(),
        });
        clock.lead(lead);
    }

    /// How far the time that the other nodes have is from the line of `clock`, at a takeover.
    fn others_off(&self, now: DeviceMicros<u64>, clock: &impl BusClock) -> Micros<u32> {
        match (&self.follower.fit, clock.line_at(now)) {
            (Some(fit), Some(line)) => {
                let bus = steer(fit, now.raw(), TimeQuality::WORST).shared;
                saturated(bus.raw().abs_diff(line.raw()))
            }
            // alone so far: nobody has a time that it doesn't know of
            _ if !self.others_heard => Micros::new(0),
            // the others may go on by the time of a leader before, which may have been this node before a restart
            _ => STEP_FROM,
        }
    }

    /// How long it takes the other nodes to learn a new line.
    fn follow_time(&self) -> Micros<u32> {
        let period = u32::from(self.leader.period.get()) * 1000;
        Micros::new(period * FOLLOW_SYNCS + FIT.min_span.as_micros() as u32)
    }

    fn follow<C: BusClock>(
        &mut self,
        bus: usize,
        now: DeviceMicros<u64>,
        sync: &TimeSync,
        stamp: DeviceMicros<u64>,
        clock: &mut C,
    ) {
        let waits = self.own.is_some()
            && self
                .quality(now, clock)
                .is_some_and(|quality| quality < sync.quality);
        let before = match C::IS_BOUNDED {
            true => self.follower.last.get(bus).copied().flatten(),
            false => None,
        };
        let steer = self.follower.receive(bus, now, sync, stamp);
        if C::IS_BOUNDED
            && let Some(off) = self.follower.moved(before, sync, stamp)
        {
            clock.doubt(off);
        }
        match steer {
            Some(steer) if !waits => clock.steer(steer),
            Some(steer) if C::IS_BOUNDED => clock.overhear(steer),
            _ => {}
        }
    }

    /// The sync to send now, as each bus has it; `own` as in [TimeLeader::poll_each]. First give [NodeTime::started_on]
    /// what the buses noted.
    pub fn poll_each(
        &mut self,
        now: DeviceMicros<u64>,
        own: Option<Candidate>,
        clock: &mut impl BusClock,
    ) -> Option<SyncsOut<BUSES>> {
        self.own = own;
        let quality = self.quality(now, clock);
        let led = self.is_leader();
        let syncs = self.leader.poll_each(now, own, quality);
        if let Some([first, ..]) = syncs.as_ref().map(|syncs| syncs.as_slice()) {
            self.steer_as_leader(now, first.quality, clock);
        }
        self.tell_lead(led, now, clock);
        let syncs = syncs?;
        let first = syncs.first()?;
        Some(SyncsOut {
            mark: first.seq.get().value(),
            bytes: syncs.map(|sync| wire::time_sync(&sync)),
        })
    }

    /// The leader whose own clock has its time from the bus steers it along the line of the leader that went.
    fn steer_as_leader(
        &self,
        now: DeviceMicros<u64>,
        quality: TimeQuality,
        clock: &mut impl BusClock,
    ) {
        if !self.passes_on()
            && clock.source(now) == Some(TimeSource::Bus)
            && let Some(fit) = &self.follower.fit
        {
            // it carries on the line of the leader that went: its clock coasts no more
            clock.steer(steer(fit, now.raw(), quality));
        }
    }

    /// The sync marked `mark` started at `at` on the wire of `bus`, by the node's controller there.
    pub fn started_on(
        &mut self,
        bus: usize,
        mark: u8,
        at: DeviceMicros<u64>,
        clock: &impl BusClock,
    ) {
        if let Some(shared) = clock.line_at(at) {
            self.leader.started_on(bus, mark, shared);
        }
    }

    /// When to call [NodeTime::started_on] and [NodeTime::poll_each] next, at the latest.
    pub fn poll_at(&self, now: DeviceMicros<u64>) -> DeviceMicros<u64> {
        self.leader.poll_at(now)
    }
}
