//! The boards: clocks, pins and FDCAN1 at 1 Mbit/s.

#[cfg(feature = "b129a")]
mod b129a;
#[cfg(feature = "b135b")]
mod b135b;

#[cfg(feature = "b129a")]
pub use b129a::{NAME, ROOM, init};
#[cfg(feature = "b135b")]
pub use b135b::{NAME, ROOM, init};

#[cfg(not(any(feature = "b129a", feature = "b135b")))]
compile_error!("choose a board: --features b129a or b135b");
