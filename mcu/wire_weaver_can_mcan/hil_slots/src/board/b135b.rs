//! B135B: STM32H725IG with a 24 MHz oscillator, an ADM3050E transceiver and a relay on the bus. A second
//! bus has no transceiver and no relay.
//!
//! The CPU runs at 128 MHz here, so its latencies are upper limits for a firmware that runs it faster.

use canzone::{
    ConfigMode, DataBitTiming, DataFieldSize, FdCan, FdCanInstance, FdCanInstances,
    MessageRamBuilder, MessageRamLayout, NominalBitTiming, RamBuilderInitialState,
};
use embassy_stm32::interrupt::Priority;
use embassy_stm32::pac::Interrupt;
use embassy_stm32::pac::rcc::vals::{Pllm, Plln, Pllsrc};
use embassy_stm32::peripherals::IWDG1;
use embassy_stm32::rcc::mux::Fdcansel;
use embassy_stm32::rcc::{
    AHBPrescaler, APBPrescaler, Hse, HseMode, Pll, PllDiv, SupplyConfig, Sysclk, VoltageScale,
};
use embassy_stm32::time::Hertz;
use embassy_stm32::wdg::IndependentWatchdog;

use super::{BUSES, Hardware, SlotTimerParts, data, nominal};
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
/// How long before a slot its frame is prepared. On two full buses that takes 250 us on average at 128 MHz.
pub const SLOT_LEAD: Micros<u32> = match BUSES {
    1 => ww_device::can::schedule::LEAD_DEFAULT,
    _ => Micros::new(400),
};
pub const SLOT_TIMER: Interrupt = Interrupt::TIM3;
/// Each controller has vectors of its own.
#[cfg(not(any(feature = "two_buses", feature = "one_wire")))]
pub const LINES_0: &[Interrupt] = &[Interrupt::FDCAN1_IT0];
#[cfg(feature = "one_wire")]
pub const LINES_0: &[Interrupt] = &[Interrupt::FDCAN3_IT0];
#[cfg(not(any(feature = "two_buses", feature = "one_wire")))]
pub const LINES_1: &[Interrupt] = &[Interrupt::FDCAN1_IT1];
#[cfg(feature = "one_wire")]
pub const LINES_1: &[Interrupt] = &[Interrupt::FDCAN3_IT1];
#[cfg(feature = "two_buses")]
pub const LINES_0: &[Interrupt] = &[Interrupt::FDCAN1_IT0, Interrupt::FDCAN3_IT0];
#[cfg(feature = "two_buses")]
pub const LINES_1: &[Interrupt] = &[Interrupt::FDCAN1_IT1, Interrupt::FDCAN3_IT1];
pub const TIME_DRIVER: Interrupt = Interrupt::TIM8_BRK_TIM12;
/// Of the executor for the values. The bench doesn't use this SPI.
pub const VALUES: Interrupt = Interrupt::SPI1;
/// Between the slots and the frames, whose interrupt runs for over 1 ms without a break on two full buses.
pub const VALUES_PRIORITY: Priority = Priority::P6;

pub type Watchdog = IndependentWatchdog<'static, IWDG1>;
/// How long the tasks may stand still, µs. Short, because the relay may short the bus meanwhile.
const WATCHDOG: u32 = 50_000;

/// Elements for filters. A receiver of stops needs two for each filter.
const FILTERS: u8 = 6;
/// Elements of the RX FIFO for all frames but the stops.
const RX_FIFO: u8 = 8;

#[cfg(not(any(feature = "two_buses", feature = "one_wire")))]
pub const INSTANCES: [FdCanInstance; BUSES] = [FdCanInstance::FdCan1];
#[cfg(feature = "one_wire")]
pub const INSTANCES: [FdCanInstance; BUSES] = [FdCanInstance::FdCan3];
#[cfg(feature = "two_buses")]
pub const INSTANCES: [FdCanInstance; BUSES] = [FdCanInstance::FdCan1, FdCanInstance::FdCan3];
/// The registers of the second controller.
#[cfg(any(feature = "two_buses", feature = "one_wire"))]
pub const SECOND: embassy_stm32::pac::can::Fdcan = embassy_stm32::pac::FDCAN3;
/// Frames from the second bus that wait for the server, with the stops. Without timestamps a frame is told from a copy
/// only while at most 31 of them wait in the queue, its 8 places for slots and both RX FIFOs together.
#[cfg(feature = "two_buses")]
pub const RX_FRAMES_2: usize = 31 - 8 - RX_FIFO as usize - RX_FIFO_STOPS as usize;
/// Elements of the RX FIFO for stops.
const RX_FIFO_STOPS: u8 = 4;

// From 64 MHz, with the sample point at 83 % as on B129A
pub const NOMINAL: NominalBitTiming = if cfg!(feature = "fast") {
    nominal(1, 52, 11)
} else {
    nominal(1, 106, 21)
};
#[cfg(not(feature = "one_wire"))]
const DATA_1: DataBitTiming = if cfg!(feature = "fast") {
    data(1, 12, 3)
} else {
    data(1, 26, 5)
};
#[cfg(not(any(feature = "two_buses", feature = "one_wire")))]
pub const DATA: [DataBitTiming; BUSES] = [DATA_1];
#[cfg(feature = "one_wire")]
pub const DATA: [DataBitTiming; BUSES] = [data(1, 23, 8)];
/// The second bus is sampled at 75 %, as in the test that showed its rate.
#[cfg(feature = "two_buses")]
pub const DATA: [DataBitTiming; BUSES] = [DATA_1, data(1, 23, 8)];

