//! Numbers that one interrupt or the tasks write, and the report reads.
//!
//! Each has one writer, so a load and a store are enough and no interrupt waits for them. The report asks the writer to
//! start again instead of writing itself.

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};

/// Adds `n` to `count`, of which the caller is the only writer.
pub fn add(count: &AtomicU32, n: u32) {
    count.store(count.load(Relaxed).wrapping_add(n), Relaxed);
}

/// The smallest and the largest value.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Range {
    pub min: i32,
    pub max: i32,
}

struct Extremes {
    min: AtomicI32,
    max: AtomicI32,
}

impl Extremes {
    const fn new() -> Self {
        Extremes {
            min: AtomicI32::new(i32::MAX),
            max: AtomicI32::new(i32::MIN),
        }
    }

    fn clear(&self) {
        self.min.store(i32::MAX, Relaxed);
        self.max.store(i32::MIN, Relaxed);
    }

    fn note(&self, value: i32) {
        if value < self.min.load(Relaxed) {
            self.min.store(value, Relaxed);
        }
        if value > self.max.load(Relaxed) {
            self.max.store(value, Relaxed);
        }
    }

    /// `None` without a value.
    fn get(&self) -> Option<Range> {
        let range = Range {
            min: self.min.load(Relaxed),
            max: self.max.load(Relaxed),
        };
        (range.min <= range.max).then_some(range)
    }
}

/// How values are spread: the smallest, the largest and a histogram of `BINS` steps.
pub struct Spread<const BINS: usize> {
    /// Where the first step begins.
    from: i32,
    /// How long a step is.
    step: i32,
    all: Extremes,
    /// Since the last look at them.
    recent: Extremes,
    count: AtomicU32,
    below: AtomicU32,
    bins: [AtomicU32; BINS],
    above: AtomicU32,
    clear_all: AtomicBool,
    clear_recent: AtomicBool,
}

impl<const BINS: usize> Spread<BINS> {
    pub const fn new(from: i32, step: i32) -> Self {
        assert!(step > 0, "a step is longer than 0");
        Spread {
            from,
            step,
            all: Extremes::new(),
            recent: Extremes::new(),
            count: AtomicU32::new(0),
            below: AtomicU32::new(0),
            bins: [const { AtomicU32::new(0) }; BINS],
            above: AtomicU32::new(0),
            clear_all: AtomicBool::new(false),
            clear_recent: AtomicBool::new(false),
        }
    }

    /// Takes a value. Only its one writer calls it.
    pub fn note(&self, value: i32) {
        if self.clear_all.load(Relaxed) {
            self.all.clear();
            for count in [&self.count, &self.below, &self.above] {
                count.store(0, Relaxed);
            }
            self.bins.iter().for_each(|bin| bin.store(0, Relaxed));
            self.clear_all.store(false, Relaxed);
        }
        if self.clear_recent.load(Relaxed) {
            self.recent.clear();
            self.clear_recent.store(false, Relaxed);
        }
        self.all.note(value);
        self.recent.note(value);
        add(&self.count, 1);
        let offset = value.saturating_sub(self.from);
        let bin = match usize::try_from(offset.div_euclid(self.step)) {
            Ok(bin) => self.bins.get(bin).unwrap_or(&self.above),
            Err(_) => &self.below,
        };
        add(bin, 1);
    }

    /// Starts again with the next value.
    pub fn clear(&self) {
        self.clear_all.store(true, Relaxed);
        self.clear_recent.store(true, Relaxed);
    }

    /// The values since the last call, `None` without one.
    pub fn take_recent(&self) -> Option<Range> {
        if self.clear_recent.load(Relaxed) {
            return None;
        }
        let range = self.recent.get();
        self.clear_recent.store(true, Relaxed);
        range
    }

    /// All values, `None` without one.
    pub fn all(&self) -> Option<Range> {
        if self.clear_all.load(Relaxed) {
            return None;
        }
        self.all.get()
    }

    pub fn count(&self) -> u32 {
        if self.clear_all.load(Relaxed) {
            return 0;
        }
        self.count.load(Relaxed)
    }

    /// The values below and above the histogram.
    pub fn outside(&self) -> (u32, u32) {
        (self.below.load(Relaxed), self.above.load(Relaxed))
    }

    /// The steps that have values: where each begins, and how many.
    pub fn steps(&self) -> impl Iterator<Item = (i32, u32)> + '_ {
        let bins = self.bins.iter().map(|bin| bin.load(Relaxed));
        let starts = (0..).map(|n| self.from + n * self.step);
        starts.zip(bins).filter(|(_, count)| *count > 0)
    }
}
