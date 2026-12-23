//! A client in firmware: one board calls another, a bootloader reads its image over a serial line.
//!
//! `ww_codegen!(my_api :: Root for MainMcu, client = "embedded", use_async = false)` generates a struct with a method
//! per call, property read and property write of the API. This module is what it runs on, without an allocator and
//! without `unsafe`:
//!
//! - [blocking]: the loop over a blocking [PacketSink](crate::blocking::PacketSink) and a
//!   [PacketSource](blocking::PacketSource), run by the call itself.
//! - [CallError]: why a call failed, one enum for every call.
//! - [LinkConfig]: whom the client expects at the other end, and its timeouts.
//!
//! The link and the request table are those of the PC client (`ww_client_core`): the same bytes, timeouts and version
//! checks.

mod answer;
pub mod blocking;
mod error;
mod session;

pub use error::{CallError, DisconnectCause, Refusal};
pub use session::LinkConfig;
/// What the generated code of a client is written with.
pub use ww_client_server;

/// Bytes the longest message of link setup takes: a client's receive buffer holds at least this much.
///
/// It is the device's `DeviceInfo`, with 40 bytes for the API's crate id and 20 for a pre-release version.
pub const LINK_MESSAGE_LEN_MAX: usize = 128;
