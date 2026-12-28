//! B129A: STM32G0B1CE with a 12 MHz crystal and a TCAN1044V transceiver.

use canzone::{DataBitTiming, FdCanInstance, FdCanInstances, NominalBitTiming};
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::pac::Interrupt;
use embassy_stm32::peripherals::IWDG;
use embassy_stm32::rcc::mux::Fdcansel;
use embassy_stm32::rcc::{
    Hse, HseMode, Pll, PllMul, PllPreDiv, PllQDiv, PllRDiv, PllSource, Sysclk,
};
use embassy_stm32::time::Hertz;
use embassy_stm32::wdg::IndependentWatchdog;

use super::{Hardware, data, nominal};
use ww_device::can::schedule::SlotStart;
use ww_si::Micros;

pub const NAME: &str = "B129A, STM32G0B1 at 64 MHz";
pub const CPU_MHZ: u32 = 64;
/// Elements of the TX FIFO.
pub const ROOM: usize = 3;

/// The node id of this board and its rank in the group.
pub const NODE: u8 = 1;
pub const OTHER_NODE: u8 = 2;
pub const RANK: u8 = 0;

/// The interrupt of a slot comes 40 us early and waits. A frame starts 12 us after the driver is told to, measured with a
/// `start_ahead` of 0.
pub const START: SlotStart = SlotStart {
    wake_ahead: Micros::new(40),
    start_ahead: Micros::new(12),
};
pub const SLOT_TIMER: Interrupt = Interrupt::TIM3_TIM4;
pub const LINE_0: Interrupt = Interrupt::TIM16_FDCAN_IT0;
pub const LINE_1: Interrupt = Interrupt::TIM17_FDCAN_IT1;
pub const TIME_DRIVER: Interrupt = Interrupt::TIM2;
/// Of the executor for the values. The bench doesn't use this SPI.
pub const VALUES: Interrupt = Interrupt::SPI1;

pub type Watchdog = IndependentWatchdog<'static, IWDG>;
/// How long the tasks may stand still, µs.
const WATCHDOG: u32 = 500_000;

// From 48 MHz, with the sample point at 83 %
pub const NOMINAL: NominalBitTiming = if cfg!(feature = "fast") {
    nominal(1, 39, 8)
} else {
    nominal(1, 79, 16)
};
pub const DATA: DataBitTiming = if cfg!(feature = "fast") {
    data(1, 9, 2)
} else {
    data(1, 19, 4)
};

/// Starts the clocks and puts FDCAN1 on its pins.
pub fn init() -> Hardware {
    let mut config = embassy_stm32::Config::default();
    config.rcc.hse = Some(Hse {
        freq: Hertz::mhz(12),
        mode: HseMode::Oscillator,
    });
    // 192 MHz: a third for the CPU, a quarter for the FDCAN
    config.rcc.pll = Some(Pll {
        source: PllSource::HSE,
        prediv: PllPreDiv::DIV1,
        mul: PllMul::MUL16,
        divp: None,
        divq: Some(PllQDiv::DIV4),
        divr: Some(PllRDiv::DIV3),
    });
    config.rcc.sys = Sysclk::PLL1_R;
    config.rcc.mux.fdcansel = Fdcansel::PLL1_Q;
    let p = embassy_stm32::init(config);
    // the transceiver out of standby for good
    core::mem::forget(Output::new(p.PC13, Level::Low, Speed::Low));

    canzone::embassy::configure_pins!(tx: p.PD1, rx: p.PB8);
    let mut instances = FdCanInstances::new().expect("the FDCAN is taken once");
    let can = instances
        .take_enabled(FdCanInstance::FdCan1)
        .expect("FDCAN1 is taken once");
    let can = can
        .into_config_mode()
        .map_err(|(error, _)| error)
        .expect("the FDCAN has its clock");
    Hardware {
        can,
        timer: p.TIM3,
        watchdog: IndependentWatchdog::new(p.IWDG, WATCHDOG),
    }
}
