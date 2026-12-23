//! Fuzz target bodies that also replay as tests (`replay`), on stable Rust.

pub mod client;
pub mod keyed;

#[cfg(test)]
mod replay;
