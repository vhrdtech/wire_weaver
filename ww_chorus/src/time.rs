//! The bus's shared time (CBUS-5), sans-IO: one time master sends [TimeSync] to every node, and the nodes follow it with
//! their own clocks. No node needs a host on Data0 for a request at a shared time or a bit-rate switch of the bus.
//!
//! [NodeTime] is a node's part, [TimeMaster] alone a host's. Each sync carries the time at which the one before it
//! started on the wire, as the master's controller measured it. A node measures the same moment with its own
//! controller, so software delays are in neither time.
//!
//! - **Who is master:** the best clock, by (quality, node id), the lower the better. A master that hears a better one
//!   stops at once. A standby starts when it heard none for [SILENCE] and 20 ms per node id more, or when its own
//!   quality is better than the one it hears: an equal one never takes over. A clock that never had the time never
//!   sends.
//! - **When the master goes:** a node that followed it carries its line on ([Steer] from the last fit), one quality
//!   worse, and gives the bus back once a better clock returns.
//! - **What a node drops:** a pair of times whose sync was lost between them, and one far off the line. Three far off
//!   in a row mean that the master's time stepped: the node starts over, with the rate it knows.

use core::time::Duration;

use ww_chorus_api::{NodeId, TimeQuality, TimeSync, TimeSyncSeq};
use ww_clock_fit::{Estimator, EstimatorConfig, Fit, Sample};
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Millis, Nanos, Ppb};

use wire_weaver::shrink_wrap::un::{U4, U52};

use crate::discovery::Source;
use crate::wire;

/// How long the bus is without a time master before a standby takes over, 20 ms per node id added.
pub const SILENCE: Micros<u32> = Micros::new(3_000_000);

/// The time between two syncs by default: 0.05 % of a 1 Mbit/s bus, 0.5 % at 125 kbit/s.
pub const PERIOD: Millis<u16> = Millis::new(250);

/// The wait for each node id before a standby takes over, in µs: the lowest id starts alone.
const SILENCE_PER_ID: u64 = 20_000;

/// A master asks for the time of its sync this long after it handed it to the medium, in µs: a clock that is steered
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

/// Pairs far off the line in a row after which the master's time stepped.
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

/// Where a node's shared clock has its time from, the best first.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TimeSource {
    /// A sync line of the node itself.
    Line,
    /// The bus's time master.
    Bus,
    /// A host that steers the node over its own link.
    Host,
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
    /// How far `shared` may be off the master's time.
    pub error: Micros<u32>,
}

/// A node's shared clock, which the firmware gives: the one it serves as `ww_timebase::Clock`.
pub trait BusClock {
    /// Where its time is from, or was from last while it coasts. `None` for a clock without the time.
    fn source(&self) -> Option<TimeSource>;

    /// The shared time it showed at `local`, some ms ago. `None` without the time.
    fn shared_at(&self, local: DeviceMicros<u64>) -> Option<UnixMicros<u64>>;

    /// A point of the bus's time, once or more a second: the source [TimeSource::Bus]. The clock ranks its sources
    /// itself, a sync line before the bus and the bus before a host.
    fn steer(&mut self, steer: Steer);
}

/// Another master.
#[derive(Copy, Clone, Debug)]
struct Heard {
    from: NodeId,
    quality: TimeQuality,
    /// Raw µs of its last sync
    at: u64,
}

/// Whether this clock is the bus's time master, and its syncs. For a host by itself, for a node in [NodeTime]. Times
/// `now` are the owner's own, from any start.
pub struct TimeMaster {
    period: Millis<u16>,
    /// The next sync's number
    seq: u8,
    /// Raw µs of the next sync while master
    next_at: Option<u64>,
    /// Raw µs from when on the last sync's time can be asked for, until it is known
    stamp_at: Option<u64>,
    /// When the sync before `seq` started, raw UTC, 0 while not known
    started: u64,
    heard: Option<Heard>,
    /// Raw µs since when no master was heard, `None` before the first poll
    silent_from: Option<u64>,
}

