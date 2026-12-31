//! The levels a program has armed (SRV-122), as its connection keeps them: their claims, signs of life and losses. See
//! [Commander::prepare_arm](crate::Commander::prepare_arm).

#[cfg(feature = "hub")]
pub(crate) mod claim;
pub(crate) mod clock;
mod feeder;
pub(crate) mod kept;
pub(crate) mod state;

use crate::Error;
use crate::event_loop::command::Command;

/// Whether the device itself answered with this error, so that the request had no effect.
fn is_refusal(e: &Error) -> bool {
    matches!(e, Error::RemoteError(_) | Error::Common(_))
}

/// A command that runs `task` on the event loop's runtime: a feeder there goes on while the program's own threads are
/// busy, and works for a program that has no runtime of its own.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn run_on_loop<F>(task: impl FnOnce() -> F + Send + 'static) -> Command
where
    F: Future<Output = ()> + Send + 'static,
{
    Command::Run(Box::new(move || {
        crate::rt::spawn(task());
    }))
}

/// A command that runs `task` on the page's event loop.
#[cfg(target_arch = "wasm32")]
pub(crate) fn run_on_loop<F>(task: impl FnOnce() -> F + Send + 'static) -> Command
where
    F: Future<Output = ()> + 'static,
{
    Command::Run(Box::new(move || {
        crate::rt::spawn(task());
    }))
}
