//! The relay that shorts the bus, on B135B.
//!
//! It is latching, with two coils: a pulse on one shorts CAN_H to CAN_L, a pulse on the other opens the short, and it stays
//! as it is without power. The board's own firmware (`vb135_fdcan_iso_usb_fw`) has the coils on PC13 (`term_en`) and PE4
//! (`term_dis`) and pulses them for 20 ms: `b135_fw/src/can.rs`, `CanParts`, and `b135_fw/src/can/termination.rs`,
//! `TERM_PULSE_MS`. There the contact switches a termination. On the bench it is wired to short the bus.
//!
//! The bus is never shorted at the start or without a command, and for [SHORT_MAX] at most:
//!
//! - The start opens it before it sets any clock, as does the start after each reset.
//! - A task in an interrupt above the server's ends each short.
//! - A panic and a fault open it before the reset.
//! - A watchdog of 50 ms resets a board whose tasks stand still. Only this ends a short during which an interrupt never
//!   returns, so that one can be up to 50 ms longer.

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use embassy_executor::InterruptExecutor;
use embassy_stm32::Peri;
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::interrupt;
use embassy_stm32::interrupt::{InterruptExt, Priority};
use embassy_stm32::pac;
use embassy_stm32::peripherals::{PC13, PE4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};

use crate::cycles::MICRO;
use crate::watch;

/// How long a coil needs power to switch the relay.
const PULSE: Duration = Duration::from_millis(20);
/// The longest short, from the start of the pulse that makes it to the start of the one that ends it.
const SHORT_MAX: Duration = Duration::from_millis(80);
const _: () = assert!(
    SHORT_MAX.as_millis() + PULSE.as_millis() <= 100,
    "100 ms with both pulses"
);
/// From one short to the next at least.
const PAUSE: Duration = Duration::from_millis(500);

/// Shorts made.
pub static SHORTS: AtomicU32 = AtomicU32::new(0);
static COMMAND: Signal<CriticalSectionRawMutex, Duration> = Signal::new();
static EXECUTOR: InterruptExecutor = InterruptExecutor::new();

/// The two coils. Never both have power.
pub struct Relay {
    short: Output<'static>,
    open: Output<'static>,
}

impl Relay {
    /// The relay with no power on its coils. It was opened by [open_first].
    pub fn new(short: Peri<'static, PC13>, open: Peri<'static, PE4>) -> Self {
        Relay {
            short: Output::new(short, Level::Low, Speed::Low),
            open: Output::new(open, Level::Low, Speed::Low),
        }
    }
}

/// Lets the relay make shorts from now on, on command.
pub fn start(relay: Relay) {
    // below the interrupts of the bus, the time and the values, above the server
    interrupt::SWPMI1.set_priority(Priority::P14);
    let spawner = EXECUTOR.start(interrupt::SWPMI1);
    spawner.spawn(run(relay).expect("the task is started once"));
}

/// Shorts the bus for `length`, within the limits of the relay.
pub fn short(length: Duration) {
    COMMAND.signal(length.clamp(PULSE, SHORT_MAX));
}

#[embassy_executor::task]
async fn run(mut relay: Relay) {
    loop {
        let length = COMMAND.wait().await;
        let start = Instant::now();
        relay.short.set_high();
        Timer::after(PULSE).await;
        relay.short.set_low();
        Timer::at(start + length).await;
        relay.open.set_high();
        watch::short_ends(Instant::now());
        Timer::after(PULSE).await;
        relay.open.set_low();
        SHORTS.store(SHORTS.load(Relaxed).wrapping_add(1), Relaxed);
        Timer::after(PAUSE).await;
        // one that came meanwhile is not wanted any more
        COMMAND.reset();
    }
}

/// Opens the short that may be there since before the reset, from the state that a reset leaves the pins in. The CPU runs
/// at 64 MHz then, so the pulse is 40 to 80 ms long.
pub fn open_first() {
    pac::RCC.ahb4enr().modify(|w| {
        w.set_gpiocen(true);
        w.set_gpioeen(true);
    });
    // the write has to arrive before the first use of the ports
    pac::RCC.ahb4enr().read();
    pac::GPIOC.bsrr().write(|w| w.set_br(13, true));
    pac::GPIOE.bsrr().write(|w| w.set_br(4, true));
    pac::GPIOC
        .moder()
        .modify(|w| w.set_moder(13, pac::gpio::vals::Moder::OUTPUT));
    pac::GPIOE
        .moder()
        .modify(|w| w.set_moder(4, pac::gpio::vals::Moder::OUTPUT));
    open_now();
}

/// Opens the relay without any task, for a panic or a fault. The interrupts are off.
pub fn open_now() {
    pac::GPIOC.bsrr().write(|w| w.set_br(13, true));
    pac::GPIOE.bsrr().write(|w| w.set_bs(4, true));
    wait_pulse();
    pac::GPIOE.bsrr().write(|w| w.set_br(4, true));
}

/// Waits for a pulse, by cycles of the CPU. The Cortex-M7 may need half as many as `delay` counts on.
fn wait_pulse() {
    cortex_m::asm::delay(2 * PULSE.as_micros() as u32 * MICRO);
}

#[interrupt]
unsafe fn SWPMI1() {
    // SAFETY: the interrupt that the executor was started with
    unsafe { EXECUTOR.on_interrupt() }
}
