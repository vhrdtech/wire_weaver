//! A client in firmware: one board calls another, a bootloader reads its image over a serial line.
//!
//! `ww_codegen!(my_api :: Root for MainMcu, client = "embedded", use_async = false)` generates a struct with a method
//! per call, property read and property write of the API; with `use_async = true` each call is a future. This module is
//! what it runs on, without an allocator:
//!
//! - [blocking]: the loop over a blocking [PacketSink](crate::blocking::PacketSink) and a
//!   [PacketSource](blocking::PacketSource), run by the call itself.
//! - [Peer]: a board to call from async tasks, in a `static`. Its slots hold the requests and answers, so a call that is
//!   dropped or leaked lends nothing to the loop. [Call] is what the generated methods return.
//! - [Client]: the loop of a board that only calls. A board that is called too adds its peers to its server:
//!   [Server::with_peers](crate::Server::with_peers).
//! - [CallError]: why a call failed, one enum for every call.
//! - [LinkConfig]: whom the client expects at the other end, and its timeouts.
//!
//! The link and the request table are those of the PC client (`ww_client_core`): the same bytes, timeouts and version
//! checks.

mod answer;
pub mod blocking;
mod call;
#[expect(
    clippy::module_inception,
    reason = "the loop is the client, its module is private"
)]
mod client;
mod error;
mod links;
mod pool;
mod session;
mod slot;

pub use call::{Call, Caller, InSlot, Owned, Reply};
pub use client::{Client, Ready};
pub use error::{CallError, DisconnectCause, Refusal};
pub use links::{PeerLink, Peers};
pub use pool::Peer;
pub use session::LinkConfig;
/// What the generated code of a client is written with.
pub use ww_client_server;

/// Bytes the longest message of link setup takes: a client's receive buffer holds at least this much.
///
/// It is the device's `DeviceInfo`, with 40 bytes for the API's crate id and 20 for a pre-release version.
pub const LINK_MESSAGE_LEN_MAX: usize = 128;
