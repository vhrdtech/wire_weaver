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

use crate::board::{RANK, Watchdog};
use crate::crash;
use crate::node::{CLOCK, SCHEDULE};
use crate::stats::{Spread, add};

/// Two slots of this board that are further apart than this, µs, make a gap. A whole cycle is 10 ms.
const GAP: u32 = 15_000;

/// Events that wait to be printed. Those that find no room are counted.
const EVENTS_MAX: usize = 16;
pub static EVENTS: Channel<CriticalSectionRawMutex, Event, EVENTS_MAX> = Channel::new();
pub static LOST_EVENTS: AtomicU32 = AtomicU32::new(0);

pub static BUS_OFFS: AtomicU32 = AtomicU32::new(0);
/// From the end of a short to the next slot of this board, ms in steps of 5. Only on the board with the relay.
pub static TO_SLOT: Spread<80> = Spread::new(0, 5);

/// The gaps between two slots of this board: how many, the last one and the longest, µs. Written in line 0 of the FDCAN.
static GAPS: AtomicU32 = AtomicU32::new(0);
static LAST_GAP: AtomicU32 = AtomicU32::new(0);
static LONGEST_GAP: AtomicU32 = AtomicU32::new(0);
static LAST_SLOT: AtomicU32 = AtomicU32::new(0);
static HAS_SLOT: AtomicBool = AtomicBool::new(false);
/// When a short ended, until the slot after it, µs
static SHORT_END: AtomicU32 = AtomicU32::new(0);
static WAITS_FOR_SLOT: AtomicBool = AtomicBool::new(false);

/// Something to print with its time.
pub struct Event {
    pub at: Now,
    pub what: What,
}

pub enum What {
    /// How the values go out from now on.
    Sending(Sending),
    /// The controller went bus-off this many times.
    BusOff(u32),
    /// A gap between two slots of this board, µs.
    Gap(u32),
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
            What::BusOff(times) => write!(f, "bus-off, {times} times"),
            What::Gap(gap) => write!(f, "no slot of this board for {gap} us"),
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

/// A slot of this board started on the wire. Called in the interrupt.
pub fn own_slot(at: Instant) {
    let at = at.as_micros() as u32;
    let gap = at.wrapping_sub(LAST_SLOT.load(Relaxed));
    LAST_SLOT.store(at, Relaxed);
    if HAS_SLOT.load(Relaxed) && gap > GAP {
        LAST_GAP.store(gap, Relaxed);
        LONGEST_GAP.store(gap.max(LONGEST_GAP.load(Relaxed)), Relaxed);
        add(&GAPS, 1);
    }
    HAS_SLOT.store(true, Relaxed);
    if WAITS_FOR_SLOT.load(Relaxed) {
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

/// The number of gaps and the longest one, µs.
pub fn gaps() -> (u32, u32) {
    (GAPS.load(Relaxed), LONGEST_GAP.load(Relaxed))
}

/// Forgets the times. The counts go on.
pub fn clear() {
    TO_SLOT.clear();
    LONGEST_GAP.store(0, Relaxed);
}

/// Looks each millisecond, and keeps the watchdog from resetting the board.
#[embassy_executor::task]
pub async fn run(can: &'static McanCan, mut watchdog: Watchdog) {
    let (mut sending, mut gaps) = (None, 0);
    let mut ticker = Ticker::every(embassy_time::Duration::from_millis(1));
    loop {
        watchdog.pet();
        let now = SCHEDULE.sending();
        if sending != Some(now) {
            sending = Some(now);
            tell(What::Sending(now));
        }
        let times = can.take_bus_offs();
        if times > 0 {
            add(&BUS_OFFS, times);
            tell(What::BusOff(times));
        }
        let count = GAPS.load(Relaxed);
        if count != gaps {
            gaps = count;
            tell(What::Gap(LAST_GAP.load(Relaxed)));
        }
        ticker.next().await;
    }
}

/// Forgets old crashes once the board has run for a while, and gives the bus its time from the board with rank 1.
#[embassy_executor::task]
pub async fn each_second() {
    /// UTC when the board started, µs: the start of a cycle, in the year 2027.
    const EPOCH: u64 = 1_800_000_000_000_000;
    let mut ticker = Ticker::every(embassy_time::Duration::from_secs(1));
    for second in 0u32.. {
        if second == crash::STEADY_SECONDS {
            crash::forget();
        }
        if RANK == 1 {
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
