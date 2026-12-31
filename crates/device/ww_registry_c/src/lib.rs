//! The C interface of [ww_registry]: a device API built at start from C variables and functions.
//!
//! `include/ww_registry.h` is the interface and says what each call does; this crate is the code behind it. A C
//! variable becomes a [Source](ww_registry::Source) and a C function a [Callee](ww_registry::Callee), the two traits
//! the registry has for items without a Rust type.
//!
//! # Memory
//!
//! The caller gives one block. A [WwApp] is at its front, then come the items of the C side, the registry's slots, and
//! the model's buffer in what is left. The names of an enum and the types of a method's arguments take the places of
//! items too. Nothing is freed: an app lives as long as the firmware.
//!
//! # Media
//!
//! Each start call names the server of one framing, so a firmware links the code of the framing it uses.
#![cfg_attr(not(any(test, feature = "std")), no_std)]

mod app;
mod choice;
mod error;
#[cfg(test)]
mod header;
mod item;
#[cfg(test)]
mod memory;
mod method;
#[cfg(all(feature = "panic-handler", target_os = "none"))]
mod panic_handler;
#[cfg(all(feature = "port-lock", target_os = "none"))]
mod port_lock;
mod property;
mod raw;
mod room;
mod server;
#[cfg(feature = "live")]
mod stream;
mod text;
mod units;

pub use app::*;
pub use choice::ww_property_choice;
pub use error::*;
pub use method::*;
pub use property::*;
pub use server::*;
#[cfg(feature = "live")]
pub use stream::*;
pub use text::{WW_TEXT_SIZE_MAX, ww_property_text};
