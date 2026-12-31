//! Time and tasks of the client: tokio's on a PC, the browser's own on `wasm32-unknown-unknown` (CLT-56).
//!
//! The client's code takes its clock, sleeps and tasks from here. On a PC every name is tokio's or std's own, so the
//! native client is what it was. In a browser there is no thread to block and no OS clock: `std::time::Instant::now`
//! panics there, and so does tokio's timer. The [web] half keeps the same names over `performance.now()`,
//! `setTimeout` and the page's event loop. Transports that only a PC has (USB, UART, ...) use tokio directly.

#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(all(target_arch = "wasm32", feature = "clock_sync"))]
pub(crate) use web::JoinHandle;
#[cfg(target_arch = "wasm32")]
pub(crate) use web::{
    Instant, SystemTime, UNIX_EPOCH, entropy, sleep, sleep_until, spawn, timeout,
};

// public through `observe::Instant`: on a PC it is std's own
#[cfg(not(target_arch = "wasm32"))]
pub use std::time::Instant as StdInstant;
#[cfg(target_arch = "wasm32")]
pub use web_time::Instant as StdInstant;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(all(not(target_arch = "wasm32"), feature = "clock_sync"))]
pub(crate) use tokio::task::JoinHandle;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use tokio::{
    spawn,
    time::{Instant, sleep, sleep_until, timeout},
};

/// What tells this process from another one, for seeding an id beside the time.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn entropy() -> u64 {
    std::process::id().into()
}

/// 64 bits nobody can guess, from the system's random source.
///
/// # Panics
///
/// When the system has none; std's hash maps don't work there either.
pub(crate) fn random() -> u64 {
    getrandom::u64().expect("the system has a random source, as std's hash maps need one")
}

/// The process id a holder or a client's name carries; a page has none.
pub(crate) fn process_id() -> u32 {
    #[cfg(not(target_arch = "wasm32"))]
    return std::process::id();
    #[cfg(target_arch = "wasm32")]
    return 0;
}

/// The clock of the link's timers: tokio's, which is the wall clock unless a test paused it (`start_paused`).
pub(crate) fn now() -> StdInstant {
    #[cfg(not(target_arch = "wasm32"))]
    return Instant::now().into_std();
    #[cfg(target_arch = "wasm32")]
    return Instant::now();
}

/// Whether [spawn] works here: on a PC inside a tokio runtime only, the error says why not; in a page always.
#[cfg_attr(
    target_arch = "wasm32",
    allow(clippy::unnecessary_wraps, reason = "a PC may have no runtime")
)]
pub(crate) fn can_spawn() -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
    Ok(())
}

/// What runs promises here, waking nobody: tokio's runtime this runs on, or the page.
pub(crate) fn promise_runtime() -> Option<im_promise::Runtime> {
    use im_promise::{Runtime, Settings, Wake};
    #[cfg(not(target_arch = "wasm32"))]
    return tokio::runtime::Handle::try_current()
        .ok()
        .map(|handle| Runtime::tokio(handle, Wake::None, Settings::default()));
    #[cfg(target_arch = "wasm32")]
    return Some(Runtime::web(Wake::None, Settings::default()));
}

/// Whether a call may block the thread until the event loop answers: on a PC; a page's only thread runs the event
/// loop too.
pub(crate) fn can_block() -> anyhow::Result<()> {
    #[cfg(target_arch = "wasm32")]
    anyhow::bail!("a browser page can't block: use connect() instead of connect_blocking()");
    #[cfg(not(target_arch = "wasm32"))]
    Ok(())
}

/// The output of `future`, which reaches `what` for `connect_blocking()`, run on this thread's runtime while the
/// thread waits.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn block_on<T>(
    what: &str,
    future: impl Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    let rt = tokio::runtime::Handle::current();
    if rt.runtime_flavor() != tokio::runtime::RuntimeFlavor::MultiThread {
        anyhow::bail!("connect_blocking() reaches {what} on a multi-thread tokio runtime only");
    }
    rt.block_on(future)
}

/// Never runs `future`: a page has no runtime to wait on.
#[cfg(target_arch = "wasm32")]
pub(crate) fn block_on<T>(
    what: &str,
    _future: impl Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    anyhow::bail!("connect_blocking() doesn't reach {what} from a browser page")
}
