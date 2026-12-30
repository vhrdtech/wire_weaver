//! Prints what the bench measures over RTT, and takes the commands.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use cortex_m::interrupt::InterruptNumber;
use embassy_futures::yield_now;
use embassy_stm32::pac::Interrupt;
use embassy_time::{Duration, Instant, Timer};
use heapless::String;
use rtt_target::{DownChannel, UpChannel};
use wire_weaver_can_mcan::{McanCan, RxLost};
use ww_can_schedule::frame_time;
use ww_chorus::schedule::{BitRate, BitRates};
use ww_device::can::hold::CanHold;

use crate::board::{self, BUSES, DATA_RATE, NOMINAL_RATE};
use crate::cycles::MICRO;
use crate::driver::{self, OnBus, OneBus};
use crate::latency::{AT_ONCE, TO_DRIVER, TO_HANDLER, TO_QUEUED};
use crate::load::{self, STREAMS};
use crate::masked::{self, Part};
use crate::node::{SCHEDULE, TABLE, TO_VALUES, VALUES_LATE};
use crate::slots::{self, ITEMS, OTHER, OTHER_FIRST, OWN, OWN_FIRST, Offsets, VALUES};
use crate::stats::{Range, Spread};
use crate::{costs, slot_dma, stops, trace, watch, who};

/// The longest line.
const LINE_MAX: usize = 160;
/// Where a line of a histogram ends.
const WRAP: usize = 100;
/// The totals come after this many seconds, and on command.
const TOTALS_EVERY: u32 = 10;
/// How long a line waits for the debugger to read the ones before.
const READ_MAX: Duration = Duration::from_millis(50);

/// What the task of the server does while it reads no received frame.
const TURNS: [(&str, &load::Turn); 5] = [
    ("handled a message", &load::HANDLED),
    ("sent a value", &load::SENT_VALUE),
    ("sent a split message", &load::SENT_SPLIT),
    ("other tasks", &load::YIELDED),
    ("wake-up to values", &TO_VALUES),
];

const NAMES: [&str; ITEMS] = ["angle", "torque"];
const RATES: BitRates = BitRates {
    nominal: BitRate::new(NOMINAL_RATE),
    data: Some(BitRate::new(DATA_RATE)),
};
/// Data bytes of the frames of a stop and of a slot.
const STOP_LEN: usize = 8;
const SLOT_LEN: usize = 6;

const HELP: &str = "2 to 8: short the (first) bus for 20 to 80 ms (B135B only); t: totals; r: start the times again; \
                    l: load on or off; s: stops on or off; ?: this text";

/// What the report needs.
pub struct Sources {
    pub up: UpChannel,
    pub down: DownChannel,
    pub cans: [&'static McanCan; BUSES],
    pub buses: [OneBus; BUSES],
    #[cfg(feature = "redundant")]
    pub all: driver::Can,
}

/// The channel to the debugger. It never waits long: lines that nobody reads are dropped and counted.
struct Out {
    up: UpChannel,
    lost: u32,
    is_read: bool,
}

impl Out {
    async fn line(&mut self, text: fmt::Arguments<'_>) {
        let mut line = String::<LINE_MAX>::new();
        // a longer line is cut
        _ = line.write_fmt(text);
        if line.push('\n').is_err() {
            line.pop();
            _ = line.push('\n');
        }
        let start = Instant::now();
        while self.up.write(line.as_bytes()) == 0 {
            if !self.is_read || start.elapsed() > READ_MAX {
                self.is_read = false;
                self.lost = self.lost.wrapping_add(1);
                return;
            }
            Timer::after_millis(1).await;
        }
        self.is_read = true;
        // the server and the values of the next slots don't wait for all lines
        yield_now().await;
    }
}

/// What the numbers of a [Spread] are.
#[derive(Copy, Clone)]
struct Scale {
    /// How many make one of the unit
    per: i32,
    unit: &'static str,
}

const CYCLES: Scale = Scale {
    per: MICRO as i32,
    unit: "us",
};
const MICROS: Scale = Scale { per: 1, unit: "us" };
const MILLIS: Scale = Scale { per: 1, unit: "ms" };

/// The smallest and the largest value, for a person.
struct Shown {
    range: Option<Range>,
    scale: Scale,
}

impl Shown {
    fn write(&self, value: i32, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.scale.per == 1 {
            return write!(f, "{value}");
        }
        let tenths = i64::from(value) * 10 / i64::from(self.scale.per);
        let sign = if tenths < 0 { "-" } else { "" };
        write!(f, "{sign}{}.{}", tenths.abs() / 10, tenths.abs() % 10)
    }
}

impl fmt::Display for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(range) = self.range else {
            return f.write_str("none");
        };
        self.write(range.min, f)?;
        f.write_str(" to ")?;
        self.write(range.max, f)?;
        write!(f, " {}", self.scale.unit)
    }
}

