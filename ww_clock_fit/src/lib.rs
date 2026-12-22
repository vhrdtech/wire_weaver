//! Fits a device's clock as a line over a shared clock, from pairs of timestamps: how fast it runs and what the
//! shared time is at a local one.
//!
//! [Estimator] keeps the samples of a sliding window, picks those with the shortest round trips (their midpoint is
//! closest to when the device read its clock) and fits a line through them. A host samples with round trips
//! (`Clock::now()` calls); a node of a bus gets one-way pairs from the time master's hardware timestamps
//! ([Sample::one_way]).
//!
//! It takes time as numbers (nanoseconds), never reads a clock or sleeps, so tests drive it with simulated devices.
//! It has no dependencies, allocates nothing and computes with 64-bit integers only, for nodes without an FPU: the
//! line is fitted to the offset between the clocks, a small number, not to the times.
//!
//! ```
//! use ww_clock_fit::{Estimator, EstimatorConfig, Sample};
//!
//! // a device whose clock runs 1 % fast and started 5 s before the host's clock
//! let device = |host_ns: u64| (host_ns + 5_000_000_000) / 100 * 101;
//! let mut estimator = Estimator::<64>::new(EstimatorConfig::new());
//! for i in 0..20u64 {
//!     let sent = i * 200_000_000;
//!     // 300 µs there, 300 µs back
//!     let sample = Sample { sent, device: device(sent + 300_000), received: sent + 600_000 };
//!     estimator.add(sample);
//! }
//! let fit = estimator.fit().expect("20 samples over 4 s");
//! assert!((fit.rate_ppb + 9_900_990).abs() < 100);
//! let local = device(3_000_000_000);
//! assert!((fit.shared_at(local) - 3_000_000_000).abs() < 1_000);
//! ```

#![cfg_attr(not(test), no_std)]

use core::time::Duration;

use ww_si::{Micros, Nanos};

/// Parts per billion in one.
const PPB: i64 = 1_000_000_000;

/// One reading of a device's clock: shared time when the request left and when the answer came back, and the
/// device's time in between, all in nanoseconds.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Sample {
    /// Shared time the request was sent at.
    pub sent: u64,
    /// Device time it answered with, unwrapped.
    pub device: u64,
    /// Shared time the answer came back at.
    pub received: u64,
}

impl Sample {
    /// Both clocks read at the same moment, as by the hardware timestamps of one frame at both ends.
    pub const fn one_way(shared: u64, device: u64) -> Self {
        Sample {
            sent: shared,
            device,
            received: shared,
        }
    }

    /// Round trip.
    pub const fn rtt(&self) -> u64 {
        self.received.saturating_sub(self.sent)
    }

    /// Shared time the device most likely read its clock at: the middle of the round trip.
    pub const fn shared_mid(&self) -> u64 {
        self.sent + self.rtt() / 2
    }

    /// Shared minus device time. Differences of the two clocks stay far within 63 bits.
    const fn offset(&self) -> i64 {
        self.shared_mid().wrapping_sub(self.device) as i64
    }
}

/// How [Estimator] picks and fits samples.
#[derive(Copy, Clone, Debug)]
pub struct EstimatorConfig {
    /// Samples older than this (shared time, from the newest) are dropped: long enough to average the jitter and
    /// see the rate well, short enough to follow a clock that drifts with temperature.
    pub window: Duration,
    /// Most samples kept, the oldest go first; the estimator's `N` when it is less.
    pub max_samples: usize,
    /// Share of the window's samples, the ones with the shortest round trips, the line is fitted to, in percent.
    pub keep_percent: u8,
    /// Fewest samples (after the filter) a fit needs.
    pub min_samples: usize,
    /// Shortest span of device time the samples must cover before the rate is trusted.
    pub min_span: Duration,
    /// With a rate known from before ([Estimator::set_prior]): the samples must cover this span of device time before
    /// their own rate replaces it. Until then the fit takes the known rate and fits only the offset, from the first
    /// sample on: a young fit's rate is off by the jitter over its span (100 µs over 1 s is 100 ppm), a known one by
    /// what the clock drifted since.
    pub prior_span: Duration,
}

