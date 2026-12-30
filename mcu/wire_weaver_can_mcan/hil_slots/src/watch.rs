//! What happens on the bus while the bench runs: bus-off, the way the values go out, and the gaps between slots.

use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Instant as Now, Ticker};
use wire_weaver_can_mcan::McanCan;
use ww_chorus::time::{Steer, TimeSource};
use ww_chorus::ww_chorus_api::TimeQuality;
use ww_device::Instant;
use ww_device::can::schedule::Sending;
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Ppb};

use crate::board::{BUSES, RANK, TIME_RANK, Watchdog};
use crate::node::{CLOCK, SCHEDULE};
use crate::stats::{Spread, add};
use crate::{crash, driver, load};

/// Two slots of this board that are further apart than this, µs, make a gap. A whole cycle is 10 ms.
const GAP: u32 = 15_000;

/// Events that wait to be printed. Those that find no room are counted.
const EVENTS_MAX: usize = 16;
pub static EVENTS: Channel<CriticalSectionRawMutex, Event, EVENTS_MAX> = Channel::new();
pub static LOST_EVENTS: AtomicU32 = AtomicU32::new(0);

/// Of each bus.
pub static BUS_OFFS: [AtomicU32; BUSES] = [const { AtomicU32::new(0) }; BUSES];
/// From the end of a short to the next slot of this board on the first bus, ms in steps of 5. Only on the board with the relay.
pub static TO_SLOT: Spread<80> = Spread::new(0, 5);

/// The gaps between two slots of this board on each bus, and those on all of them at once. Written in line 0 of the FDCAN.
pub static GAPS_ON: [Gaps; BUSES] = [const { Gaps::new() }; BUSES];
pub static GAPS: Gaps = Gaps::new();
/// When a short ended, until the slot after it, µs
static SHORT_END: AtomicU32 = AtomicU32::new(0);
static WAITS_FOR_SLOT: AtomicBool = AtomicBool::new(false);

/// The gaps between two slots of this board, µs.
pub struct Gaps {
    count: AtomicU32,
    last: AtomicU32,
    longest: AtomicU32,
    /// The start of the last slot
    slot: AtomicU32,
    has_slot: AtomicBool,
}

impl Gaps {
    const fn new() -> Self {
        Gaps {
            count: AtomicU32::new(0),
            last: AtomicU32::new(0),
            longest: AtomicU32::new(0),
            slot: AtomicU32::new(0),
            has_slot: AtomicBool::new(false),
        }
    }

    /// A slot started at `at`.
    fn note(&self, at: u32) {
        let gap = at.wrapping_sub(self.slot.load(Relaxed));
        if self.has_slot.load(Relaxed) {
            if gap as i32 <= 0 {
                // the copy on another bus, which started a little before
                return;
            }
            if gap > GAP {
                self.last.store(gap, Relaxed);
                self.longest
                    .store(gap.max(self.longest.load(Relaxed)), Relaxed);
                add(&self.count, 1);
            }
        }
        self.slot.store(at, Relaxed);
        self.has_slot.store(true, Relaxed);
    }

    /// The number of gaps and the longest one, µs.
    pub fn get(&self) -> (u32, u32) {
        (self.count.load(Relaxed), self.longest.load(Relaxed))
    }
}

/// Something to print with its time.
pub struct Event {
    pub at: Now,
    pub what: What,
}

pub enum What {
    /// How the values go out from now on.
    Sending(Sending),
    /// The controller of a bus went bus-off this many times.
    BusOff { bus: usize, times: u32 },
    /// A gap between two slots of this board, µs.
    Gap(u32),
    /// The server saw that a controller lost received frames this many more times, its RX FIFO was full.
    RxLost(u32),
    /// The relay gets the pulse that ends a short.
    #[cfg_attr(feature = "b129a", expect(dead_code, reason = "it has no relay"))]
    ShortEnds,
}