fn recent<const BINS: usize>(spread: &Spread<BINS>, scale: Scale) -> Shown {
    Shown {
        range: spread.take_recent(),
        scale,
    }
}

/// Prints each second, and takes the commands.
#[embassy_executor::task]
pub async fn run(sources: Sources, before: crate::crash::Before) {
    let Sources {
        up,
        mut down,
        cans,
        mut buses,
        #[cfg(feature = "redundant")]
        all,
    } = sources;
    let mut out = Out {
        up,
        lost: 0,
        is_read: true,
    };
    start(&mut out, &before).await;
    let mut next = Instant::now() + Duration::from_secs(1);
    let mut peaks = [0; BUSES];
    let mut stamps = [0u32; BUSES];
    let mut is_asked = false;
    for second in 1u32.. {
        while Instant::now() < next {
            is_asked |= commands(&mut out, &mut down).await;
            while let Ok(event) = watch::EVENTS.try_receive() {
                let at = event.at.as_millis();
                out.line(format_args!("EVENT at {at} ms: {}", event.what))
                    .await;
            }
            Timer::after_millis(10).await;
        }
        next += Duration::from_secs(1);
        for (can, (peak, stamps)) in cans.iter().zip(peaks.iter_mut().zip(&mut stamps)) {
            *peak = (*peak).max(can.take_rx_queue_peak());
            *stamps = stamps.wrapping_add(can.take_lost_tx_stamps());
        }
        each_second(&mut out, second, &mut buses).await;
        if second % TOTALS_EVERY == 0 || is_asked {
            is_asked = false;
            totals(&mut out).await;
            for (bus, can) in cans.iter().enumerate() {
                out.line(format_args!("  driver{}:", OnBus(bus))).await;
                let (peak, stamps) = (peaks[bus], stamps[bus]);
                driver(&mut out, &mut buses[bus], peak, stamps, can.rx_lost()).await;
            }
            #[cfg(feature = "redundant")]
            health(&mut out, all).await;
        }
    }
}

async fn start(out: &mut Out, before: &crate::crash::Before) {
    out.line(format_args!(
        "=== slots bench: {}, node {}, {NOMINAL_RATE} and {DATA_RATE} bit/s",
        board::NAME,
        board::NODE
    ))
    .await;
    out.line(format_args!(
        "start {}, the run before ended with {}",
        before.starts, before.text
    ))
    .await;
    for (item, name) in NAMES.iter().enumerate() {
        let start = |rank| slots::start_of(TABLE, rank, item).unwrap_or(0);
        out.line(format_args!(
            "slots of {name}: rank 0 at {} us, rank 1 at {} us of each {} us",
            start(0),
            start(1),
            TABLE.every.get()
        ))
        .await;
    }
    for bus in 0..BUSES {
        let has = if driver::has_stamps(bus) {
            "has"
        } else {
            "has no"
        };
        let on = OnBus(bus);
        out.line(format_args!("the controller{on} {has} timestamps of TIM3"))
            .await;
    }
    out.line(format_args!(
        "the interrupt of a slot comes {} us early, its frame is started {} us early{}",
        driver::START.wake_ahead.get(),
        driver::START.start_ahead.get(),
        if cfg!(feature = "slot-servo") {
            " at first"
        } else {
            ""
        }
    ))
    .await;
    if cfg!(feature = "slot-dma") {
        out.line(format_args!(
            "a timer and DMA start the frames of slots, the interrupt only those that these didn't"
        ))
        .await;
    }
    let time = |len| frame_time::typical(true, len, RATES).get() / 1000;
    out.line(format_args!(
        "a frame of a slot takes about {} us, that of a stop {} us",
        time(SLOT_LEN),
        time(STOP_LEN)
    ))
    .await;
    for cost in costs::ALL {
        let [first, second, third] = cost.cycles();
        out.line(format_args!(
            "cost of {}: {first}, {second}, {third} cycles",
            cost.name
        ))
        .await;
    }
    out.line(format_args!("{HELP}")).await;
}