impl EstimatorConfig {
    /// For round trips over USB or a network: 30 s window, up to 512 samples, the best half fitted, from 4 samples
    /// over 1 s on; a known rate is kept for the first 20 s (10 s of USB full-speed jitter pin the samples' own rate
    /// to tens of ppm only).
    pub const fn new() -> Self {
        EstimatorConfig {
            window: Duration::from_secs(30),
            max_samples: 512,
            keep_percent: 50,
            min_samples: 4,
            min_span: Duration::from_secs(1),
            prior_span: Duration::from_secs(20),
        }
    }
}

impl Default for EstimatorConfig {
    /// [EstimatorConfig::new].
    fn default() -> Self {
        Self::new()
    }
}

/// What [Estimator::add] did with a sample.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Added {
    /// Kept for the next fit.
    Kept,
    /// The device's time went backwards (it restarted): the earlier samples were dropped, this one starts over.
    Restarted,
    /// Received before it was sent: not kept.
    Invalid,
}

/// Fits device time to shared time from [Sample]s, up to `N` of them (24 bytes each), see the [crate docs](crate).
#[derive(Clone, Debug)]
pub struct Estimator<const N: usize> {
    config: EstimatorConfig,
    /// A ring: `len` samples from `first` on, in the order they were added
    samples: [Sample; N],
    first: usize,
    len: usize,
    /// Rate known from before in ppb, see [Estimator::set_prior]
    prior: Option<i32>,
}

impl<const N: usize> Estimator<N> {
    /// Without samples. `N` is at least 2.
    pub const fn new(config: EstimatorConfig) -> Self {
        const {
            assert!(N >= 2, "a line needs two samples");
        }
        Estimator {
            config,
            samples: [Sample::one_way(0, 0); N],
            first: 0,
            len: 0,
            prior: None,
        }
    }

    /// A rate known from before, in ppb ([Fit::rate_ppb] of an earlier fit of the same device): fits use it from the
    /// first sample on, until the samples cover [EstimatorConfig::prior_span]. `None` forgets it.
    pub fn set_prior(&mut self, rate_ppb: Option<i32>) {
        self.prior = rate_ppb.filter(|rate| i64::from(*rate) > -PPB);
    }

    /// Adds a sample, in shared time order.
    pub fn add(&mut self, sample: Sample) -> Added {
        if sample.received < sample.sent {
            return Added::Invalid;
        }
        let restarted = self.iter().last().is_some_and(|s| sample.device < s.device);
        if restarted {
            self.clear();
        }
        let window = nanos(self.config.window).get();
        let most = self.config.max_samples.clamp(2, N);
        while let Some(oldest) = self.oldest() {
            let too_old = sample.received.saturating_sub(oldest.received) > window;
            if !too_old && self.len < most {
                break;
            }
            self.first = (self.first + 1) % N;
            self.len -= 1;
        }
        if let Some(slot) = self.samples.get_mut((self.first + self.len) % N) {
            *slot = sample;
            self.len += 1;
        }
        if restarted {
            Added::Restarted
        } else {
            Added::Kept
        }
    }

    /// Drops every sample (the device reconnected or a clock was set).
    pub fn clear(&mut self) {
        self.first = 0;
        self.len = 0;
    }

    /// Samples in the window.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the window holds no sample.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Device time between the window's oldest and newest sample, in ns.
    pub fn span(&self) -> u64 {
        span(self.iter())
    }

    /// Shortest round trip in the window.
    pub fn min_rtt(&self) -> Option<u64> {
        self.iter().map(Sample::rtt).min()
    }

    fn oldest(&self) -> Option<Sample> {
        self.iter().next().copied()
    }

    fn iter(&self) -> impl Iterator<Item = &Sample> + Clone {
        // two runs, not a modulo per sample
        let end = self.first + self.len;
        let head = self.samples.get(self.first..end.min(N)).unwrap_or_default();
        let tail = self
            .samples
            .get(..end.saturating_sub(N))
            .unwrap_or_default();
        head.iter().chain(tail)
    }

