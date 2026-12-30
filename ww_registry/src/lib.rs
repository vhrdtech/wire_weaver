//! An API that a firmware puts together at start with a few calls and then serves: no trait, no macro, no heap.
//!
//! ```
//! use ww_registry::{Cell, Celsius, Registry, Storage};
//!
//! static SETPOINT: Cell<Celsius> = Cell::new(20.0);
//! static LED: Cell<bool> = Cell::new(false);
//!
//! // `static STORAGE: ConstStaticCell<Storage<8, 1024>>` and `STORAGE.take()` in a firmware
//! let storage: &'static mut Storage<8, 1024> = Box::leak(Box::new(Storage::new()));
//! let mut app = Registry::new(storage, "oven");
//! app.property("setpoint", &SETPOINT).range(0.0..=100.0).doc("Target of the oven.");
//! app.property("led", &LED);
//! app.method("reset", || SETPOINT.set(20.0));
//! assert_eq!(app.error(), None);
//! let app = app.freeze();
//! assert_eq!(app.error(), None);
//! ```
//!
//! - The [Registry] holds names and references to `static` [Cell]s and functions, never a value.
//! - [Registry::freeze] writes the API's model into the [Storage]'s buffer. From then on the API is fixed.
//! - The [Frozen] registry is the whole device, a backend of `ww_device`'s servers. A [FrozenModule] is the same in a
//!   mount slot of a device with an API of its own.
//! - Clients see an ordinary API with units, ranges and docs.
//!
//! # Errors
//!
//! The first mistake stays, later calls do nothing: a duplicate name, a full table, a model longer than its buffer.
//! The device then serves one property, `setup_error`, which says in words what is wrong with which item.
//!
//! # Where the code runs
//!
//! Reads, writes and method callbacks run where the server is polled, which may be an interrupt. A callback sets
//! cells or starts something and returns; it never waits. For longer work register a [Trigger], which the main loop
//! takes. The only lock is a critical section around the copy of one value.
#![cfg_attr(not(feature = "std"), no_std)]

mod call;
mod cell;
mod choice;
mod error;
mod frozen;
mod model;
mod range;
mod registry;
pub mod stream;
mod value;

pub use call::{Callee, Handler, Output, Trigger};
pub use cell::{Cell, Source};
pub use error::{SetupError, SetupErrorKind};
pub use frozen::{Frozen, FrozenModule};
pub use model::TYPES_MAX;
pub use range::{Limits, Number, NumberType};
pub use registry::{Item, Method, NAME_LEN_MAX, Property, Registry, Slot, Storage};
pub use value::{ChoiceDef, NumberShape, Quantity, Shape, Text, Value};
pub use wire_weaver::CommonError;
pub use ww_device::mount::flat::Refusal;

/// A temperature in °C, an `f32`.
pub type Celsius = exact_units::Point<
    exact_units::origins::Celsius,
    exact_units::Fixed<exact_units::units::Kelvin, exact_units::prefix::One, f32>,
>;

/// What the macros of this crate name.
#[doc(hidden)]
pub mod __private {
    pub use shrink_wrap;
}
