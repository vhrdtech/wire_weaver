//! Fuzz target bodies that also replay as tests (`replay`), on stable Rust.

pub mod bus;
pub mod client;
pub mod keyed;
pub mod mount;
pub mod uart;

#[cfg(test)]
mod replay;
