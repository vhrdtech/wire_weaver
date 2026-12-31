//! A sketch that is served, in the hands of its loop.

use ww_registry::{Millis, Runner, SetupError};

use crate::beside::{is_inside_poll, poll, time};

/// How long [App::blink_error] leaves the LED on and off.
const BLINK: Millis<u32> = Millis::new(200);

/// Dark steps of [BLINK] between two rounds of blinks, on top of the one that ends each blink.
const PAUSE_STEPS: u32 = 4;

/// The sketch while it is served, from [Sketch::start](crate::Sketch::start): the loop runs what clients called.
#[derive(Clone, Copy)]
pub struct App {
    runner: Runner,
    error: Option<SetupError>,
    /// See [Port::context](crate::Port::context).
    context: fn() -> usize,
}

impl App {
    pub(crate) fn new(runner: Runner, error: Option<SetupError>, context: fn() -> usize) -> Self {
        App {
            runner,
            error,
            context,
        }
    }

    /// The mistake clients see as `setup_error`. [blink_error](Self::blink_error) shows it on an LED.
    pub fn error(&self) -> Option<SetupError> {
        self.error
    }

    /// Run the methods that clients called since the last time, then return. Only for a loop that doesn't use
    /// [delay_ms](Self::delay_ms).
    ///
    /// `false`, and nothing ran, inside a method: a second one doesn't start in the middle of it.
    pub fn run(&self) -> bool {
        !is_inside_poll((self.context)()) && self.runner.run()
    }

    /// Wait for `ms` milliseconds, and meanwhile serve the clients and run the methods they call. It takes longer when
    /// one of those does. With 0 it does both once.
    ///
    /// For the loop and the methods it runs. Inside a
    /// [method in the interrupt](crate::Sketch::method_in_interrupt) the time stands still, so it returns `false` at
    /// once there, without a wait; otherwise `true`.
    // spirit-level: allow(C0033) a delay takes a plain number, as in Arduino and embedded-hal
    pub fn delay_ms(&self, ms: u32) -> bool {
        if is_inside_poll((self.context)()) {
            return false;
        }
        poll();
        let end = time().saturating_add(u64::from(ms) * 1000);
        loop {
            self.run();
            if time() >= end {
                return true;
            }
            #[cfg(feature = "std")]
            std::thread::yield_now();
            #[cfg(not(feature = "std"))]
            core::hint::spin_loop();
            poll();
        }
    }

    /// Show a mistake of the setup on an LED, which `led` switches on and off: [SetupError::blinks] blinks, a pause,
    /// and again. Clients are served meanwhile and read `setup_error`.
    ///
    /// It returns at once when there is no mistake, and never when there is one: the loop after it would run without
    /// its API.
    pub fn blink_error(&self, mut led: impl FnMut(bool)) {
        let Some(error) = self.error else {
            return;
        };
        let mut step = 0;
        loop {
            led(is_lit(error.blinks(), step));
            step = (step + 1) % steps(error.blinks());
            if !self.delay_ms(BLINK.get()) {
                // inside a poll, which has to go on
                return;
            }
        }
    }
}

/// Steps of [BLINK] in a round of `blinks`.
fn steps(blinks: u8) -> u32 {
    2 * u32::from(blinks) + PAUSE_STEPS
}

/// Whether the LED is on in this step of a round.
fn is_lit(blinks: u8, step: u32) -> bool {
    step < 2 * u32::from(blinks) && step.is_multiple_of(2)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    /// A round has as many blinks as asked for, each apart from the next, then a pause longer than between two blinks.
    #[test]
    fn a_round_of_blinks() {
        let round = |blinks| Vec::from_iter((0..steps(blinks)).map(|step| is_lit(blinks, step)));
        assert_eq!(round(1), [true, false, false, false, false, false]);
        assert_eq!(
            round(2),
            [true, false, true, false, false, false, false, false]
        );
    }
}
