//! Prototypes in a few lines: an API of cells and functions, served beside a loop that blocks.
//!
//! ```no_run
//! # fn read_sensor() -> f32 { 0.0 }
//! # fn delay_ms(_: u32) {}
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
//! app.start(port);
//! loop {
//!     HEATER.set(read_sensor() < SETPOINT.get());
//!     delay_ms(10);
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
//! The loop shares only its cells with clients. A method's callback runs inside [poll]:
//!
//! - It sets cells or starts something and returns. For longer work register a
//!   [trigger](Sketch::trigger), which the loop takes.
//! - While it runs nothing else is served, and interrupts of the same or a lower priority wait. A callback of 100 ms
//!   delays every reply by that much, and the client notices nothing else.
//! - One that runs longer than the client's request timeout (a second by default) is an error for the caller though
//!   it ran. After 10 s without a sign of the device the client takes the
//!   link for lost and connects again.
//!
//! # Memory
//!
//! One sketch per firmware, in the `static`s of this crate: room for [ITEMS] items and [MODEL_LEN] bytes of model, or
//! a storage of one's own with [Sketch::with_storage]. What isn't used takes no RAM.
#![cfg_attr(not(feature = "std"), no_std)]

mod beside;
mod port;
mod sketch;
pub mod units;

pub use beside::{Beside, PACKETS_MAX, poll};
pub use port::{Home, MESSAGE_LEN, PACKET_LEN_MAX, Port};
pub use sketch::{ITEMS, MODEL_LEN, Sketch};
pub use ww_registry::{
    Cell, CommonError, Registry, SetupError, SetupErrorKind, Storage, Text, Trigger, Value, choice,
    stream::Stream,
};
