//! What ran before an interrupt that came late: the last critical sections and handlers, each with its time.
//!
//! The longest section alone doesn't tell why a handler came late. Several of them in a row may have kept it waiting, or
//! a handler that isn't below it, or nothing that this firmware knows of. So every section and every handler leaves an
//! entry here, and the entries before the latest slot timer and the latest stop are kept for the report.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};

use cortex_m::register::primask;

use crate::cycles;

/// Whether sections and handlers are timed. It takes about a sixth of the time of an STM32G0B1 at full load, so all other
/// numbers of the bench are those of the firmware only without it.
pub const IS_ON: bool = cfg!(feature = "trace");

/// Entries that are remembered. A handler of a stop leaves some itself before the ones in front of it are kept.
const REMEMBERED: usize = 64;
/// Entries that are kept for the report.
pub const KEPT: usize = 24;
const _: () = assert!(REMEMBERED.is_power_of_two(), "the number of an entry wraps");

/// What an entry tells.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum What {
    /// A critical section ended.
    Section,
    /// A handler began.
    Starts,
    /// A handler returned.
    Ends,
}

/// One entry. Its fields belong together only while nobody writes it.
struct Cell {
    /// The cycle
    at: AtomicU32,
    /// The cycles that it took, 0 for a start
    took: AtomicU32,
    /// [What], and the exception that ran above it
    kind: AtomicU32,
    /// Where a section began, and the return address there
    pc: AtomicU32,
    lr: AtomicU32,
}

impl Cell {
    const NEW: Self = Cell {
        at: AtomicU32::new(0),
        took: AtomicU32::new(0),
        kind: AtomicU32::new(NOTHING),
        pc: AtomicU32::new(0),
        lr: AtomicU32::new(0),
    };

    #[inline(always)]
    fn write(&self, entry: [u32; 5]) {
        let cells = [&self.at, &self.took, &self.kind, &self.pc, &self.lr];
        for (cell, value) in cells.into_iter().zip(entry) {
            cell.store(value, Relaxed);
        }
    }

    fn read(&self) -> [u32; 5] {
        let cells = [&self.at, &self.took, &self.kind, &self.pc, &self.lr];
        cells.map(|cell| cell.load(Relaxed))
    }
}

const NOTHING: u32 = u32::MAX;
const SECTION: u32 = 0;
const STARTS: u32 = 1 << 16;
const ENDS: u32 = 2 << 16;

static ENTRIES: [Cell; REMEMBERED] = [const { Cell::NEW }; REMEMBERED];
/// The number of the next entry, wrapping.
static NEXT: AtomicUsize = AtomicUsize::new(0);

/// The exception that runs, 0 for a task.
#[inline(always)]
pub fn exception() -> u32 {
    // SAFETY: a read without an effect
    unsafe { (*cortex_m::peripheral::SCB::PTR).icsr.read() & 0x1FF }
}

/// Only with the interrupts masked.
#[inline(always)]
fn add(entry: [u32; 5]) {
    let next = NEXT.load(Relaxed);
    if let Some(cell) = ENTRIES.get(next % REMEMBERED) {
        cell.write(entry);
    }
    NEXT.store(next.wrapping_add(1), Relaxed);
}

/// A section of `took` cycles ends now, which began at `pc`. The interrupts are still masked.
#[inline(always)]
pub fn section_ends(took: u32, pc: u32, lr: u32) {
    add([cycles::now(), took, SECTION | exception(), pc, lr]);
}

/// Without the `critical-section` crate, which would measure itself.
fn add_masked(entry: [u32; 5]) {
    let was_on = primask::read().is_active();
    cortex_m::interrupt::disable();
    add(entry);
    if was_on {
        // SAFETY: they were on before
        unsafe { cortex_m::interrupt::enable() };
    }
}

/// The time that a handler takes.
pub struct Handler {
    pub name: &'static str,
    /// Of one run, with all that interrupted it
    longest: AtomicU32,
    runs: AtomicU32,
    /// Of all runs, without what interrupted them, wrapping
    micros: AtomicU32,
    /// The cycles that don't fill a microsecond yet
    rest: AtomicU32,
}

