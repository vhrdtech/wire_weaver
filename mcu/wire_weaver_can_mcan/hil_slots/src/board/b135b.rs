//! B135B: STM32H725IG with a 24 MHz oscillator, an ADM3050E transceiver and a relay on the bus.
//!
//! The CPU runs at 128 MHz here, so its latencies are upper limits for a firmware that runs it faster.

use canzone::{DataBitTiming, DataFieldSize, FdCanInstance, FdCanInstances, NominalBitTiming};
use embassy_stm32::pac::Interrupt;
use embassy_stm32::pac::rcc::vals::{Pllm, Plln, Pllsrc};
use embassy_stm32::peripherals::IWDG1;
use embassy_stm32::rcc::mux::Fdcansel;
use embassy_stm32::rcc::{
    AHBPrescaler, APBPrescaler, Hse, HseMode, Pll, PllDiv, SupplyConfig, Sysclk, VoltageScale,
};
use embassy_stm32::time::Hertz;
use embassy_stm32::wdg::IndependentWatchdog;

use super::{Hardware, data, nominal};
use crate::relay::{self, Relay};
use ww_device::can::schedule::SlotStart;
use ww_si::Micros;

pub const NAME: &str = "B135B, STM32H725 at 128 MHz";
pub const CPU_MHZ: u32 = 128;
/// Elements of the TX FIFO.
pub const ROOM: usize = 8;

/// The node id of this board and its rank in the group.
pub const NODE: u8 = 2;
pub const OTHER_NODE: u8 = 1;
pub const RANK: u8 = 1;

/// The interrupt of a slot comes 40 us early and waits. A frame starts 7 us after the driver is told to, measured with a
/// `start_ahead` of 0.
pub const START: SlotStart = SlotStart {
    wake_ahead: Micros::new(40),
    start_ahead: Micros::new(7),
};
pub const SLOT_TIMER: Interrupt = Interrupt::TIM3;
pub const LINE_0: Interrupt = Interrupt::FDCAN1_IT0;
pub const LINE_1: Interrupt = Interrupt::FDCAN1_IT1;
pub const TIME_DRIVER: Interrupt = Interrupt::TIM8_BRK_TIM12;
/// Of the executor for the values. The bench doesn't use this SPI.
pub const VALUES: Interrupt = Interrupt::SPI1;

pub type Watchdog = IndependentWatchdog<'static, IWDG1>;
/// How long the tasks may stand still, µs. Short, because the relay may short the bus meanwhile.
const WATCHDOG: u32 = 50_000;

/// Elements for filters. A receiver of stops needs two for each filter.
const FILTERS: u8 = 6;

// From 64 MHz, with the sample point at 83 % as on B129A
pub const NOMINAL: NominalBitTiming = if cfg!(feature = "fast") {
    nominal(1, 52, 11)
} else {
    nominal(1, 106, 21)
};
pub const DATA: DataBitTiming = if cfg!(feature = "fast") {
    data(1, 12, 3)
} else {
    data(1, 26, 5)
};

/// Starts the clocks, opens the relay and puts FDCAN1 on its pins.
pub fn init() -> Hardware {
    // before the clocks, whose start can fail: the bus may be shorted since before the reset
    relay::open_first();
    let p = embassy_stm32::init(clocks());
    let relay = Relay::new(p.PC13, p.PE4);

    canzone::embassy::configure_pins!(tx: p.PB9, rx: p.PB8);
    let (mut instances, builder) = FdCanInstances::new().expect("the FDCAN is taken once");
    let size = DataFieldSize::_64Bytes;
    let (layout, _) = builder
        .allocate_11bit_filters(0)
        .and_then(|b| b.allocate_29bit_filters(FILTERS))
        .and_then(|b| b.allocate_rx_fifo0_buffers(8, size))
        .and_then(|b| b.allocate_rx_fifo1_buffers(4, size))
        .map(|b| b.skip_dedicated_buffers())
        .and_then(|b| b.allocate_tx_event_fifo_buffers(8))
        .map(|b| b.tx_buffer_element_size(size))
        .and_then(|b| b.allocate_fifo_or_queue(ROOM as u8))
        .and_then(|b| b.allocate_triggers(0))
        .ok()
        .expect("the message RAM has room for it");
    let can = instances
        .take_enabled(FdCanInstance::FdCan1)
        .expect("FDCAN1 is taken once");
    let mut can = can
        .into_config_mode()
        .map_err(|(error, _)| error)
        .expect("the FDCAN has its clock");
    can.set_layout(layout).expect("a layout of this controller");
    Hardware {
        can,
        timer: p.TIM3,
        watchdog: IndependentWatchdog::new(p.IWDG1, WATCHDOG),
        relay,
    }
}

fn clocks() -> embassy_stm32::Config {
    let mut config = embassy_stm32::Config::default();
    config.rcc.hse = Some(Hse {
        freq: Hertz::mhz(24),
        mode: HseMode::Bypass,
    });
    // 256 MHz: a half for the CPU, a quarter for the FDCAN
    config.rcc.pll1 = Some(Pll {
        source: Pllsrc::HSE,
        prediv: Pllm::DIV12,
        mul: Plln::MUL128,
        divp: Some(PllDiv::DIV2),
        divq: Some(PllDiv::DIV4),
        divr: None,
    });
    // a clock for the input that another firmware may have left the FDCAN on: the switch outlasts a reset
    config.rcc.pll2 = Some(Pll {
        source: Pllsrc::HSE,
        prediv: Pllm::DIV12,
        mul: Plln::MUL128,
        divp: None,
        divq: Some(PllDiv::DIV4),
        divr: None,
    });
    config.rcc.voltage_scale = VoltageScale::Scale0;
    config.rcc.supply_config = SupplyConfig::DirectSMPS;
    config.rcc.sys = Sysclk::PLL1_P;
    config.rcc.ahb_pre = AHBPrescaler::DIV2;
    config.rcc.apb1_pre = APBPrescaler::DIV2;
    config.rcc.mux.fdcansel = Fdcansel::PLL1_Q;
    config
}
