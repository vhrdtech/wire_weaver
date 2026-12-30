//! The API of the `qemu-registry` and `qemu-flash-registry` bins (SRV-123): a `ww_registry::Registry` with 8
//! properties of six types, 4 of them with a unit, 2 methods, one with an argument and an output, and a stream of
//! temperatures. The stream only with the feature `registry-live`.

use static_cell::ConstStaticCell;
#[cfg(feature = "registry-live")]
use ww_registry::Millis;
#[cfg(feature = "registry-live")]
use ww_registry::stream::Stream;
use ww_registry::{Cell, Celsius, Frozen, Registry, Storage};
use ww_si::prefix::{Centi, Milli};
use ww_si::units::{Ampere, Ratio, Volt};
use ww_si::{Fixed, Range};

/// Room for the items and for the model with one doc.
pub type AppStorage = Storage<11, 2048>;

static SETPOINT: Cell<Celsius> = Cell::new(20.0);
pub static TEMPERATURE: Cell<Celsius> = Cell::new(21.5);
static DUTY: Cell<Fixed<Ratio, Centi, u8, Range<0, 100>>> = Cell::new(0);
static SUPPLY: Cell<Fixed<Volt, Milli, u16>> = Cell::new(3300);
static CURRENT: Cell<Fixed<Ampere, Milli, i16>> = Cell::new(0);
/// 10 items in each batch.
#[cfg(feature = "registry-live")]
pub static SAMPLES: Stream<Celsius, 32> = Stream::new();
static LED: Cell<bool> = Cell::new(false);
static FAN: Cell<bool> = Cell::new(false);
static CYCLES: Cell<u32> = Cell::new(0);

static STORAGE: ConstStaticCell<AppStorage> = ConstStaticCell::new(Storage::new());

/// The registry, all its items registered.
#[inline(never)]
pub fn register() -> Registry {
    let mut app = Registry::new(STORAGE.take(), "oven");
    app.property("setpoint", &SETPOINT)
        .range(0.0..=100.0)
        .doc("Target of the oven.");
    app.property("temperature", &TEMPERATURE).read_only();
    app.property("duty", &DUTY);
    app.property("supply", &SUPPLY).read_only();
    app.property("current", &CURRENT).read_only();
    app.property("led", &LED);
    app.property("fan", &FAN);
    app.property("cycles", &CYCLES).read_only();
    app.method("reset", || SETPOINT.set(20.0));
    app.method("add_cycles", |more: u32| {
        CYCLES.set(CYCLES.get().wrapping_add(more));
        CYCLES.get()
    });
    #[cfg(feature = "registry-live")]
    app.stream("samples", &SAMPLES).batched(Millis::new(10));
    app
}

/// The finished API.
#[inline(never)]
pub fn freeze(app: Registry) -> Frozen {
    app.freeze()
}
