//! The two boards of the bench.

use canzone::{
    BitTimingError, ConfigMode, DataBitTiming, FdCan, NominalBitTiming,
    TransceiverDelayCompensation,
};
use embassy_stm32::Peri;
use embassy_stm32::peripherals::TIM3;

#[cfg(feature = "b129a")]
#[path = "board/b129a.rs"]
mod chosen;
#[cfg(feature = "b135b")]
#[path = "board/b135b.rs"]
mod chosen;

pub use chosen::*;

#[cfg(not(any(feature = "b129a", feature = "b135b")))]
compile_error!("choose a board: the feature `b129a` or `b135b`");
#[cfg(all(feature = "b129a", feature = "b135b"))]
compile_error!("choose one board, not both");

#[cfg(all(feature = "fast", feature = "two_buses"))]
compile_error!("the wire of the second bus was shown to work up to 2 Mbit/s: build without `fast`");

/// The buses that both boards are on.
pub const BUSES: usize = if cfg!(feature = "two_buses") { 2 } else { 1 };

/// The rank of the board that gives the buses their time.
///
/// It has to stamp its frames on each bus. On the STM32H725 only FDCAN1 is sure to have the timestamps of TIM3 (RM0468
/// Rev 3 names `fdcan1_ts` and no other), so with two buses it is the B129A.
pub const TIME_RANK: u8 = if cfg!(feature = "two_buses") { 0 } else { 1 };

/// What a board gives the bench.
pub struct Hardware {
    /// One for each bus. Only the first one has a relay.
    pub cans: [FdCan<ConfigMode>; BUSES],
    pub slot_timer: SlotTimerParts,
    /// Resets the board when the tasks stop. Not started yet.
    pub watchdog: Watchdog,
    #[cfg(feature = "b135b")]
    pub relay: crate::relay::Relay,
}

/// What times the slots.
pub struct SlotTimerParts {
    pub timer: Peri<'static, TIM3>,
    /// One for each bus there may be. Both boards have channels with these names.
    #[cfg(feature = "slot-dma")]
    pub dma: (
        Peri<'static, embassy_stm32::peripherals::DMA1_CH1>,
        Peri<'static, embassy_stm32::peripherals::DMA1_CH2>,
    ),
}

/// With `slot-dma`, a frame starts 2 us after the match of the timer, measured in a loopback on both chips.
#[cfg(all(feature = "slot-dma", not(feature = "start_ahead_0")))]
pub const DMA_AHEAD: ww_si::Micros<u32> = ww_si::Micros::new(2);

/// The bit rate of the arbitration, bit/s.
pub const NOMINAL_RATE: u32 = if cfg!(feature = "fast") {
    1_000_000
} else {
    500_000
};
/// The bit rate of the data, bit/s.
pub const DATA_RATE: u32 = if cfg!(feature = "fast") {
    4_000_000
} else {
    2_000_000
};

/// `prescaler`, the time before the sample point and after it, both in time quanta.
const fn nominal(prescaler: u16, seg1: u16, seg2: u8) -> NominalBitTiming {
    match NominalBitTiming::new(prescaler, seg1, seg2, seg2) {
        Ok(timing) => timing,
        Err(_) => panic!("a nominal bit timing out of range"),
    }
}

/// As [nominal], with the delay of the transceiver measured by the controller.
const fn data(prescaler: u8, seg1: u8, seg2: u8) -> DataBitTiming {
    match compensated(prescaler, seg1, seg2) {
        Ok(timing) => timing,
        Err(_) => panic!("a data bit timing out of range"),
    }
}

const fn compensated(prescaler: u8, seg1: u8, seg2: u8) -> Result<DataBitTiming, BitTimingError> {
    let timing = match DataBitTiming::new(prescaler, seg1, seg2, seg2) {
        Ok(timing) => timing,
        Err(error) => return Err(error),
    };
    match TransceiverDelayCompensation::at_sample_point(&timing) {
        Ok(delay) => timing.with_tdc(delay),
        Err(error) => Err(error),
    }
}
