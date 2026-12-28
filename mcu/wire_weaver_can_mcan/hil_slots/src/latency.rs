//! From the match of the slot timer to the frame in the controller.

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use embassy_stm32::pac;
use embassy_stm32::peripherals::TIM3;
use wire_weaver_can_mcan::McanSlotTimer;
use ww_device::Instant;
use ww_device::can::schedule::SlotTimer;
use ww_si::Micros;

use crate::cycles::{self, MICRO};
use crate::stats::{Spread, add};
use crate::trace;

type Timer = McanSlotTimer<'static, TIM3>;
/// Cycles, in steps of a microsecond.
type Cycles = Spread<60>;

/// Until the first line of the handler.
pub static TO_HANDLER: Cycles = Spread::new(0, MICRO as i32);
/// Until the driver got the frame of the first slot of this interrupt.
pub static TO_DRIVER: Cycles = Spread::new(0, MICRO as i32);
/// Until the driver returned. It wrote `TXBAR` shortly before.
pub static TO_QUEUED: Cycles = Spread::new(0, MICRO as i32);
/// Wake-ups that the timer raised by software, as they were due at once: they have no match to count from.
pub static AT_ONCE: AtomicU32 = AtomicU32::new(0);

/// No match to count from.
const NONE: u32 = u32::MAX;
/// The compare value of the wake-up that comes next, or that runs. Only the timer's interrupt uses it.
static MATCH: AtomicU32 = AtomicU32::new(NONE);
/// With less left than this, µs, the driver may raise the interrupt by software.
const SOON: u64 = 5;

/// The slot timer, whose compare value is noted.
pub struct NotedTimer(Timer);

impl NotedTimer {
    pub fn new(timer: Timer) -> Self {
        NotedTimer(timer)
    }
}

impl SlotTimer for NotedTimer {
    const WAIT_MAX: Micros<u32> = <Timer as SlotTimer>::WAIT_MAX;

    fn now(&mut self) -> Instant {
        self.0.now()
    }

    fn wake_at(&mut self, at: Instant) {
        self.0.wake_at(at);
        let left = at.as_micros().saturating_sub(self.0.now().as_micros());
        let compare = if left > SOON {
            // channel 1
            u32::from(pac::TIM3.ccr(0).read().ccr())
        } else {
            add(&AT_ONCE, 1);
            NONE
        };
        MATCH.store(compare, Relaxed);
    }
}

/// The match that `at` counts from. `None` for a wake-up by software.
fn since_match(at: u32) -> Option<i32> {
    let count = u16::try_from(MATCH.load(Relaxed)).ok()?;
    Some(cycles::after_count(count, at))
}

/// The first line of the timer's handler.
#[inline(always)]
pub fn handler_runs() {
    let at = cycles::now();
    if let Some(cycles) = since_match(at) {
        TO_HANDLER.note(cycles);
        let late = cycles.max(0) as u32;
        if trace::LATEST_TIMER.is_later(late) {
            trace::LATEST_TIMER.note(trace::next(), at);
            trace::LATEST_TIMER.keep(late);
        }
    }
}

/// Queues the frame of a slot with `send`. A second one in the same interrupt isn't counted.
#[inline(always)]
pub fn queue_slot(send: impl FnOnce()) {
    let got = cycles::now();
    send();
    let queued = cycles::now();
    if let (Some(got), Some(queued)) = (since_match(got), since_match(queued)) {
        TO_DRIVER.note(got);
        TO_QUEUED.note(queued);
    }
    MATCH.store(NONE, Relaxed);
}
