//! Prototypes in a few lines: an API of cells and functions, served beside a loop that blocks.
//!
//! ```no_run
//! # fn read_sensor() -> f32 { 0.0 }
//! # fn run(port: impl ww_sketch::Port) -> ! {
//! use ww_sketch::{Cell, Sketch, units::Celsius};
//!
//! static SETPOINT: Cell<Celsius> = Cell::new(20.0);
//! static HEATER: Cell<bool> = Cell::new(false);
//!
//! let mut app = Sketch::new("oven");
//! app.property("setpoint", &SETPOINT).range(0.0..=100.0);
//! app.property("heater", &HEATER).read_only();
//! app.method("reset", || SETPOINT.set(20.0));
//! let app = app.start(port);
//! loop {
//!     HEATER.set(read_sensor() < SETPOINT.get());
//!     app.delay_ms(10);
//! }
//! # }
//! ```
//!
//! # The server beside the loop
//!
//! [Sketch::start] gives the server to this crate, and [poll] runs it. Something calls [poll] every few milliseconds:
//! a timer's interrupt at the lowest priority, or the loop itself. It takes the server out of its place, runs it with
//! interrupts on, and puts it back. A [poll] that finds it gone, inside another one, returns at once: nothing waits
//! for a lock.
//!
//! [App::delay_ms] calls [poll] too. A sketch that never blocks elsewhere for long needs no interrupt.
//!
//! # Methods run in the loop
//!
//! A method a client calls waits in a queue until the loop calls [App::run] or [App::delay_ms]. It runs there, between
//! two lines of the loop, so it may take its time, use what the loop uses, and wait with [App::delay_ms] itself. [poll]
//! serves the clients meanwhile and sends the reply afterwards.
//!
//! - The queue holds [CALLS](ww_registry::CALLS) calls. One more is refused with `Overloaded`.
//! - A loop that comes to neither leaves its callers waiting. Each gives up after its own timeout, a second by default,
//!   and the method still runs when the loop comes to it. A caller that disconnected is forgotten.
//! - [Sketch::method_in_interrupt] is for the few short things that can't wait, such as a stop. It runs inside [poll]:
//!   nothing else is served, and interrupts of the same or a lower priority wait. [App::delay_ms] can't wait there and
//!   returns `false` at once.
//!
//! # Mediums
//!
//! A [Port] is the medium: packets both ways and a clock.
//!
//! - `RttPort` (feature `rtt`) needs nothing of the board: a debug probe reads and writes two rings in RAM. With the
//!   feature `rtt-init`, `RttPort::init` makes the rings too.
//! - USB, a serial line and the like belong to a chip, and this crate names no HAL: such a port is code of the board,
//!   as `examples_mcu/sketch_rp2` has it for the USB of the RP2040 and the RP2350.
//!
//! # Mistakes
//!
//! Two items of one name, a range the type can't hold: the device then serves one property, `setup_error`, with the
//! mistake in words, and [App::blink_error] blinks an LED for a person without a client.
//!
//! # Memory
//!
//! One sketch per firmware, in the `static`s of this crate: room for [ITEMS] items and [MODEL_LEN] bytes of model, or
//! a storage of one's own with [Sketch::with_storage]. What isn't used takes no RAM.
#![cfg_attr(not(feature = "std"), no_std)]

mod app;
mod beside;
mod port;
#[cfg(feature = "rtt")]
mod rtt;
mod sketch;
pub mod units;

pub use app::App;
pub use beside::{Beside, PACKETS_MAX, poll};
pub use port::{Home, MESSAGE_LEN, PACKET_LEN_MAX, Port};
#[cfg(feature = "rtt")]
pub use rtt::RttPort;
pub use sketch::{ITEMS, MODEL_LEN, Sketch};
pub use ww_registry::{
    Cell, CommonError, Item, Method, Millis, Property, Registry, SetupError, SetupErrorKind,
    Storage, Text, Trigger, Value, choice, stream::Stream,
};
