//! The C interface of [ww_registry]: a device API built at start from C variables and functions.
//!
//! `include/ww_registry.h` is the interface and says what each call does; this crate is the code behind it. A C
//! variable becomes a [Source](ww_registry::Source) and a C function a [Callee](ww_registry::Callee), the two traits
//! the registry has for items without a Rust type.
//!
//! # Memory
//!
//! The caller gives one block. An `App` is at its front, then come the items of the C side, the registry's slots, and
//! the model's buffer in what is left. Nothing is freed: an app lives as long as the firmware.
#![cfg_attr(not(feature = "std"), no_std)]

mod app;
mod error;
mod item;
#[cfg(all(feature = "port-lock", target_os = "none"))]
mod port_lock;
mod units;

pub use app::*;
pub use error::*;
