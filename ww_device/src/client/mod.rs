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
//! - [Observed] and [Samples]: a property of the board that a task follows; `Stream`, `Sink` and `SinkFrom`, with the
//!   feature `client-streams`: its streams and sinks. Each is a `static`, and the loop has a list of them:
//!   [PeerLink::with_routes].
//! - `arming`, with the feature `arming`: a level of the board that goes to safe values when this one is gone.
//! - [CallError]: why a call failed, one enum for every call.
//! - [LinkConfig]: whom the client expects at the other end, and its timeouts.
//!
//! The link and the request table are those of the PC client (`ww_client_core`): the same bytes, timeouts and version
//! checks.

mod answer;
#[cfg(feature = "arming")]
pub mod arming;
pub mod blocking;
mod call;
/// Whatever a board sends to open routes, for the unit tests and the `client-routes` fuzz target.
#[cfg(all(feature = "client-streams", any(test, all(feature = "std", fuzzing))))]
#[doc(hidden)]
pub mod check;
#[expect(
    clippy::module_inception,
    reason = "the loop is the client, its module is private"
)]
mod client;
mod error;
#[cfg(feature = "lifecycle")]
pub mod hold;
#[cfg_attr(
    not(any(test, feature = "client-streams")),
    expect(dead_code, reason = "streams and sinks use the rest")
)]
mod lend;
mod links;
pub mod observe;
mod pool;
#[cfg_attr(
    not(feature = "client-streams"),
    expect(dead_code, reason = "streams and sinks use the rest")
)]
mod ring;
#[cfg_attr(
    not(feature = "client-streams"),
    expect(dead_code, reason = "streams and sinks use the rest")
)]
mod route;
mod session;
#[cfg(feature = "client-streams")]
pub mod sink;
mod slot;
#[cfg(any(test, all(feature = "std", feature = "client-streams", fuzzing)))]
mod still;
#[cfg(feature = "client-streams")]
pub mod stream;

#[cfg(feature = "chorus")]
pub(crate) use answer::{Returned, decode, failed};
pub use call::{Call, Caller, InSlot, Owned, Reply};
pub use client::{Client, Ready};
pub use error::{CallError, DisconnectCause, Refusal};
pub use links::{PeerLink, Peers};
pub use observe::{Observed, Samples};
pub use pool::Peer;
pub use route::{NoRoutes, PATH_LEN_MAX, Route, RouteError, RouteList, RoutePath, Routes};
pub use session::LinkConfig;
#[cfg(feature = "client-streams")]
pub use sink::{Sink, SinkFrom};
#[cfg(feature = "chorus")]
pub(crate) use slot::{WakerCell, Wakers};
#[cfg(feature = "client-streams")]
pub use stream::Stream;
/// What the generated code of a client is written with.
pub use ww_client_server;

/// Bytes the longest message of link setup takes: a client's receive buffer holds at least this much.
///
/// It is the device's `DeviceInfo`, with 40 bytes for the API's crate id and 20 for a pre-release version.
pub const LINK_MESSAGE_LEN_MAX: usize = 128;

/// The items inside, when the client has streams and sinks: generated code of an API that has some compiles without
/// the feature `client-streams` too, and has no method for them then.
#[cfg(feature = "client-streams")]
#[doc(hidden)]
#[macro_export]
macro_rules! __client_streams {
    ($($items:tt)*) => { $($items)* };
}

/// Nothing: this client has no streams and sinks.
#[cfg(not(feature = "client-streams"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __client_streams {
    ($($items:tt)*) => {};
}
