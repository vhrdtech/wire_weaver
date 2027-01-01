//! B129A: STM32G0B1CE with a 12 MHz crystal and a TCAN1044V transceiver. A second bus has no transceiver.

use canzone::{DataBitTiming, FdCanInstance, FdCanInstances, NominalBitTiming};
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::interrupt::Priority;
use embassy_stm32::pac::Interrupt;
use embassy_stm32::peripherals::IWDG;
use embassy_stm32::rcc::mux::Fdcansel;
use embassy_stm32::rcc::{
    Hse, HseMode, Pll, PllMul, PllPreDiv, PllQDiv, PllRDiv, PllSource, Sysclk,
};
use embassy_stm32::time::Hertz;
use embassy_stm32::wdg::IndependentWatchdog;

use super::{BUSES, Hardware, SlotTimerParts, data, nominal};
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
/// How long before a slot its frame is prepared. With two buses that takes longer than 260 us of the default.
pub const SLOT_LEAD: Micros<u32> = match crate::board::BUSES {
    1 => ww_device::can::schedule::LEAD_DEFAULT,
    _ => Micros::new(400),
};
pub const SLOT_TIMER: Interrupt = Interrupt::TIM3_TIM4;
/// Both controllers share the two vectors.
pub const LINES_0: &[Interrupt] = &[Interrupt::TIM16_FDCAN_IT0];
pub const LINES_1: &[Interrupt] = &[Interrupt::TIM17_FDCAN_IT1];
pub const TIME_DRIVER: Interrupt = Interrupt::TIM2;
/// Of the executor for the values. The bench doesn't use this SPI.
pub const VALUES: Interrupt = Interrupt::SPI1;
/// That of the time driver: a Cortex-M0+ has only four.
pub const VALUES_PRIORITY: Priority = Priority::P12;

pub type Watchdog = IndependentWatchdog<'static, IWDG>;
/// How long the tasks may stand still, µs.
const WATCHDOG: u32 = 500_000;

#[cfg(not(any(feature = "two_buses", feature = "one_wire")))]
pub const INSTANCES: [FdCanInstance; BUSES] = [FdCanInstance::FdCan1];
#[cfg(feature = "one_wire")]
pub const INSTANCES: [FdCanInstance; BUSES] = [FdCanInstance::FdCan2];
#[cfg(feature = "two_buses")]
pub const INSTANCES: [FdCanInstance; BUSES] = [FdCanInstance::FdCan1, FdCanInstance::FdCan2];
/// The registers of the second controller.
#[cfg(any(feature = "two_buses", feature = "one_wire"))]
pub const SECOND: embassy_stm32::pac::can::Fdcan = embassy_stm32::pac::FDCAN2;
/// Frames from the second bus that wait for the server, with the stops.
#[cfg(feature = "two_buses")]
pub const RX_FRAMES_2: usize = 66;

// From 48 MHz, with the sample point at 83 %
pub const NOMINAL: NominalBitTiming = if cfg!(feature = "fast") {
    nominal(1, 39, 8)
} else {
    nominal(1, 79, 16)
};
#[cfg(not(feature = "one_wire"))]
const DATA_1: DataBitTiming = if cfg!(feature = "fast") {
    data(1, 9, 2)
} else {
    data(1, 19, 4)
};
#[cfg(not(any(feature = "two_buses", feature = "one_wire")))]
pub const DATA: [DataBitTiming; BUSES] = [DATA_1];
#[cfg(feature = "one_wire")]
pub const DATA: [DataBitTiming; BUSES] = [data(1, 17, 6)];
/// The second bus is sampled at 75 %, as in the test that showed its rate.
#[cfg(feature = "two_buses")]
pub const DATA: [DataBitTiming; BUSES] = [DATA_1, data(1, 17, 6)];

/// Starts the clocks and puts the controllers on their pins.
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

    #[cfg(not(feature = "one_wire"))]
    canzone::embassy::configure_pins!(tx: p.PD1, rx: p.PB8);
    #[cfg(feature = "one_wire")]
    canzone::embassy::configure_pins!(tx_open_drain: p.PB6, rx: p.PB5);
    let mut instances = FdCanInstances::new().expect("the FDCAN is taken once");
    let can = instances
        .take_enabled(INSTANCES[0])
        .expect("each controller is taken once");
    let can = can
        .into_config_mode()
        .map_err(|(error, _)| error)
        .expect("the FDCAN has its clock");
    #[cfg(not(feature = "two_buses"))]
    let cans = [can];
    #[cfg(feature = "two_buses")]
    let cans = {
        // the other board drives the same wire, so a TX that is push-pull stops here, before the controller starts
        canzone::embassy::configure_pins!(tx_open_drain: p.PB6, rx: p.PB5);
        let output = embassy_stm32::pac::GPIOB.otyper().read().ot(6);
        assert_eq!(output.to_bits(), 1, "PB6 is open drain");
        let second = instances
            .take_enabled(FdCanInstance::FdCan2)
            .expect("FDCAN2 is taken once");
        let second = second
            .into_config_mode()
            .map_err(|(error, _)| error)
            .expect("FDCAN2 has the clock of FDCAN1");
        [can, second]
    };
    Hardware {
        cans,
        slot_timer: SlotTimerParts {
            timer: p.TIM3,
            #[cfg(feature = "slot-dma")]
            dma: (p.DMA1_CH1, p.DMA1_CH2),
        },
        watchdog: IndependentWatchdog::new(p.IWDG, WATCHDOG),
    }
}
