//! B135B: STM32H725IG with a 24 MHz oscillator and an ADM3050E transceiver.

use canzone::{
    ConfigMode, DataBitTiming, DataFieldSize, FdCan, FdCanInstance, FdCanInstances,
    NominalBitTiming, TransceiverDelayCompensation,
};
use defmt::unwrap;
use embassy_stm32::pac::rcc::vals::{Pllm, Plln, Pllsrc};
use embassy_stm32::rcc::mux::Fdcansel;
use embassy_stm32::rcc::{
    AHBPrescaler, APBPrescaler, Hse, HseMode, Pll, PllDiv, SupplyConfig, Sysclk, VoltageScale,
};
use embassy_stm32::time::Hertz;

pub const NAME: &str = "B135B, STM32H725";
/// Elements of the TX FIFO.
pub const ROOM: usize = 8;

/// FDCAN1 on its pins, with a delay compensation that makes every CAN FD frame fail in loopback.
pub fn init() -> FdCan<ConfigMode> {
    let mut config = embassy_stm32::Config::default();
    config.rcc.hse = Some(Hse {
        freq: Hertz::mhz(24),
        mode: HseMode::Bypass,
    });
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
    let p = embassy_stm32::init(config);

    canzone::embassy::configure_pins!(tx: p.PB9, rx: p.PB8);
    let (mut instances, builder) = unwrap!(FdCanInstances::new());
    let size = DataFieldSize::_64Bytes;
    let (layout, _) = unwrap!(
        builder
            .allocate_11bit_filters(0)
            .and_then(|b| b.allocate_29bit_filters(0))
            .and_then(|b| b.allocate_rx_fifo0_buffers(8, size))
            .and_then(|b| b.allocate_rx_fifo1_buffers(0, size))
            .map(|b| b.skip_dedicated_buffers())
            .and_then(|b| b.allocate_tx_event_fifo_buffers(0))
            .map(|b| b.tx_buffer_element_size(size))
            .and_then(|b| b.allocate_fifo_or_queue(ROOM as u8))
            .and_then(|b| b.allocate_triggers(0))
            .ok()
    );
    let can = unwrap!(instances.take_enabled(FdCanInstance::FdCan1));
    let mut can = unwrap!(can.into_config_mode());
    // the sample point at 83 %, as B129A
    can.set_nominal_bit_timing(unwrap!(NominalBitTiming::new(1, 52, 11, 11)));
    let data = unwrap!(DataBitTiming::new(1, 11, 4, 4));
    let delay = unwrap!(TransceiverDelayCompensation::new(127, 0));
    can.set_data_bit_timing(unwrap!(data.with_tdc(delay)));
    unwrap!(can.set_layout(layout));
    can
}