/// Whether one of them asked for the totals.
async fn commands(out: &mut Out, down: &mut DownChannel) -> bool {
    let mut is_asked = false;
    let mut keys = [0; 8];
    let count = down.read(&mut keys);
    for key in keys.iter().take(count) {
        match key {
            b'2'..=b'8' => short(out, u64::from(key - b'0') * 10).await,
            b't' => is_asked = true,
            b'r' => {
                clear();
                out.line(format_args!("the times start again, the counts go on"))
                    .await;
            }
            b'l' => switch(out, "load", &load::IS_ON).await,
            b's' => switch(out, "stops", &stops::IS_ON).await,
            b'?' => out.line(format_args!("{HELP}")).await,
            // the end of a line, or nothing the bench knows
            _ => {}
        }
    }
    is_asked
}

#[cfg(feature = "b135b")]
async fn short(out: &mut Out, millis: u64) {
    crate::relay::short(Duration::from_millis(millis));
    out.line(format_args!(
        "the relay shorts the bus{} for {millis} ms",
        OnBus(0)
    ))
    .await;
}

#[cfg(feature = "b129a")]
async fn short(out: &mut Out, _millis: u64) {
    out.line(format_args!("this board has no relay")).await;
}

async fn switch(out: &mut Out, name: &str, is_on: &AtomicBool) {
    let now = !is_on.load(Relaxed);
    is_on.store(now, Relaxed);
    let now = if now { "on" } else { "off" };
    out.line(format_args!("{name} {now}")).await;
}

fn clear() {
    OWN.iter().chain(&OTHER).for_each(slots::Slots::clear);
    OWN_FIRST.clear();
    OTHER_FIRST.clear();
    TO_HANDLER.clear();
    TO_DRIVER.clear();
    TO_QUEUED.clear();
    stops::TO_FUNCTION.clear();
    for (_, turn) in TURNS {
        turn.clear();
    }
    watch::clear();
    masked::clear();
    trace::clear();
}

/// A few lines with the smallest and largest value of this second.
async fn each_second(out: &mut Out, second: u32, buses: &mut [OneBus; BUSES]) {
    let (lost, lost_events) = (out.lost, watch::LOST_EVENTS.load(Relaxed));
    out.line(format_args!(
        "{second} s: lines lost {lost}, events lost {lost_events}"
    ))
    .await;
    for (bus, one) in buses.iter_mut().enumerate() {
        let (sent, on) = (one.slots(0), OnBus(bus));
        let (gaps, longest) = watch::GAPS_ON[bus].get();
        out.line(format_args!(
            "  slots{on}: bus-off {}, own sent {}, dropped {}, of the other {}, gaps {gaps}, longest {longest} us",
            watch::BUS_OFFS[bus].load(Relaxed),
            sent.sent.get(),
            sent.dropped.get(),
            OTHER[bus].frames.load(Relaxed)
        ))
        .await;
        for (name, slots) in [("own", &OWN[bus]), ("other", &OTHER[bus])] {
            let [angle, torque] = &slots.offsets;
            out.line(format_args!(
                "  {name} slots{on}: angle {}, torque {}, missing {}, doubled {}, untimed {}",
                recent(angle, MICROS),
                recent(torque, MICROS),
                slots.missing.load(Relaxed),
                slots.doubled.load(Relaxed),
                slots.untimed.load(Relaxed)
            ))
            .await;
        }
    }
    #[cfg(feature = "slot-servo")]
    start_offsets(out).await;
    if cfg!(feature = "slot-dma") {
        for (bus, started) in slot_dma::STARTED.iter().enumerate() {
            let (on, started) = (OnBus(bus), started.load(Relaxed));
            out.line(format_args!("  slots started by DMA{on}: {started}"))
                .await;
            let asked = &slot_dma::ARMING[bus];
            out.line(format_args!(
                "  arming the DMA{on}: done {}, another frame in the way {}, too late {}, refused {}",
                asked.armed.load(Relaxed),
                asked.later.load(Relaxed),
                asked.too_late.load(Relaxed),
                asked.never.load(Relaxed)
            ))
            .await;
        }
    }
    together(out).await;
    out.line(format_args!(
        "  timer to handler {}, to driver {}, to TXBAR {}",
        recent(&TO_HANDLER, CYCLES),
        recent(&TO_DRIVER, CYCLES),
        recent(&TO_QUEUED, CYCLES)
    ))
    .await;
    out.line(format_args!(
        "  wake-up to values {}, too late for the first slot {}",
        recent(&TO_VALUES, MICROS),
        VALUES_LATE.load(Relaxed)
    ))
    .await;
    out.line(format_args!(
        "  stop to function {}, sent {}, not on all buses {}, unknown {}",
        recent(&stops::TO_FUNCTION, MICROS),
        stops::SENT.load(Relaxed),
        stops::REFUSED.load(Relaxed),
        stops::UNKNOWN.load(Relaxed)
    ))
    .await;
    for handler in trace::HANDLERS.iter().filter(|_| !trace::IS_ON) {
        let [runs, micros, went_by] = handler.load();
        out.line(format_args!(
            "  handler {}: {} runs, {} us each, {} permille of the CPU",
            handler.name,
            runs,
            micros / runs.max(1),
            u64::from(micros) * 1000 / u64::from(went_by.max(1))
        ))
        .await;
    }
    for stream in &STREAMS {
        let count = |count: &AtomicU32| count.load(Relaxed);
        out.line(format_args!(
            "  {}: sent {}, received {}, missing {}, repeated {}, reordered {}, dropped by the sender {}, starts {}",
            stream.name,
            count(&stream.sent),
            count(&stream.received),
            count(&stream.missing),
            count(&stream.repeated),
            count(&stream.reordered),
            count(&stream.dropped),
            count(&stream.starts)
        ))
        .await;
    }
}