    /// The line through the window's best samples, once there are enough of them over a long enough span; with a
    /// [prior](Self::set_prior) rate, the line of that rate through them from the first sample on, until they
    /// cover [EstimatorConfig::prior_span].
    pub fn fit(&self) -> Option<Fit> {
        let keep = (self.len * usize::from(self.config.keep_percent))
            .div_ceil(100)
            .max(self.config.min_samples)
            .min(self.len);
        let mut kept = [true; N];
        if keep < self.len {
            // a sample is in when fewer than `keep` are better: no sort, whose code is larger than the rest
            for (sample, kept) in self.iter().zip(&mut kept) {
                let rank = (sample.rtt(), sample.sent);
                let better = self.iter().filter(|s| (s.rtt(), s.sent) < rank).count();
                *kept = better < keep;
            }
        }
        let best = self
            .iter()
            .zip(&kept)
            .filter_map(|(sample, kept)| kept.then_some(sample));
        let newest = best.clone().last()?;
        let covered = span(best.clone());
        if let Some(rate) = self.prior
            && covered < nanos(self.config.prior_span).get()
        {
            return Some(line(best, newest, Some(rate), covered));
        }
        if keep < self.config.min_samples.max(2)
            || covered < nanos(self.config.min_span).get().max(1)
        {
            return None;
        }
        Some(line(best, newest, None, covered))
    }
}

/// A duration in nanoseconds, without `as_nanos`'s 128 bits.
const fn nanos(d: Duration) -> Nanos<u64> {
    let secs = d.as_secs().saturating_mul(1_000_000_000);
    Nanos::new(secs.saturating_add(d.subsec_nanos() as u64))
}

/// Device time between the first and the last of `samples`: `add` keeps them in device order.
fn span<'a>(mut samples: impl Iterator<Item = &'a Sample>) -> u64 {
    let Some(first) = samples.next() else {
        return 0;
    };
    samples.last().map_or(0, |last| last.device - first.device)
}

/// `value × rate`, the rate in ppb, rounded towards zero.
const fn mul_ppb(value: i64, rate_ppb: i32) -> i64 {
    let rate = rate_ppb as i64;
    value / PPB * rate + value % PPB * rate / PPB
}

/// `num / den × 1000^thousands / 2^shift`, rounded down and saturating.
fn ratio(num: u64, den: u64, thousands: u32, shift: u32) -> u64 {
    // room for the remainder × 1000 below
    let spare = 10u32.saturating_sub(den.leading_zeros());
    let (num, den) = (num >> spare, (den >> spare).max(1));
    let (mut quotient, mut rest) = (num / den, num % den);
    for _ in 0..thousands {
        rest *= 1000;
        quotient = quotient.saturating_mul(1000).saturating_add(rest / den);
        rest %= den;
    }
    quotient >> shift
}