impl TimeMaster {
    /// A standby that sends each `period` once it is master: 100 ms to 1 s, a period outside is taken as the nearest
    /// one ([PERIOD] is the default).
    pub const fn new(period: Millis<u16>) -> Self {
        let period = match period.get() {
            0..100 => Millis::new(100),
            1001.. => Millis::new(1000),
            _ => period,
        };
        TimeMaster {
            period,
            seq: 0,
            next_at: None,
            stamp_at: None,
            started: 0,
            heard: None,
            silent_from: None,
        }
    }

    /// Whether it sends the bus's time.
    pub const fn is_master(&self) -> bool {
        self.next_at.is_some()
    }

    /// The master it hears, `None` while it is the master itself or there is none.
    pub fn heard(&self) -> Option<(NodeId, TimeQuality)> {
        self.heard.map(|heard| (heard.from, heard.quality))
    }

    /// Takes the sync of another master; `own` and `quality` as in [TimeMaster::poll]. Whether it is the one to follow.
    pub fn receive(
        &mut self,
        now: DeviceMicros<u64>,
        own: Option<NodeId>,
        quality: Option<TimeQuality>,
        from: NodeId,
        sync: &TimeSync,
    ) -> bool {
        if own == Some(from) {
            return false;
        }
        let rank = |quality: TimeQuality, node: NodeId| (quality, node.0.0);
        let theirs = rank(sync.quality, from);
        if self.is_master() {
            if let (Some(own), Some(quality)) = (own, quality)
                && rank(quality, own) < theirs
            {
                return false;
            }
            self.stop();
        } else if let Some(heard) = self.heard
            && heard.from != from
            && now.raw().saturating_sub(heard.at) < u64::from(SILENCE.get())
            && rank(heard.quality, heard.from) < theirs
        {
            return false;
        }
        self.heard = Some(Heard {
            from,
            quality: sync.quality,
            at: now.raw(),
        });
        true
    }

    fn stop(&mut self) {
        self.next_at = None;
        self.stamp_at = None;
        self.started = 0;
    }

    /// The next sync to send, to every node at the most urgent priority. `own` is the sender's node id, `None` for one
    /// that can't be master: without an id, or on a medium that doesn't tell when a frame started. `quality` is that of
    /// its clock now, `None` without the time.
    pub fn poll(
        &mut self,
        now: DeviceMicros<u64>,
        own: Option<NodeId>,
        quality: Option<TimeQuality>,
    ) -> Option<TimeSync> {
        let now = now.raw();
        let silent_from = *self.silent_from.get_or_insert(now);
        if let Some(heard) = self.heard
            && now.saturating_sub(heard.at) >= u64::from(SILENCE.get())
        {
            self.silent_from = Some(heard.at);
            self.heard = None;
        }
        let (Some(own), Some(quality)) = (own, quality) else {
            if self.is_master() {
                self.stop();
                self.silent_from = Some(now);
            }
            return None;
        };
        let next_at = match (self.next_at, self.heard) {
            (Some(next_at), _) => next_at,
            (None, Some(heard)) if quality < heard.quality => now,
            (None, None)
                if now.saturating_sub(self.silent_from.unwrap_or(silent_from)) >= silence(own) =>
            {
                now
            }
            (None, _) => return None,
        };
        if now < next_at {
            return None;
        }
        self.heard = None;
        let sync = TimeSync {
            seq: TimeSyncSeq::new(U4::new(self.seq)?),
            quality,
            prev: UnixMicros::from_raw(U52::new(self.started)?),
        };
        self.seq = (self.seq + 1) & 0xf;
        self.started = 0;
        self.stamp_at = Some(now + STAMP_WAIT);
        // a late poll doesn't make the next one early
        self.next_at = Some(now + u64::from(self.period.get()) * 1000);
        Some(sync)
    }

    /// The sync `seq` started on the wire at `at`, by the clock it tells the time of. One that isn't the last is
    /// ignored.
    pub fn started(&mut self, seq: u8, at: UnixMicros<u64>) {
        if self.is_master() && seq == self.seq.wrapping_sub(1) & 0xf {
            self.started = at.raw();
            self.stamp_at = None;
        }
    }

