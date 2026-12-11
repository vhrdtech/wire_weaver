//! WireWeaver API over RTT, next to defmt logging on another RTT channel: no USB needed, the
//! debug probe is the transport. The same blinky API as `usb_blinky`, only the medium differs.
//!
//! Run with `just run nucleo ww_rtt`, then stop `probe-rs run` (Ctrl+C, the firmware keeps running) and connect
//! from the host: `cargo run -p blinky --features rtt --example blinky_rtt`, or with the `rtt` feature of `wire_weaver_client`.
#![no_std]
#![no_main]
#![feature(impl_trait_in_assoc_type)]

use blinky_device::{Blinky, Led};
use cnt as _; // the linker script cnt.x that .cargo/config.toml names comes with it
use cortex_m_rt::exception;
use defmt::info;
use embassy_stm32::{
    Config,
    gpio::{Level, Output, Speed},
};
use rtt_target::{ChannelMode::NoBlockSkip, rtt_init};
use static_cell::StaticCell;
use ww_device::EmbassyClock;
use ww_device::rtt::{RttBuffers, RttConfig, rtt_server};

/// Maximum WireWeaver message length, RTT channels below must be able to hold a whole message
/// plus its framing (see `ww_device::rtt`), and should be at least that size for `NoBlockSkip`.
const MAX_MESSAGE_LEN: usize = 1024;
static RTT_BUFFERS: StaticCell<RttBuffers<MAX_MESSAGE_LEN>> = StaticCell::new();

static LED: StaticCell<BoardLed> = StaticCell::new();

/// The board's user LED as the blinky device sees it; each change is logged.
struct BoardLed(Output<'static>);

impl Led for BoardLed {
    fn set(&mut self, on: bool) {
        info!("led {}", if on { "on" } else { "off" });
        if on {
            self.0.set_high();
        } else {
            self.0.set_low();
        }
    }
}

#[embassy_executor::main]
async fn main(_spawner: embassy_executor::Spawner) {
    // --8<-- [start:channels]
    let channels = rtt_init! {
        up: {
            0: {
                size: 1024,
                mode: NoBlockSkip,
                name: "defmt"
            }
            1: {
                size: 2048,
                mode: NoBlockSkip,
                name: "ww_up"
            }
        }
        down: {
            0: {
                size: 2048,
                mode: NoBlockSkip,
                name: "ww_down"
            }
        }
    };
    rtt_target::set_defmt_channel(channels.up.0);
    // --8<-- [end:channels]
    info!("WireWeaver over RTT on STM32G0B1 starting...");
    nucleo_board::boot(); // logs the reset cause and a crash saved before it

    let p = embassy_stm32::init(Config::default());

    #[cfg(feature = "b129a_cannify")]
    let led = Output::new(p.PB14, Level::Low, Speed::Low);
    #[cfg(feature = "nucleo_g0b1re")]
    let led = Output::new(p.PA5, Level::Low, Speed::Low);
    let mut blinky = Blinky::new(LED.init(BoardLed(led)));

    // --8<-- [start:server]
    let mut server = rtt_server(
        Blinky::link_config(),
        channels.up.1,
        channels.down.0,
        EmbassyClock,
        RttConfig::default(),
        RTT_BUFFERS.init(RttBuffers::new()),
    );
    // --8<-- [end:server]
    info!("init done");
    blinky_device::serve(&mut server, &mut blinky, core::future::pending()).await
}

// Checked on thumbv6m, without compare-and-swap (SRV-66): a server's future holding the event queue stays `Send`, so
// a deadline task may run it from an interrupt executor's `SendSpawner`.
const _: fn() = || {
    fn send<T: Send>() {}
    send::<&wire_weaver::EventBuffer<'static>>();
    send::<wire_weaver::EventQueue<'static>>();
};

#[exception]
unsafe fn DefaultHandler(irqn: i16) {
    nucleo_board::unhandled_irq(irqn);
}

// --8<-- [start:hard_fault]
/// A fault saves a crash record and resets instead of spinning, so the device comes back; the next boot logs it.
#[exception]
unsafe fn HardFault(ef: &cortex_m_rt::ExceptionFrame) -> ! {
    let exc_return = bedrock_crash::exc_return!(); // first: lr still holds EXC_RETURN here
    // SAFETY: the HardFault handler, with cortex-m-rt's frame
    unsafe { nucleo_board::hard_fault(ef, exc_return) }
}
// --8<-- [end:hard_fault]