/// The cycles of all handlers that ended, wrapping.
static ENDED: AtomicU32 = AtomicU32::new(0);
/// When the counts began, µs, wrapping.
static SINCE: AtomicU32 = AtomicU32::new(0);

fn micros() -> u32 {
    embassy_time::Instant::now().as_micros() as u32 // wraps after 71 minutes
}

pub static STOP: Handler = Handler::new("stop");
pub static TIMER: Handler = Handler::new("timer");
pub static FRAMES: Handler = Handler::new("frames");
pub static VALUES: Handler = Handler::new("values");
pub static HANDLERS: [&Handler; 4] = [&STOP, &TIMER, &FRAMES, &VALUES];

impl Handler {
    const fn new(name: &'static str) -> Self {
        Handler {
            name,
            longest: AtomicU32::new(0),
            runs: AtomicU32::new(0),
            micros: AtomicU32::new(0),
            rest: AtomicU32::new(0),
        }
    }

    /// A run that began at `start`, when [ENDED] was `ended`. Only with the interrupts masked: a handler that ends between
    /// two of these reads would count twice.
    #[inline(always)]
    fn count(&self, start: u32, ended: u32) {
        let took = cycles::since(start);
        let own = took.wrapping_sub(ENDED.load(Relaxed).wrapping_sub(ended));
        ENDED.store(ended.wrapping_add(took), Relaxed);
        let cycles = self.rest.load(Relaxed).wrapping_add(own);
        let micros = self.micros.load(Relaxed);
        self.micros
            .store(micros.wrapping_add(cycles / cycles::MICRO), Relaxed);
        self.rest.store(cycles % cycles::MICRO, Relaxed);
        let runs = self.runs.load(Relaxed);
        self.runs.store(runs.wrapping_add(1), Relaxed);
    }

    /// Since the last [clear]: the runs, the microseconds they took, and those that went by.
    pub fn load(&self) -> [u32; 3] {
        let went_by = micros().wrapping_sub(SINCE.load(Relaxed));
        [self.runs.load(Relaxed), self.micros.load(Relaxed), went_by]
    }

    /// Runs `f`, the whole handler.
    #[inline(always)]
    pub fn run<R>(&self, f: impl FnOnce() -> R) -> R {
        let (start, ended) = (cycles::now(), ENDED.load(Relaxed));
        if !IS_ON {
            let result = f();
            cortex_m::interrupt::free(|_| self.count(start, ended));
            return result;
        }
        let exception = exception();
        add_masked([start, 0, STARTS | exception, 0, 0]);
        let result = f();
        let took = cycles::since(start);
        if took > self.longest.load(Relaxed) {
            self.longest.store(took, Relaxed);
        }
        add_masked([cycles::now(), took, ENDS | exception, 0, 0]);
        result
    }

    /// In cycles, since the last [clear].
    pub fn longest(&self) -> u32 {
        self.longest.load(Relaxed)
    }
}

/// The entries before one moment, the newest one first.
struct Snapshot {
    at: AtomicU32,
    entries: [Cell; KEPT],
}

impl Snapshot {
    const NEW: Self = Snapshot {
        at: AtomicU32::new(0),
        entries: [const { Cell::NEW }; KEPT],
    };

    /// Keeps the entries before number `next`, for a handler that began at `at`.
    fn take(&self, next: usize, at: u32) {
        self.at.store(at, Relaxed);
        for (n, kept) in self.entries.iter().enumerate() {
            let number = next.wrapping_sub(n + 1);
            if let Some(cell) = ENTRIES.get(number % REMEMBERED) {
                kept.write(cell.read());
            }
        }
    }
}

/// The latest run of a handler since the last [clear], with what ran before it. An interrupt writes one of the two
/// snapshots while the other one is kept.
pub struct Latest {
    pub name: &'static str,
    /// In the unit of the caller, 0 for none
    late: AtomicU32,
    snapshots: [Snapshot; 2],
    /// Which one is written next
    writes: AtomicUsize,
    /// The report has it
    is_told: AtomicBool,
}

