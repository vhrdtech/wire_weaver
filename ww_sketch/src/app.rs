//! A sketch that is served, in the hands of its loop.

use ww_registry::{Runner, SetupError};

use crate::beside::{poll, time};

/// The sketch while it is served, from [Sketch::start](crate::Sketch::start): the loop runs what clients called.
#[derive(Clone, Copy)]
pub struct App {
    runner: Runner,
    error: Option<SetupError>,
}

impl App {
    pub(crate) fn new(runner: Runner, error: Option<SetupError>) -> Self {
        App { runner, error }
    }

    /// The mistake clients see as `setup_error`, for an LED: [SetupError::blinks].
    pub fn error(&self) -> Option<SetupError> {
        self.error
    }

    /// Run the methods that clients called since the last time, then return. Only for a loop that doesn't use
    /// [delay_ms](Self::delay_ms).
    ///
    /// `false` inside a method that runs already: a second one doesn't start in the middle of it.
    pub fn run(&self) -> bool {
        self.runner.run()
    }

    /// Wait for `ms` milliseconds, and meanwhile serve the clients and run the methods they call. It takes longer when
    /// one of those does. With 0 it does both once.
    ///
    /// For the loop and the methods it runs, never for a
    /// [method in the interrupt](crate::Sketch::method_in_interrupt): the time stands still there.
    // spirit-level: allow(C0033) a delay takes a plain number, as in Arduino and embedded-hal
    pub fn delay_ms(&self, ms: u32) {
        poll();
        let end = time().saturating_add(u64::from(ms) * 1000);
        loop {
            self.run();
            if time() >= end {
                return;
            }
            #[cfg(feature = "std")]
            std::thread::yield_now();
            #[cfg(not(feature = "std"))]
            core::hint::spin_loop();
            poll();
        }
    }
}
