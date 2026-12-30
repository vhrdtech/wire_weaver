//! The API of a sketch.

use static_cell::ConstStaticCell;
use ww_registry::{Cell, Frozen, Handler, Method, Property, Registry, Storage, Trigger, Value};
#[cfg(feature = "live")]
use ww_registry::{
    Item,
    stream::{Stream, StreamSource},
};

use crate::app::App;
use crate::beside::{Running, start};
use crate::port::Port;

/// Items a [Sketch::new] has room for.
pub const ITEMS: usize = 24;

/// Bytes of the model a [Sketch::new] has room for.
pub const MODEL_LEN: usize = 3072;

/// The API of a prototype, see the [crate docs](crate).
///
/// Mistakes such as two items of one name need no handling: the device then serves the property `setup_error`, which
/// says in words what is wrong.
pub struct Sketch {
    registry: Registry,
}

impl Sketch {
    /// An empty API named `name`, in the memory of this crate.
    ///
    /// # Panics
    ///
    /// The second time: a firmware has one sketch.
    pub fn new(name: &'static str) -> Self {
        static STORAGE: ConstStaticCell<Storage<ITEMS, MODEL_LEN>> =
            ConstStaticCell::new(Storage::new());
        Self::with_storage(STORAGE.take(), name)
    }

    /// An empty API in memory of one's own, for more items and calls or less RAM.
    pub fn with_storage<const N: usize, const MODEL: usize, const WAITING: usize>(
        storage: &'static mut Storage<N, MODEL, WAITING>,
        name: &'static str,
    ) -> Self {
        Sketch {
            registry: Registry::new(storage, name),
        }
    }

    /// A value clients read and write. Its unit comes from the type of the cell, see [units](crate::units).
    pub fn property<T: Value>(
        &mut self,
        name: &'static str,
        cell: &'static Cell<T>,
    ) -> Property<'_, T> {
        self.registry.property(name, cell)
    }

    /// A function clients call. The loop runs it, inside [App::run] or [App::delay_ms].
    pub fn method<F: Handler<S>, S: 'static>(&mut self, name: &'static str, run: F) -> Method<'_> {
        self.registry.method(name, run)
    }

    /// A function that can't wait for the loop, such as a stop. It runs in [poll](crate::poll), often in an interrupt:
    /// it sets cells or a pin and returns, and never waits.
    pub fn method_in_interrupt<F: Handler<S>, S: 'static>(
        &mut self,
        name: &'static str,
        run: F,
    ) -> Method<'_> {
        self.registry.method_in_interrupt(name, run)
    }

    /// A method that answers at once and only tells the loop, which asks [Trigger::take] and does the work.
    pub fn trigger(&mut self, name: &'static str, trigger: &'static Trigger) -> Method<'_> {
        self.registry.trigger(name, trigger)
    }

    /// Numbers clients plot as a line: the loop calls [push](ww_registry::stream::Stream::push) with a plain number,
    /// which never waits. A `bool` plots as 0 and 1. The unit comes from the type of the stream.
    ///
    /// Clients get them in batches, every 50 ms unless [Item::batched] says otherwise. `N` numbers wait at most; more
    /// are dropped and counted.
    ///
    /// ```
    /// # let mut app = ww_sketch::Sketch::new("oven");
    /// use ww_sketch::{Millis, Stream, units::Celsius};
    ///
    /// static TEMPERATURE: Stream<Celsius, 32> = Stream::new();
    /// app.plot("temperature", &TEMPERATURE).batched(Millis::new(20));
    /// TEMPERATURE.push(21.5);
    /// ```
    #[cfg(feature = "live")]
    pub fn plot<T: Value, const N: usize>(
        &mut self,
        name: &'static str,
        stream: &'static Stream<T, N>,
    ) -> Item<'_>
    where
        Stream<T, N>: StreamSource,
    {
        self.stream(name, stream)
    }

    /// Numbers clients plot, pushed into `stream` by the loop or an interrupt and sent in batches, every 50 ms unless
    /// [Item::batched] says otherwise.
    #[cfg(feature = "live")]
    pub fn stream(&mut self, name: &'static str, stream: &'static dyn StreamSource) -> Item<'_> {
        self.registry.stream(name, stream)
    }

    /// The registry itself, for what a sketch has no short form of.
    pub fn registry(&mut self) -> &mut Registry {
        &mut self.registry
    }

    /// Fix the API and serve it on `port` from the next [poll](crate::poll) on. The loop keeps the [App], to run the
    /// methods clients call.
    ///
    /// # Panics
    ///
    /// The second time on one type of port.
    pub fn start<P: Port>(self, mut port: P) -> App {
        let api: Frozen = self.registry.freeze();
        port.start(&api.link_config());
        let app = App::new(api.runner(), api.error(), port.context());
        let home = P::home();
        let buffers = home.buffers.take();
        start(home.running.init_with(|| Running::new(port, api, buffers)));
        app
    }
}
