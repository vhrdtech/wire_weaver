//! B129A: STM32G0B1CE with a 12 MHz crystal and a TCAN1044V transceiver.

use canzone::{
    ConfigMode, DataBitTiming, FdCan, FdCanInstance, FdCanInstances, NominalBitTiming,
    TransceiverDelayCompensation,
};
use defmt::unwrap;
use embassy_stm32::Config;
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::rcc::mux::Fdcansel;
use embassy_stm32::rcc::{Hse, HseMode, Pll, PllMul, PllPreDiv, PllRDiv, PllSource, Sysclk};
use embassy_stm32::time::Hertz;

pub const NAME: &str = "B129A, STM32G0B1";
/// Elements of the TX FIFO.
pub const ROOM: usize = 3;

/// FDCAN1 on its pins, with a delay compensation that makes every CAN FD frame fail in loopback.
pub fn init() -> FdCan<ConfigMode> {
    let mut config = Config::default();
    config.rcc.hse = Some(Hse {
        freq: Hertz::mhz(12),
        mode: HseMode::Oscillator,
    });
    // the CPU at 64 MHz, the FDCAN on the crystal
    config.rcc.pll = Some(Pll {
        source: PllSource::HSE,
        prediv: PllPreDiv::DIV1,
        mul: PllMul::MUL16,
        divp: None,
        divq: None,
        divr: Some(PllRDiv::DIV3),
    });
    config.rcc.sys = Sysclk::PLL1_R;
    config.rcc.mux.fdcansel = Fdcansel::HSE;
    let p = embassy_stm32::init(config);
    // out of standby for good
    core::mem::forget(Output::new(p.PC13, Level::Low, Speed::Low));

    canzone::embassy::configure_pins!(tx: p.PD1, rx: p.PB8);
    let mut instances = unwrap!(FdCanInstances::new());
    let can = unwrap!(instances.take_enabled(FdCanInstance::FdCan1));
    let mut can = unwrap!(can.into_config_mode());
    can.set_nominal_bit_timing(unwrap!(NominalBitTiming::new(1, 9, 2, 2)));
    let data = unwrap!(DataBitTiming::new(1, 4, 1, 1));
    let delay = unwrap!(TransceiverDelayCompensation::new(27, 0));
    can.set_data_bit_timing(unwrap!(data.with_tdc(delay)));
    can
}