/// How long before its slot a frame is started on each bus, as the schedule found it. All buses go by the smallest.
#[cfg(feature = "slot-servo")]
async fn start_offsets(out: &mut Out) {
    for bus in 0..BUSES {
        let on = OnBus(bus);
        match SCHEDULE.start_ahead_on(bus) {
            Some(ahead) => {
                let ahead = ahead.get();
                out.line(format_args!("  start offset{on}: {ahead} us"))
                    .await;
            }
            None => {
                out.line(format_args!("  start offset{on}: no slot was stamped yet"))
                    .await;
            }
        }
    }
}

/// What the buses did together: what reached this board from the other one, and the first copy of each slot.
async fn together(out: &mut Out) {
    let [angles, torques] = &VALUES;
    out.line(format_args!(
        "  from the other board: missing angles {}, torques {}, stops {}; not in order {}, {}, {}",
        angles.missing.load(Relaxed),
        torques.missing.load(Relaxed),
        stops::CALLED.missing.load(Relaxed),
        angles.not_next.load(Relaxed),
        torques.not_next.load(Relaxed),
        stops::CALLED.not_next.load(Relaxed)
    ))
    .await;
    if BUSES == 1 {
        return;
    }
    if !driver::has_all_stamps() {
        out.line(format_args!(
            "  a bus has no timestamps, so the first copies and the gaps are those of the other bus only"
        ))
        .await;
    }
    for (name, copies) in [("own", &OWN_FIRST), ("other", &OTHER_FIRST)] {
        let [angle, torque] = &copies.offsets;
        out.line(format_args!(
            "  first copy of {name} slots: angle {}, torque {}, on no bus {}, not on all {}",
            recent(angle, MICROS),
            recent(torque, MICROS),
            copies.missing.load(Relaxed),
            copies.not_on_all.load(Relaxed)
        ))
        .await;
    }
    for (bus, first) in stops::FIRST_ON.iter().enumerate() {
        out.line(format_args!(
            "  stops that came first{}: {}",
            OnBus(bus),
            first.load(Relaxed)
        ))
        .await;
    }
    let (gaps, longest) = watch::GAPS.get();
    out.line(format_args!(
        "  gaps of own slots on all buses at once {gaps}, longest {longest} us"
    ))
    .await;
}

/// How the redundant node judges each bus.
#[cfg(feature = "redundant")]
async fn health(out: &mut Out, all: driver::Can) {
    for (bus, health) in all.health().iter().enumerate() {
        let (tx, rx, on) = (health.tx, health.rx, OnBus(bus));
        out.line(format_args!(
            "  health{on}: sends {}, times off {}, skipped {}, taken back {}",
            tx.works, tx.times_off, tx.skipped, tx.cancelled
        ))
        .await;
        out.line(format_args!(
            "  health{on}: receives {}, missing {}, differing {}, late {}",
            rx.works, rx.missing, rx.differing, rx.late
        ))
        .await;
    }
}

