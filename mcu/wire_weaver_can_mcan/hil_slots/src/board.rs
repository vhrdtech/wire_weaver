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

/// What a board gives the bench.
pub struct Hardware {
    pub can: FdCan<ConfigMode>,
    pub timer: Peri<'static, TIM3>,
    /// Resets the board when the tasks stop. Not started yet.
    pub watchdog: Watchdog,
    #[cfg(feature = "b135b")]
    pub relay: crate::relay::Relay,
}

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