/// Starts the clocks, opens the relay and puts the controllers on their pins.
pub fn init() -> Hardware {
    // before the clocks, whose start can fail: the bus may be shorted since before the reset
    relay::open_first();
    let p = embassy_stm32::init(clocks());
    let relay = Relay::new(p.PC13, p.PE4);

    #[cfg(not(feature = "one_wire"))]
    canzone::embassy::configure_pins!(tx: p.PB9, rx: p.PB8);
    let (mut instances, builder) = FdCanInstances::new().expect("the FDCAN is taken once");
    #[cfg(feature = "one_wire")]
    let cans = {
        connect_second(p.PG9, p.PD12, p.PB3, p.PA7);
        instances
            .set_clock_divider(canzone::config::ClockDivider::_1)
            .expect("no controller is taken yet");
        let (_, builder) = layout(builder, false);
        let (_, builder) = layout(builder, false);
        let (third, _) = layout(builder, true);
        [take(&mut instances, FdCanInstance::FdCan3, third)]
    };
    #[cfg(not(any(feature = "two_buses", feature = "one_wire")))]
    let cans = {
        let (layout, _) = layout(builder, true);
        [take(&mut instances, FdCanInstance::FdCan1, layout)]
    };
    #[cfg(feature = "two_buses")]
    let cans = {
        connect_second(p.PG9, p.PD12, p.PB3, p.PA7);
        // RM0468 Rev 3, 61.4.5: "the CCU and the FDCAN1 initialization needs to be completed before any FDCAN module can
        // operate". The divider bypasses the CCU.
        instances
            .set_clock_divider(canzone::config::ClockDivider::_1)
            .expect("no controller is taken yet");
        // the builder goes from one controller to the next
        let (first, builder) = layout(builder, true);
        let (_, builder) = layout(builder, false);
        let (second, _) = layout(builder, true);
        let first = take(&mut instances, FdCanInstance::FdCan1, first);
        [first, take(&mut instances, FdCanInstance::FdCan3, second)]
    };
    Hardware {
        cans,
        slot_timer: SlotTimerParts {
            timer: p.TIM3,
            #[cfg(feature = "slot-dma")]
            dma: (p.DMA1_CH1, p.DMA1_CH2),
        },
        watchdog: IndependentWatchdog::new(p.IWDG1, WATCHDOG),
        relay,
    }
}

/// The message RAM of the next controller, empty when it isn't used, and the rest of it.
fn layout(
    builder: MessageRamBuilder<RamBuilderInitialState>,
    is_used: bool,
) -> (MessageRamLayout, MessageRamBuilder<RamBuilderInitialState>) {
    let size = DataFieldSize::_64Bytes;
    let elements = |count: u8| if is_used { count } else { 0 };
    builder
        .allocate_11bit_filters(0)
        .and_then(|b| b.allocate_29bit_filters(elements(FILTERS)))
        .and_then(|b| b.allocate_rx_fifo0_buffers(elements(RX_FIFO), size))
        .and_then(|b| b.allocate_rx_fifo1_buffers(elements(RX_FIFO_STOPS), size))
        .map(|b| b.skip_dedicated_buffers())
        .and_then(|b| b.allocate_tx_event_fifo_buffers(elements(8)))
        .map(|b| b.tx_buffer_element_size(size))
        .and_then(|b| b.allocate_fifo_or_queue(elements(ROOM as u8)))
        .and_then(|b| b.allocate_triggers(0))
        .ok()
        .expect("the message RAM has room for it")
}

fn take(
    instances: &mut FdCanInstances,
    instance: FdCanInstance,
    layout: MessageRamLayout,
) -> FdCan<ConfigMode> {
    let can = instances
        .take_enabled(instance)
        .expect("each controller is taken once");
    let mut can = can
        .into_config_mode()
        .map_err(|(error, _)| error)
        .expect("the FDCAN has its clock");
    can.set_layout(layout).expect("a layout of this controller");
    can
}

/// Puts FDCAN3 on the wire of the second bus, on J203. The board ties PB3 to its TX and PA7 to its RX, so both are
/// analog first: PB3 leaves a reset as an output of the debugger.
#[cfg(any(feature = "two_buses", feature = "one_wire"))]
fn connect_second(
    tx: embassy_stm32::Peri<'static, embassy_stm32::peripherals::PG9>,
    rx: embassy_stm32::Peri<'static, embassy_stm32::peripherals::PD12>,
    tied_to_tx: embassy_stm32::Peri<'static, embassy_stm32::peripherals::PB3>,
    tied_to_rx: embassy_stm32::Peri<'static, embassy_stm32::peripherals::PA7>,
) {
    use embassy_stm32::gpio::Flex;
    Flex::new(tied_to_tx).set_as_analog();
    Flex::new(tied_to_rx).set_as_analog();
    canzone::embassy::configure_pins!(tx_open_drain: tx, rx: rx);
    // the other board drives the same wire, so a TX that is push-pull stops here, before the controller starts
    let output = embassy_stm32::pac::GPIOG.otyper().read().ot(9);
    assert_eq!(output.to_bits(), 1, "PG9 is open drain");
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