impl fmt::Display for What {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            What::Sending(Sending::Slots) => f.write_str("the values go out in their slots"),
            What::Sending(Sending::Ordinary(cause)) => {
                write!(f, "the values go out as ordinary messages: {cause}")
            }
            What::BusOff { bus, times } => {
                write!(f, "bus-off{}, {times} times", driver::OnBus(*bus))
            }
            What::Gap(gap) if driver::has_all_stamps() => {
                write!(f, "no slot of this board for {gap} us")
            }
            What::Gap(gap) => write!(
                f,
                "no slot of this board for {gap} us on the buses with timestamps"
            ),
            What::RxLost(times) => write!(f, "a full RX FIFO lost frames, {times} times"),
            What::ShortEnds => f.write_str("the relay ends the short"),
        }
    }
}

fn tell(what: What) {
    let event = Event {
        at: Now::now(),
        what,
    };
    if EVENTS.try_send(event).is_err() {
        // a lost count of lost events only makes the number smaller
        add(&LOST_EVENTS, 1);
    }
}

/// A slot of this board started on the wire of `bus`. Called in the interrupt.
pub fn own_slot(bus: usize, at: Instant) {
    let at = at.as_micros() as u32;
    GAPS.note(at);
    if let Some(gaps) = GAPS_ON.get(bus) {
        gaps.note(at);
    }
    // the relay is on the first bus
    if bus == 0 && WAITS_FOR_SLOT.load(Relaxed) {
        let since = at.wrapping_sub(SHORT_END.load(Relaxed)) as i32;
        // a slot that was on the wire before is none after it
        if since >= 0 {
            TO_SLOT.note(since / 1000);
            WAITS_FOR_SLOT.store(false, Relaxed);
        }
    }
}

/// The relay gets the pulse that opens it.
#[cfg(feature = "b135b")]
pub fn short_ends(at: Now) {
    SHORT_END.store(at.as_micros() as u32, Relaxed);
    WAITS_FOR_SLOT.store(true, Relaxed);
    tell(What::ShortEnds);
}

/// Forgets the times. The counts go on.
pub fn clear() {
    TO_SLOT.clear();
    for gaps in GAPS_ON.iter().chain([&GAPS]) {
        gaps.longest.store(0, Relaxed);
    }
}

/// Looks each millisecond, and keeps the watchdog from resetting the board.
#[embassy_executor::task]
pub async fn run(cans: [&'static McanCan; BUSES], mut watchdog: Watchdog) {
    let (mut sending, mut gaps, mut overflows) = (None, 0, 0);
    let mut ticker = Ticker::every(embassy_time::Duration::from_millis(1));
    loop {
        watchdog.pet();
        let now = SCHEDULE.sending();
        if sending != Some(now) {
            sending = Some(now);
            tell(What::Sending(now));
        }
        for (bus, (can, bus_offs)) in cans.iter().zip(&BUS_OFFS).enumerate() {
            let times = can.take_bus_offs();
            if times > 0 {
                add(bus_offs, times);
                tell(What::BusOff { bus, times });
            }
        }
        let (count, _) = GAPS.get();
        if count != gaps {
            gaps = count;
            tell(What::Gap(GAPS.last.load(Relaxed)));
        }
        let lost = load::OVERFLOWS.load(Relaxed);
        if lost != overflows {
            tell(What::RxLost(lost.wrapping_sub(overflows)));
            overflows = lost;
        }
        ticker.next().await;
    }
}

/// Forgets old crashes once the board has run for a while, and gives the bus its time from the board with [TIME_RANK].
#[embassy_executor::task]
pub async fn each_second() {
    /// UTC when the board started, µs: the start of a cycle, in the year 2027.
    const EPOCH: u64 = 1_800_000_000_000_000;
    let mut ticker = Ticker::every(embassy_time::Duration::from_secs(1));
    for second in 0u32.. {
        if second == crash::STEADY_SECONDS {
            crash::forget();
        }
        if RANK == TIME_RANK {
            let now = Now::now().as_micros();
            // the same line each time, as from a host: without a source of the time no node starts to give it
            let point = Steer {
                local: DeviceMicros::from_raw(now),
                shared: UnixMicros::from_raw(EPOCH + now),
                rate: Ppb::new(0),
                error: Micros::new(1),
                quality: TimeQuality::HOST,
            };
            // no better source is on this bus, so it is never refused
            _ = CLOCK.steer_from(TimeSource::Host, point);
        }
        ticker.next().await;
    }
}