/// The latest handler of the slot timer, in cycles.
pub static LATEST_TIMER: Latest = Latest::new("slot timer");
/// The stop that took longest to its function, in µs.
pub static LATEST_STOP: Latest = Latest::new("stop");
/// The handler that found a full RX FIFO with frames lost, the last one. In the number of such handlers since [clear].
pub static LATEST_LOSS: Latest = Latest::new("full RX FIFO");
pub static LATEST: [&Latest; 3] = [&LATEST_TIMER, &LATEST_STOP, &LATEST_LOSS];

impl Latest {
    const fn new(name: &'static str) -> Self {
        Latest {
            name,
            late: AtomicU32::new(0),
            snapshots: [const { Snapshot::NEW }; 2],
            writes: AtomicUsize::new(0),
            is_told: AtomicBool::new(true),
        }
    }

    /// Notes what ran before a handler that began at `at`, when the next entry had the number `next`.
    pub fn note(&self, next: usize, at: u32) {
        if !IS_ON {
            return;
        }
        if let Some(snapshot) = self.snapshots.get(self.writes.load(Relaxed)) {
            snapshot.take(next, at);
        }
    }

    pub fn is_later(&self, late: u32) -> bool {
        IS_ON && late > self.late.load(Relaxed)
    }

    /// What was [noted](Self::note) last is kept, if it was later than all before.
    pub fn keep(&self, late: u32) {
        if !self.is_later(late) {
            return;
        }
        self.late.store(late, Relaxed);
        self.writes.store(1 - self.writes.load(Relaxed), Relaxed);
        self.is_told.store(false, Relaxed);
    }

    /// The next one, which counts instead of being later: what ran before a handler that began at `at`.
    pub fn count(&self, next: usize, at: u32) {
        self.note(next, at);
        self.keep(self.late.load(Relaxed).wrapping_add(1));
    }

    /// The entries of the latest one, once. The newest one is first. With the interrupts masked for the copy, which takes
    /// a few microseconds and is no critical section of the report.
    pub fn take(&self) -> Option<[Option<Entry>; KEPT]> {
        cortex_m::interrupt::free(|_| {
            if self.is_told.swap_true() {
                return None;
            }
            let snapshot = self.snapshots.get(1 - self.writes.load(Relaxed))?;
            let at = snapshot.at.load(Relaxed);
            let mut entries = [None; KEPT];
            for (entry, cell) in entries.iter_mut().zip(&snapshot.entries) {
                *entry = Entry::of(cell.read(), at);
            }
            Some(entries)
        })
    }

    fn clear(&self) {
        self.late.store(0, Relaxed);
        self.is_told.store(true, Relaxed);
    }
}

trait SwapTrue {
    fn swap_true(&self) -> bool;
}

impl SwapTrue for AtomicBool {
    /// The Cortex-M0+ has no swap. The caller masks the interrupts.
    fn swap_true(&self) -> bool {
        let was = self.load(Relaxed);
        self.store(true, Relaxed);
        was
    }
}

/// An entry for the report.
#[derive(Copy, Clone, Debug)]
pub struct Entry {
    pub what: What,
    /// The number of the exception, 0 for a task
    pub exception: u32,
    /// Cycles from there to the start of the handler that was late
    pub before: u32,
    pub took: u32,
    pub pc: u32,
    pub lr: u32,
}

impl Entry {
    fn of([at, took, kind, pc, lr]: [u32; 5], start: u32) -> Option<Self> {
        if kind == NOTHING {
            return None;
        }
        let what = match kind & !0xFFFF {
            SECTION => What::Section,
            STARTS => What::Starts,
            _ => What::Ends,
        };
        Some(Entry {
            what,
            exception: kind & 0xFFFF,
            before: cycles::between(at, start),
            took,
            pc,
            lr,
        })
    }
}

/// The number that the next entry gets.
#[inline(always)]
pub fn next() -> usize {
    NEXT.load(Relaxed)
}

/// Forgets the longest and the latest ones.
pub fn clear() {
    for handler in HANDLERS {
        for count in [
            &handler.longest,
            &handler.runs,
            &handler.micros,
            &handler.rest,
        ] {
            count.store(0, Relaxed);
        }
    }
    SINCE.store(micros(), Relaxed);
    cortex_m::interrupt::free(|_| LATEST.iter().for_each(|latest| latest.clear()));
}
