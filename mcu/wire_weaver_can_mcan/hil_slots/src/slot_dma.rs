//! What starts the frames of the slots: the interrupt of the timer, or with `slot-dma` a channel of TIM3 and one of DMA1 for
//! each bus.

use core::sync::atomic::AtomicU32;

use embassy_stm32::peripherals::TIM3;
use embassy_stm32::timer::Channel;
use wire_weaver_can_mcan::{McanCan, McanSlotTimer};
use ww_device::Instant;
use ww_device::can::hold::Arming;

use crate::board::{BUSES, SlotTimerParts};
use crate::stats::add;

/// The frames of slots on each bus that the DMA started. Only the timer's interrupt counts them.
pub static STARTED: [AtomicU32; BUSES] = [const { AtomicU32::new(0) }; BUSES];

/// What the driver said when it was asked to have the DMA start a frame, on each bus.
pub static ARMING: [Answers; BUSES] = [const { Answers::new() }; BUSES];

/// Only the timer's interrupt counts them.
pub struct Answers {
    pub armed: AtomicU32,
    /// Another frame was in the way. The interrupt asks again before the slot, which counts too
    pub later: AtomicU32,
    /// The preparation ended after the time of the start
    pub too_late: AtomicU32,
    /// It was too close, or no frame was prepared
    pub never: AtomicU32,
}

impl Answers {
    const fn new() -> Self {
        Answers {
            armed: AtomicU32::new(0),
            later: AtomicU32::new(0),
            too_late: AtomicU32::new(0),
            never: AtomicU32::new(0),
        }
    }

    /// `is_over` when the time of the start had passed before the driver was asked.
    pub fn note(&self, arming: Arming, is_over: bool) {
        let count = match arming {
            Arming::Armed => &self.armed,
            Arming::Later => &self.later,
            Arming::Never if is_over => &self.too_late,
            Arming::Never => &self.never,
        };
        add(count, 1);
    }
}

type Timer = McanSlotTimer<'static, TIM3>;

/// What starts the frames of one bus beside the interrupt.
#[cfg(feature = "slot-dma")]
pub type Starter = wire_weaver_can_mcan::McanSlotDma;
/// Nothing does.
#[cfg(not(feature = "slot-dma"))]
pub struct Starter;

/// The timer of the slots' interrupt on channel 1, with a starter for each bus on the next ones.
#[cfg(feature = "slot-dma")]
pub fn timer(parts: SlotTimerParts, clock: fn() -> (Instant, u16)) -> (Timer, [Starter; BUSES]) {
    use wire_weaver_can_mcan::SlotDmaWords;

    // --8<-- [start:slot_dma]
    // in the AXI SRAM of the STM32H725, which is the RAM of its memory.x
    static WORDS: SlotDmaWords = SlotDmaWords::new();
    let mut timer = McanSlotTimer::new(parts.timer, Channel::Ch1, clock);
    let (first, second) = parts.dma;
    let first = timer.slot_dma(Channel::Ch2, first, &WORDS);
    // --8<-- [end:slot_dma]
    #[cfg(not(feature = "two_buses"))]
    let starters = {
        _ = second;
        [first]
    };
    #[cfg(feature = "two_buses")]
    let starters = [first, timer.slot_dma(Channel::Ch3, second, &WORDS)];
    (timer, starters)
}

/// The timer of the slots' interrupt.
#[cfg(not(feature = "slot-dma"))]
pub fn timer(parts: SlotTimerParts, clock: fn() -> (Instant, u16)) -> (Timer, [Starter; BUSES]) {
    let timer = McanSlotTimer::new(parts.timer, Channel::Ch1, clock);
    (timer, [const { Starter }; BUSES])
}

/// The controller with what starts its slots.
#[cfg(feature = "slot-dma")]
pub fn with_starter(can: McanCan, starter: Starter) -> McanCan {
    can.with_slot_dma(starter)
}

/// The controller as it is.
#[cfg(not(feature = "slot-dma"))]
pub fn with_starter(can: McanCan, _starter: Starter) -> McanCan {
    can
}