    /// When to ask for the time of the last sync, call [TimeMaster::started] with it and [TimeMaster::poll] next, at the
    /// latest.
    pub fn poll_at(&self, now: DeviceMicros<u64>, own: Option<NodeId>) -> DeviceMicros<u64> {
        let now = now.raw();
        let at = match (self.next_at, own) {
            (Some(next_at), _) => match self.stamp_at {
                Some(stamp_at) if stamp_at > now => stamp_at.min(next_at),
                _ => next_at,
            },
            (None, None) => now + STANDBY_POLL,
            (None, Some(own)) => {
                let last = self.heard.map(|heard| heard.at).or(self.silent_from);
                let start = last.map_or(now, |last| last + silence(own));
                // one past already waits for the clock to get the time
                if start > now {
                    start.min(now + STANDBY_POLL)
                } else {
                    now + STANDBY_POLL
                }
            }
        };
        DeviceMicros::from_raw(at)
    }
}

/// How long `own` waits for a master before it takes over, in µs.
fn silence(own: NodeId) -> u64 {
    u64::from(SILENCE.get()) + SILENCE_PER_ID * u64::from(own.0.0)
}

/// The sync a node waits for the time of.
#[derive(Copy, Clone, Debug)]
struct Last {
    seq: u8,
    /// Raw µs since boot when it started, by the node's controller
    stamp: u64,
}

/// A node's line through the master's times.
struct Follower {
    pairs: Estimator<PAIRS>,
    /// The last line, that of the master before until `pairs` gave one
    fit: Option<Fit>,
    /// `fit` is the line of `pairs`
    fitted: bool,
    last: Option<Last>,
    outliers: u8,
    delay: Nanos<u32>,
}

impl Follower {
    const fn new() -> Self {
        Follower {
            pairs: Estimator::new(FIT),
            fit: None,
            fitted: false,
            last: None,
            outliers: 0,
            delay: Nanos::new(0),
        }
    }

    /// Another master: its times are its own, the rate of the node's crystal stays.
    fn restart(&mut self) {
        self.drop_pairs();
        self.last = None;
        self.outliers = 0;
    }

    fn drop_pairs(&mut self) {
        self.pairs.clear();
        self.fitted = false;
    }

    fn receive(&mut self, sync: &TimeSync, stamp: DeviceMicros<u64>) -> Option<Steer> {
        let seq = sync.seq.get().value();
        let stamp = stamp.raw();
        let before = self.last.replace(Last { seq, stamp })?;
        let prev = sync.prev.raw().value();
        if prev == 0
            || seq != (before.seq + 1) & 0xf
            || stamp.saturating_sub(before.stamp) > PAIR_MAX
        {
            return None;
        }
        self.pair(prev * 1000, before.stamp * 1000)
    }

    /// Both times in ns.
    fn pair(&mut self, shared: u64, stamp: u64) -> Option<Steer> {
        let local = stamp.saturating_sub(u64::from(self.delay.get()));
        if let Some(fit) = self.fit
            && self.fitted
        {
            let off = fit.shared_at(local).abs_diff(shared as i64);
            // 50 ppm of drift since the line's last pair
            if off > OUTLIER + local.saturating_sub(fit.local) / 20_000 {
                self.outliers += 1;
                if self.outliers < OUTLIERS_MAX {
                    return None;
                }
                self.drop_pairs();
            }
        }
        self.outliers = 0;
        self.pairs.add(Sample::one_way(shared, local));
        let fit = self.pairs.fit()?;
        if fit.residual_rms > SCATTER {
            self.drop_pairs();
            return None;
        }
        if !fit.prior && self.pairs.span() >= FIT.prior_span.as_micros() as u64 * 1000 {
            self.pairs.set_prior(Some(fit.rate_ppb));
        }
        self.fit = Some(fit);
        self.fitted = true;
        Some(steer(&fit, fit.local / 1000))
    }
}

/// The point of `fit` at the node's time `local`, in µs.
fn steer(fit: &Fit, local: u64) -> Steer {
    let shared = fit.shared_at(local * 1000).max(0) as u64;
    Steer {
        local: DeviceMicros::from_raw(local),
        shared: UnixMicros::from_raw((shared + 500) / 1000),
        rate: Ppb::new(fit.rate_ppb),
        // the stamps' own step, at both ends
        error: Micros::new(fit.error().get().saturating_add(1)),
    }
}

