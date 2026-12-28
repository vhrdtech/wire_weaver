//! Time in cycles of the CPU, and since the last match of the slot timer.
//!
//! The STM32H725 has `CYCCNT`. The Cortex-M0+ of the STM32G0B1 has none, so there SysTick counts the CPU's clock over 24
//! bits. TIM3 runs from the same crystal, so its count tells the cycle in which it matched.

use core::sync::atomic::{AtomicU32, Ordering};

use embassy_stm32::pac;

use crate::board::CPU_MHZ;

/// The cycles of a microsecond.
pub const MICRO: u32 = CPU_MHZ;

/// The bits that the counter has.
const BITS: u32 = if cfg!(feature = "b129a") { 24 } else { 32 };
const MASK: u32 = u32::MAX >> (32 - BITS);
/// A turn of TIM3, which counts 65536 µs.
const TIMER_TURN: u32 = 65_536 * MICRO;

const _: () = {
    assert!(MICRO.is_power_of_two(), "a turn of TIM3 is a mask");
    assert!(MASK % TIMER_TURN == TIMER_TURN - 1, "whole turns of TIM3");
};

/// The cycle in which TIM3 counted to 0.
static PHASE: AtomicU32 = AtomicU32::new(0);

/// Starts the counter.
pub fn start(core: &mut cortex_m::Peripherals) {
    #[cfg(feature = "b129a")]
    {
        core.SYST
            .set_clock_source(cortex_m::peripheral::syst::SystClkSource::Core);
        core.SYST.set_reload(MASK);
        core.SYST.clear_current();
        core.SYST.enable_counter();
        // as a firmware that cares has it: the cache alone holds two lines
        pac::FLASH.acr().modify(|w| w.set_prften(true));
    }
    #[cfg(feature = "b135b")]
    {
        core.DCB.enable_trace();
        cortex_m::peripheral::DWT::unlock();
        core.DWT.enable_cycle_counter();
        // as the board's own firmware has it
        core.SCB.enable_icache();
    }
}

/// The cycles so far, over all bits that the counter has.
#[inline(always)]
pub fn now() -> u32 {
    #[cfg(feature = "b129a")]
    {
        // it counts down
        !cortex_m::peripheral::SYST::get_current() & MASK
    }
    #[cfg(feature = "b135b")]
    {
        cortex_m::peripheral::DWT::cycle_count()
    }
}

/// The cycles since `start`, up to 262 ms on the STM32G0B1.
#[inline(always)]
pub fn since(start: u32) -> u32 {
    now().wrapping_sub(start) & MASK
}

/// The cycles from `start` to `end`, up to 262 ms on the STM32G0B1.
pub fn between(start: u32, end: u32) -> u32 {
    end.wrapping_sub(start) & MASK
}

/// Finds the cycle in which TIM3 counts. TIM3 has to run.
pub fn meet_timer() {
    cortex_m::interrupt::free(|_| {
        let count = || pac::TIM3.cnt().read().cnt();
        let before = count();
        // one count takes 1 µs
        while count() == before {}
        let at = now();
        let zero = at.wrapping_sub(u32::from(before.wrapping_add(1)) * MICRO);
        PHASE.store(zero & MASK, Ordering::Relaxed);
    });
}

/// The cycles from the time that TIM3 counted to `count` until `at`, negative when that is still ahead.
pub fn after_count(count: u16, at: u32) -> i32 {
    let zero = PHASE.load(Ordering::Relaxed);
    let matched = zero.wrapping_add(u32::from(count) * MICRO);
    let cycles = at.wrapping_sub(matched) & (TIMER_TURN - 1);
    if cycles < TIMER_TURN / 2 {
        cycles as i32
    } else {
        cycles as i32 - TIMER_TURN as i32
    }
}