/// Least squares of the offset over device time through `best`, at the device time of `newest`; with a `known` rate
/// only the offset is fitted. `covered` is the span of `best` in ns.
fn line<'a>(
    best: impl Iterator<Item = &'a Sample> + Clone,
    newest: &Sample,
    known: Option<i32>,
    covered: u64,
) -> Fit {
    // Sums of up to 512 products must fit in 63 bits: device time in 24 bits and offsets in 29, both relative to the
    // newest sample. Dropped bits of the device time cost their weight times the rate, a few ns.
    let x_shift = 40u32.saturating_sub(covered.leading_zeros());
    let points = best.clone().map(|s| {
        (
            s.device.wrapping_sub(newest.device) as i64,
            s.offset().wrapping_sub(newest.offset()),
        )
    });
    let largest = points
        .clone()
        .map(|(_, y)| y.unsigned_abs())
        .max()
        .unwrap_or(0);
    let y_shift = 35u32.saturating_sub(largest.leading_zeros());
    let n = best.clone().count().max(1) as i64;
    let (sum_x, sum_y) = points.clone().fold((0i64, 0i64), |(sx, sy), (x, y)| {
        (sx.saturating_add(x), sy.saturating_add(y))
    });
    let (mean_x, mean_y) = (sum_x / n, sum_y / n);
    let (mut rate_ppb, mut rate_sensitivity) = (known.unwrap_or(0), 0);
    if known.is_none() {
        let (mut xx, mut xy, mut abs) = (0i64, 0i64, 0i64);
        for (x, y) in points.clone() {
            let (x, y) = ((x - mean_x) >> x_shift, (y - mean_y) >> y_shift);
            xx += x * x;
            xy += x * y;
            abs += x.abs();
        }
        let xx = xx.unsigned_abs().max(1);
        // the offset has at most 1 bit per bit of device time, so y_shift stays below x_shift for any rate that fits
        let shift = x_shift.saturating_sub(y_shift);
        let rate = ratio(xy.unsigned_abs(), xx, 3, shift);
        let rate = i32::try_from(rate).unwrap_or(i32::MAX);
        rate_ppb = if xy < 0 { -rate } else { rate };
        rate_sensitivity = ratio(abs.unsigned_abs(), xx, 5, x_shift);
    }
    let at_newest = mean_y - mul_ppb(mean_x, rate_ppb);
    let mut squares = 0u64;
    for (x, y) in points {
        let e = (y - at_newest - mul_ppb(x, rate_ppb)).unsigned_abs();
        squares = squares.saturating_add(e.saturating_mul(e));
    }
    let rtts = best.map(Sample::rtt);
    Fit {
        local: newest.device,
        shared: (newest.shared_mid() as i64).wrapping_add(at_newest),
        rate_ppb,
        min_rtt: rtts.clone().min().unwrap_or(0),
        max_rtt: rtts.max().unwrap_or(0),
        used: n as usize,
        residual_rms: (squares / n as u64).isqrt(),
        rate_sensitivity,
        prior: known.is_some(),
    }
}

/// A device's clock as a line: shared time over device (local) time, in nanoseconds.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Fit {
    /// Device time of the reference point (the newest sample's).
    pub local: u64,
    /// Shared time at `local`.
    pub shared: i64,
    /// Shared rate minus local rate in parts per billion, as `SteerPoint::rate` has it.
    pub rate_ppb: i32,
    /// Shortest round trip of the samples used.
    pub min_rtt: u64,
    /// Longest round trip of the samples used.
    pub max_rtt: u64,
    /// Samples the line was fitted to.
    pub used: usize,
    /// RMS distance of those samples from the line, in nanoseconds: the jitter left after the filter.
    pub residual_rms: u64,
    /// How far the rate moves at most per microsecond of error in the samples' shared times, in 10⁻¹² (`Σ|x - x̄| /
    /// Σ(x - x̄)²` over their device times); 0 for a [prior](Fit::prior) rate. See [Fit::rate_bound_ppb].
    pub rate_sensitivity: u64,
    /// The rate is the [prior](Estimator::set_prior) one, not the samples' own yet.
    pub prior: bool,
}

impl Fit {
    /// Shared time at device time `local`.
    pub const fn shared_at(&self, local: u64) -> i64 {
        let passed = local.wrapping_sub(self.local) as i64;
        self.shared + passed + mul_ppb(passed, self.rate_ppb)
    }

    /// Device time at shared time `shared`, negative for one before the device started.
    pub const fn local_at(&self, shared: i64) -> i64 {
        let passed = shared - self.shared;
        // 1 / (1 + rate) - 1; the rate is above -1
        let rate = self.rate_ppb as i64;
        let inverse = -rate * PPB / (PPB + rate);
        self.local as i64 + passed + passed / PPB * inverse + passed % PPB * inverse / PPB
    }

    /// The fit's own error estimate, as `SteerPoint::error` has it: half the shortest round trip (where in
    /// it the device read its clock is unknown) plus twice the scatter of the samples, rounded up.
    pub fn error(&self) -> Micros<u32> {
        let ns = (self.min_rtt / 2).saturating_add(self.residual_rms.saturating_mul(2));
        Micros::new(u32::try_from(ns.div_ceil(1000)).unwrap_or(u32::MAX))
    }