/// All values so far, with the histograms.
async fn totals(out: &mut Out) {
    out.line(format_args!("--- totals: {}", board::NAME)).await;
    for bus in 0..BUSES {
        for (name, slots) in [("own", &OWN[bus]), ("other", &OTHER[bus])] {
            all_of(out, name, OnBus(bus), &slots.offsets).await;
        }
    }
    if BUSES > 1 {
        for (name, copies) in [("own", &OWN_FIRST), ("other", &OTHER_FIRST)] {
            all_of(out, name, "'s first copy", &copies.offsets).await;
        }
    }
    for n in 0..SCHEDULE.own_slots() {
        let Some(own) = SCHEDULE.slot_stats(n) else {
            continue;
        };
        out.line(format_args!(
            "  slot {} at {} us: sent {}, late {}, empty {}, skipped {}, not sent {}, delayed {}",
            own.index,
            own.slot.start.get(),
            own.stats.sent.get(),
            own.stats.late.get(),
            own.stats.empty.get(),
            own.stats.skipped.get(),
            own.not_sent.get(),
            own.delayed.get()
        ))
        .await;
    }
    histogram(out, "timer to handler", &TO_HANDLER, CYCLES).await;
    histogram(out, "timer to driver", &TO_DRIVER, CYCLES).await;
    histogram(out, "timer to TXBAR", &TO_QUEUED, CYCLES).await;
    out.line(format_args!(
        "  wake-ups by software {}",
        AT_ONCE.load(Relaxed)
    ))
    .await;
    histogram(out, "stop to function", &stops::TO_FUNCTION, MICROS).await;
    for (name, turn) in TURNS {
        histogram(out, name, turn, MICROS).await;
    }
    woken(out).await;
    if cfg!(feature = "b135b") {
        histogram(out, "end of a short to a slot", &watch::TO_SLOT, MILLIS).await;
    }
    if trace::IS_ON {
        traced(out).await;
    }
}

/// Who woke the task of the server, counted from the start.
async fn woken(out: &mut Out) {
    use ww_device::wakes;

    out.line(format_args!(
        "  receive: frames {}, polls without one {}",
        who::FRAMES.get(),
        who::EMPTY.get()
    ))
    .await;
    out.line(format_args!(
        "  rounds of the server: loaded {}, idle {}, full {}",
        who::ROUNDS_LOADED.get(),
        who::ROUNDS_IDLE.get(),
        who::ROUNDS_FULL.get()
    ))
    .await;
    out.line(format_args!(
        "  interrupts: with a frame {}, without {}, slot timer {}, stop {}",
        who::WITH_FRAME.get(),
        who::WITHOUT_FRAME.get(),
        who::SLOT_TIMER.get(),
        who::STOP_LINE.get()
    ))
    .await;
    out.line(format_args!(
        "  wait: slept {}, woken for nothing {}",
        wakes::SLEEPS.get(),
        wakes::FOR_NOTHING.get()
    ))
    .await;
    let ends = wakes::ENDS.iter().zip(&wakes::AT_ONCE).zip(&wakes::WOKEN);
    for ((name, at_once), woken) in ends {
        let (at_once, woken) = (at_once.get(), woken.get());
        if at_once != 0 || woken != 0 {
            out.line(format_args!(
                "  wait ended by {name}: at once {at_once}, after a wake {woken}"
            ))
            .await;
        }
    }
    for (place, polls) in who::PLACES.iter().zip(&who::POLLS) {
        for (causes, count) in polls
            .iter()
            .enumerate()
            .filter(|(_, count)| count.get() != 0)
        {
            let mut names = String::<40>::new();
            for (bit, name) in who::CAUSE_NAMES.iter().enumerate() {
                if causes & 1 << bit != 0 {
                    // all of them fit
                    _ = write!(names, " {name}");
                }
            }
            if names.is_empty() {
                // it fits
                _ = names.push_str(" no interrupt of CAN");
            }
            out.line(format_args!(
                "  task polled while it {place}, after{names}: {}",
                count.get()
            ))
            .await;
        }
    }
}

/// The critical sections and handlers.
async fn traced(out: &mut Out) {
    for (part, name) in Part::ALL {
        let (longest, pc, lr) = masked::longest(part);
        out.line(format_args!(
            "  critical section, {name}: {} at {pc:#010x} or {lr:#010x}",
            up_to(longest)
        ))
        .await;
    }
    for handler in trace::HANDLERS {
        out.line(format_args!(
            "  handler, {}: {} with all that interrupted it",
            handler.name,
            up_to(handler.longest())
        ))
        .await;
    }
    for latest in trace::LATEST {
        before_latest(out, latest).await;
    }
}