/// A sync to send, to every node at the most urgent priority.
#[derive(Debug, PartialEq, Eq)]
pub struct SyncOut<'b> {
    /// What the medium notes the time of its frame under, for [NodeTime::started].
    pub mark: u8,
    pub bytes: &'b [u8],
}

/// A node's part in the bus's time: it follows the time master, and is the master when its clock is the best one. In a
/// `static` (`const fn new`).
pub struct NodeTime {
    master: TimeMaster,
    follower: Follower,
    /// Of the master followed last
    followed: TimeQuality,
    /// The node's id at the last poll, `None` when it can't be master
    own: Option<NodeId>,
}

impl NodeTime {
    /// A standby that follows, and sends each `period` once it is master, see [TimeMaster::new].
    pub const fn new(period: Millis<u16>) -> Self {
        NodeTime {
            master: TimeMaster::new(period),
            follower: Follower::new(),
            followed: TimeQuality::WORST,
            own: None,
        }
    }

    /// How long a frame takes from the master to this node: 5 ns per metre of cable and what the transceivers add. 0 by
    /// default.
    pub fn set_delay(&mut self, delay: Nanos<u32>) {
        self.follower.delay = delay;
    }

    /// Whether the node sends the bus's time.
    pub const fn is_master(&self) -> bool {
        self.master.is_master()
    }

    /// The master the node follows, `None` while it is the master itself or hears none.
    pub fn follows(&self) -> Option<NodeId> {
        self.master.heard().map(|(node, _)| node)
    }

    fn quality(&self, clock: &impl BusClock) -> Option<TimeQuality> {
        Some(match clock.source()? {
            TimeSource::Line => TimeQuality::LINE,
            TimeSource::Host => TimeQuality::HOST,
            TimeSource::Bus => self.followed.follower(),
        })
    }

    /// Takes a Chorus message, and steers `clock` by it. `stamp` is when its frame started on the wire, by the node's
    /// controller; without one the node knows the master and can't follow it. False for a message that is no sync.
    pub fn receive(
        &mut self,
        now: DeviceMicros<u64>,
        from: Source,
        stamp: Option<DeviceMicros<u64>>,
        message: &[u8],
        clock: &mut impl BusClock,
    ) -> bool {
        let Some(sync) = wire::read_time_sync(message) else {
            return false;
        };
        let Source::Node(from) = from else {
            return true;
        };
        let before = self.follows();
        let quality = self.quality(clock);
        if !self.master.receive(now, self.own, quality, from, &sync) {
            return true;
        }
        if before != Some(from) {
            self.follower.restart();
        }
        self.followed = sync.quality;
        if let Some(stamp) = stamp
            && let Some(steer) = self.follower.receive(&sync, stamp)
        {
            clock.steer(steer);
        }
        true
    }

    /// The sync to send now, written into `buf` (8 bytes); `own` as in [TimeMaster::poll]. First give
    /// [NodeTime::started] what the medium noted.
    pub fn poll_transmit<'b>(
        &mut self,
        now: DeviceMicros<u64>,
        own: Option<NodeId>,
        clock: &mut impl BusClock,
        buf: &'b mut [u8],
    ) -> Option<SyncOut<'b>> {
        self.own = own;
        let quality = self.quality(clock);
        let sync = self.master.poll(now, own, quality)?;
        if clock.source() == Some(TimeSource::Bus)
            && let Some(fit) = &self.follower.fit
        {
            // it carries on the line of the master that went: its clock coasts no more
            clock.steer(steer(fit, now.raw()));
        }
        let bytes = buf.get_mut(..wire::TIME_SYNC_LEN)?;
        bytes.copy_from_slice(&wire::time_sync(&sync));
        Some(SyncOut {
            mark: sync.seq.get().value(),
            bytes,
        })
    }

    /// The sync marked `mark` started on the wire at `at`, by the node's controller.
    pub fn started(&mut self, mark: u8, at: DeviceMicros<u64>, clock: &impl BusClock) {
        if let Some(shared) = clock.shared_at(at) {
            self.master.started(mark, shared);
        }
    }

    /// When to call [NodeTime::started] and [NodeTime::poll_transmit] next, at the latest.
    pub fn poll_at(&self, now: DeviceMicros<u64>) -> DeviceMicros<u64> {
        self.master.poll_at(now, self.own)
    }
}