    /// How far [Fit::rate_ppb] can be from the device's true rate at most, in ppb, for a clock that ticks in
    /// steps of `resolution`; `None` for a [prior](Fit::prior) rate, which the samples didn't measure.
    ///
    /// A bound, not an estimate: the device read its clock somewhere within each round trip, so every sample's
    /// shared time is within half its round trip of the true one (and its device time within a tick), whatever the
    /// load. Round trips of milliseconds over a short span give a wide bound; the typical error is far smaller.
    pub fn rate_bound_ppb(&self, resolution: Nanos<u64>) -> Option<u32> {
        if self.prior {
            return None;
        }
        let tick = resolution.get() as i64;
        let tick = (tick + mul_ppb(tick, self.rate_ppb)).unsigned_abs() + 1;
        let error_ns = (self.max_rtt / 2).saturating_add(tick);
        // one more of each: both are rounded down
        let bound = error_ns.saturating_mul(self.rate_sensitivity + 1);
        Some(u32::try_from(bound / 1_000_000 + 1).unwrap_or(u32::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A simulated device clock: `rate` device ns per host ns, starting at `start` device ns at host time 0, plus a
    /// slow wander of `wander` ppb per second of host time (temperature).
    #[derive(Copy, Clone)]
    struct SimClock {
        start: f64,
        rate: f64,
        wander: f64,
    }

    impl SimClock {
        fn at(&self, host: u64) -> u64 {
            let t = host as f64;
            let rate = self.rate + self.wander * 1e-9 * t / 1e9;
            (self.start + t * rate) as u64
        }

        /// Host time when this device reads `local`, by bisection.
        fn host_at(&self, local: u64) -> f64 {
            let (mut lo, mut hi) = (0u64, 1u64 << 50);
            while hi - lo > 1 {
                let mid = (lo + hi) / 2;
                if self.at(mid) < local {
                    lo = mid
                } else {
                    hi = mid
                }
            }
            hi as f64
        }
    }

    /// Deterministic jitter: xorshift.
    struct Jitter(u64);

    impl Jitter {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        /// 0..max
        fn below(&mut self, max: u64) -> u64 {
            self.next() % max
        }
    }

    /// Polls `clock` every `poll` ns for `duration` ns of host time like a USB FS link: each way waits for the
    /// next 1 ms frame (0..1 ms) plus up to `extra` ns, and one sample in ten is slow (a busy host, 2..5 ms).
    fn run(
        clock: SimClock,
        duration: u64,
        poll: u64,
        extra: u64,
        seed: u64,
    ) -> (Estimator<512>, u64) {
        run_with(
            Estimator::new(EstimatorConfig::default()),
            clock,
            duration,
            poll,
            extra,
            seed,
        )
    }

    fn run_with(
        mut e: Estimator<512>,
        clock: SimClock,
        duration: u64,
        poll: u64,
        extra: u64,
        seed: u64,
    ) -> (Estimator<512>, u64) {
        let mut j = Jitter(seed);
        let mut t = 0;
        while t < duration {
            let there = 50_000 + j.below(1_000_000) + j.below(extra.max(1));
            let mut back = 50_000 + j.below(1_000_000) + j.below(extra.max(1));
            if j.below(10) == 0 {
                back += 2_000_000 + j.below(3_000_000);
            }
            let s = Sample {
                sent: t,
                device: clock.at(t + there),
                received: t + there + back,
            };
            assert_eq!(e.add(s), Added::Kept);
            t += poll;
        }
        (e, t)
    }

    #[test]
    fn hsi_one_percent_fast_over_usb_fs() {
        let clock = SimClock {
            start: 7e9,
            rate: 1.01,
            wander: 0.0,
        };
        let (e, end) = run(clock, 20_000_000_000, 200_000_000, 0, 1);
        let fit = e.fit().unwrap();
        // rate to a few ppm
        let want = (1.0 / 1.01 - 1.0) * 1e9;
        assert!(
            (fit.rate_ppb as f64 - want).abs() < 5_000.0,
            "{}",
            fit.rate_ppb
        );
        // offset now, and 10 s ahead (holdover on the fit), to well under a ms
        for host in [end, end + 10_000_000_000] {
            let local = clock.at(host);
            let err = fit.shared_at(local) as f64 - clock.host_at(local);
            assert!(err.abs() < 300_000.0, "at {host}: {err} ns");
        }
        // the best half of the samples: the slow ones are out
        assert!(fit.min_rtt < 1_000_000);
        assert!(fit.residual_rms < 400_000, "{}", fit.residual_rms);
    }

    #[test]
    fn crystal_and_wander_follow() {
        // 30 ppm slow, drifting 0.2 ppm per second, polled for 2 minutes
        let clock = SimClock {
            start: 0.0,
            rate: 1.0 - 30e-6,
            wander: 200.0,
        };
        let (e, end) = run(clock, 120_000_000_000, 200_000_000, 200_000, 7);
        let fit = e.fit().unwrap();
        let local = clock.at(end);
        let err = fit.shared_at(local) as f64 - clock.host_at(local);
        assert!(err.abs() < 500_000.0, "{err} ns");
        // the window holds the last 30 s only
        assert!(e.len() <= 151, "{}", e.len());
    }

    #[test]
    fn many_seeds_stay_within_bounds() {
        for seed in 1..50 {
            let clock = SimClock {
                start: 1e9 * seed as f64,
                rate: 1.0 + (seed as f64 - 25.0) * 4e-4,
                wander: 0.0,
            };
            let (e, end) = run(clock, 10_000_000_000, 100_000_000, 100_000, seed);
            let fit = e.fit().unwrap();
            let local = clock.at(end);
            let err = fit.shared_at(local) as f64 - clock.host_at(local);
            assert!(err.abs() < 400_000.0, "seed {seed}: {err} ns");
            let want = (1.0 / clock.rate - 1.0) * 1e9;
            // 10 s of FS jitter (up to 2 ms a round trip) pins the rate to tens of ppm; 20 s and more to a few
            assert!(
                (fit.rate_ppb as f64 - want).abs() < 50_000.0,
                "seed {seed}: {} vs {want}, err {err}",
                fit.rate_ppb
            );
        }
    }

    #[test]
    fn the_rate_bound_holds() {
        for seed in 1..50 {
            let clock = SimClock {
                start: 1e9 * seed as f64,
                rate: 1.0 + (seed as f64 - 25.0) * 4e-4,
                wander: 0.0,
            };
            // short and jittery, as on a loaded PC: up to 10 ms extra each way
            let (e, _) = run(clock, 2_000_000_000, 50_000_000, 10_000_000, seed);
            let fit = e.fit().unwrap();
            let want = (1.0 / clock.rate - 1.0) * 1e9;
            let bound = fit.rate_bound_ppb(Nanos::new(1)).unwrap();
            assert!(
                (fit.rate_ppb as f64 - want).abs() <= bound as f64 + 1.0,
                "seed {seed}: {} vs {want}, bound {bound}",
                fit.rate_ppb
            );
        }
    }

    #[test]
    fn no_fit_until_enough_span() {
        let clock = SimClock {
            start: 0.0,
            rate: 1.0,
            wander: 0.0,
        };
        let (e, _) = run(clock, 800_000_000, 100_000_000, 0, 3);
        assert!(e.fit().is_none(), "8 samples over 0.7 s");
        let (e, _) = run(clock, 1_400_000_000, 100_000_000, 0, 3);
        assert!(e.fit().is_some());
    }

    #[test]
    fn a_known_rate_fits_from_the_first_sample() {
        let clock = SimClock {
            start: 3e9,
            rate: 1.01,
            wander: 0.0,
        };
        // the cache's rate, 2 ppm off what the clock does today
        let rate = -9_900_990 + 2_000;
        let mut e = Estimator::new(EstimatorConfig::default());
        e.set_prior(Some(rate));
        let (e, end) = run_with(e, clock, 1, 100_000_000, 0, 5);
        let fit = e.fit().expect("one sample is enough");
        assert!(fit.prior);
        let local = clock.at(end);
        // within the sample's round trip (up to ~2.1 ms on FS)
        let err = fit.shared_at(local) as f64 - clock.host_at(local);
        assert!(err.abs() < 2_100_000.0, "{err} ns");
        // 5 s later: the offset from the best of 50 samples, the rate still the cache's
        let mut e2 = Estimator::new(EstimatorConfig::default());
        e2.set_prior(Some(rate));
        let (e2, end) = run_with(e2, clock, 5_000_000_000, 100_000_000, 0, 5);
        let fit = e2.fit().unwrap();
        assert!(fit.prior && fit.rate_ppb == rate);
        let local = clock.at(end);
        let err = fit.shared_at(local) as f64 - clock.host_at(local);
        assert!(err.abs() < 600_000.0, "{err} ns");
        // past the prior span the samples' own rate takes over
        let mut e3 = Estimator::new(EstimatorConfig::default());
        e3.set_prior(Some(rate));
        let (e3, _) = run_with(e3, clock, 25_000_000_000, 200_000_000, 0, 5);
        assert!(!e3.fit().unwrap().prior);
    }

    #[test]
    fn restart_and_invalid_samples() {
        let mut e = Estimator::<8>::new(EstimatorConfig::default());
        let s = |sent: u64, device: u64| Sample {
            sent,
            device,
            received: sent + 1000,
        };
        assert_eq!(e.add(s(0, 5_000)), Added::Kept);
        assert_eq!(e.add(s(10, 6_000)), Added::Kept);
        assert_eq!(e.add(s(20, 100)), Added::Restarted);
        assert_eq!(e.len(), 1);
        let bad = Sample {
            sent: 30,
            device: 200,
            received: 29,
        };
        assert_eq!(e.add(bad), Added::Invalid);
        assert_eq!(e.len(), 1);
    }

    #[test]
    fn one_way_pairs_at_utc_with_microsecond_stamps() {
        // a node's 16 pairs at 4 Hz against UTC, both ends cut to whole µs
        const UTC: u64 = 1_797_000_000_000_000_000;
        for ppm in [-10_000i64, -100, -3, 0, 7, 50, 10_000] {
            let device = |t: u64| 5_000_000_000 + (t as i64 + t as i64 * ppm / 1_000_000) as u64;
            let us = |ns: u64| ns / 1000 * 1000;
            let config = EstimatorConfig {
                keep_percent: 100,
                ..EstimatorConfig::new()
            };
            let mut e = Estimator::<16>::new(config);
            let mut t = 0;
            for i in 0..100u64 {
                t = i * 250_000_000 + i * i * 7_919;
                e.add(Sample::one_way(us(UTC + t), us(device(t))));
            }
            assert_eq!(e.len(), 16);
            let fit = e.fit().unwrap();
            // both cuts are half a µs on average, so they cancel
            for ahead in [0, 1_000_000_000] {
                let err = fit.shared_at(device(t + ahead)) - (UTC + t + ahead) as i64;
                assert!(err.abs() < 1_000, "{ppm} ppm, {ahead} ahead: {err} ns");
            }
            let back = fit.local_at((UTC + t) as i64) - device(t) as i64;
            assert!(back.abs() < 1_000, "{ppm} ppm: {back} ns");
            assert!(fit.error().get() <= 2, "{}", fit.error().get());
        }
    }

    #[test]
    fn a_full_ring_and_extreme_rates_do_not_overflow() {
        // half and twice the speed over an hour, all 512 samples: the largest sums
        for (num, den) in [(1, 2), (2, 1)] {
            let config = EstimatorConfig {
                window: Duration::from_secs(4000),
                keep_percent: 100,
                ..EstimatorConfig::new()
            };
            let mut e = Estimator::<512>::new(config);
            for i in 0..600u64 {
                let t = i * 7_000_000_000;
                e.add(Sample::one_way(t, t * num / den));
            }
            assert_eq!(e.len(), 512);
            let fit = e.fit().unwrap();
            let want = (den as f64 / num as f64 - 1.0) * 1e9;
            assert!((fit.rate_ppb as f64 - want).abs() < 100.0, "{fit:?}");
        }
    }
}