const fn up_to(cycles: u32) -> Shown {
    Shown {
        range: Some(Range {
            min: 0,
            max: cycles as i32,
        }),
        scale: CYCLES,
    }
}

/// What ran before the handler that came later than all before, when that is a new one.
async fn before_latest(out: &mut Out, latest: &trace::Latest) {
    let Some(entries) = latest.take() else {
        return;
    };
    out.line(format_args!(
        "  before the latest {}, the newest first:",
        latest.name
    ))
    .await;
    let micros = |cycles| cycles / MICRO;
    for entry in entries.into_iter().flatten() {
        let trace::Entry {
            exception,
            before,
            took,
            pc,
            lr,
            ..
        } = entry;
        let (before, took) = (micros(before), micros(took));
        let who = name_of(exception);
        match entry.what {
            trace::What::Section => {
                out.line(format_args!(
                    "    {before} us before: end of a section of {took} us in {who} at {pc:#010x} or {lr:#010x}"
                ))
                .await;
            }
            trace::What::Starts => {
                out.line(format_args!("    {before} us before: handler {who} starts"))
                    .await;
            }
            trace::What::Ends => {
                out.line(format_args!(
                    "    {before} us before: handler {who} ends after {took} us"
                ))
                .await;
            }
        }
    }
}

/// The name of an exception, as the parts of the firmware have it.
fn name_of(exception: u32) -> &'static str {
    let is = |interrupt: Interrupt| exception == u32::from(interrupt.number()) + 16;
    if exception == 0 {
        "tasks"
    } else if board::LINES_1.iter().any(|line| is(*line)) {
        "stop"
    } else if is(board::SLOT_TIMER) {
        "timer"
    } else if board::LINES_0.iter().any(|line| is(*line)) {
        "frames"
    } else if is(board::VALUES) {
        "values"
    } else if is(board::TIME_DRIVER) {
        "time"
    } else {
        "another"
    }
}

async fn all_of(out: &mut Out, name: &str, of: impl fmt::Display, each: &[Offsets; ITEMS]) {
    for (offsets, value) in each.iter().zip(NAMES) {
        let mut both = String::<40>::new();
        // the names are short
        _ = write!(both, "{name} {value}{of}");
        histogram(out, &both, offsets, MICROS).await;
    }
}

/// The counts of the driver of one bus.
async fn driver(out: &mut Out, bus: &mut OneBus, peak: usize, stamps: u32, lost: RxLost) {
    out.line(format_args!(
        "  driver: values dropped {}, restarts {}, late levels {}, refused {}, lost stamps {stamps}",
        bus.values_dropped(),
        bus.restarts(),
        bus.late_levels(),
        bus.refused()
    ))
    .await;
    let slots = bus.slots(0);
    out.line(format_args!(
        "  driver: slots sent {}, dropped {}, stops in a block {}, RX queue at most {peak}, lost {}, failed sends {}",
        slots.sent.get(),
        slots.dropped.get(),
        slots.stops.get(),
        load::OVERFLOWS.load(Relaxed),
        load::FAILED.load(Relaxed)
    ))
    .await;
    out.line(format_args!(
        "  RX queue: lost stops {}, slots and time {}, ordinary {}",
        lost.stops, lost.urgent, lost.others
    ))
    .await;
}

/// The smallest and largest value, and how many are in each step.
async fn histogram<const BINS: usize>(
    out: &mut Out,
    name: &str,
    spread: &Spread<BINS>,
    scale: Scale,
) {
    let range = spread.all();
    let (below, above) = if range.is_some() {
        spread.outside()
    } else {
        (0, 0)
    };
    out.line(format_args!(
        "  {name}: {}, {} values, {below} below and {above} above the steps",
        Shown { range, scale },
        spread.count()
    ))
    .await;
    if range.is_none() {
        return;
    }
    let mut line = String::<LINE_MAX>::new();
    for (start, count) in spread.steps() {
        // both numbers fit behind the wrap
        _ = write!(line, " {}:{count}", start / scale.per);
        if line.len() > WRAP {
            out.line(format_args!("   {line}")).await;
            line.clear();
        }
    }
    if !line.is_empty() {
        out.line(format_args!("   {line}")).await;
    }
}
