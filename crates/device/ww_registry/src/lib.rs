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
//! Reads and writes are a copy of the value where the server is polled, which may be an interrupt. A method runs in the
//! firmware's loop: its call waits in a queue of the [Storage] until the loop calls [Runner::run], and its reply goes
//! out at the next poll. So a method may take its time, and clients are served meanwhile.
//!
//! - A full queue refuses a call with `Overloaded`.
//! - A client that waits longer than its own timeout gives up. The call still runs when the loop comes to it.
//! - A call that waits when its caller disconnects is forgotten. One that asked for no reply still runs.
//! - [Registry::method_in_interrupt] is for the few short things that can't wait, such as a stop. A [Trigger] answers at
//!   once and leaves the work to the loop.
//!
//! The only lock is a critical section around the copy of one value, call or stream item.
//!
//! # Live values
//!
//! A client observes any property: when its [Cell] changes, the next poll sends the value. The firmware does nothing for
//! it, and a burst of changes ends with the last value. A [Stream](stream::Stream) is for every number of a signal: the
//! firmware pushes them, clients get them in batches, and what was dropped is counted. [CLIENTS_MAX] clients may do
//! both at once.
#![cfg_attr(not(any(test, feature = "std")), no_std)]

mod call;
mod cell;
mod choice;
mod error;
mod frozen;
mod model;
mod observe;
mod queue;
mod range;
mod registry;
pub mod stream;
mod value;

pub use call::{Callee, Handler, Output, Trigger};
pub use cell::{Cell, Source};
pub use error::{SetupError, SetupErrorKind};
pub use frozen::{Frozen, FrozenModule};
pub use model::TYPES_MAX;
pub use observe::CLIENTS_MAX;
pub use queue::{CALL_LEN_MAX, CallPlace, CallQueue, Runner};
pub use range::{Limits, Number, NumberType};
pub use registry::{CALLS, Item, Method, NAME_LEN_MAX, Property, Registry, Slot, Storage};
pub use value::{ChoiceDef, NumberShape, Quantity, Shape, Text, Value};
pub use wire_weaver::CommonError;
pub use ww_client_server::ww_si::Millis;
pub use ww_device::Instant;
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
