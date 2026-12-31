//! A thermostat in one file: the sketch of the book's page "A prototype in one file" (docs/basic/sketch.md).
//!
//! It runs on a Raspberry Pi Pico or Pico 2. What it uses of the board is in `board.rs`.
#![no_std]
#![no_main]

mod board;
#[cfg(feature = "usb")]
mod usb;

// --8<-- [start:sketch]
use ww_sketch::{Cell, Sketch, Stream, Trigger, units::Celsius};

// what the loop below and the PC share
static SETPOINT: Cell<Celsius> = Cell::new(30.0);
static HEATER: Cell<bool> = Cell::new(false);
static TEMPERATURE: Stream<Celsius, 32> = Stream::new();
static BOOTLOADER: Trigger = Trigger::new();

#[cortex_m_rt::entry]
fn main() -> ! {
    // setup: what the PC sees, by name
    let (mut board, cable) = board::init();
    let mut app = Sketch::new("thermostat");
    app.property("setpoint", &SETPOINT).range(0.0..=60.0);
    app.property("heater", &HEATER).read_only();
    app.plot("temperature", &TEMPERATURE);
    app.method("reset", || SETPOINT.set(30.0));
    // the next image needs no debug probe and no BOOTSEL button
    app.trigger("bootloader", &BOOTLOADER);
    let app = app.start(cable);
    app.blink_error(|on| board.set_led(on));

    loop {
        let temperature = board.temperature();
        TEMPERATURE.push(temperature);
        HEATER.set(temperature < SETPOINT.get());
        board.set_led(HEATER.get());
        app.delay_ms(20);
        if BOOTLOADER.take() {
            app.delay_ms(50); // the reply leaves first
            board::enter_bootloader();
        }
    }
}
// --8<-- [end:sketch]
