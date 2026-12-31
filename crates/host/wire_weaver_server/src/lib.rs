//! WireWeaver host server: one API served to many clients at once (SRV-12).
//!
//! [Server::serve] takes connections from a [Listener], runs link setup on each, makes it a backend of its own with
//! a factory and serves it until its link goes down. The crate has no async runtime in it: `serve` is a future for
//! the program's own executor, and time comes from a [ww_device::Clock].
//!
//! ```ignore
//! let server = Server::new(TokioClock::new());
//! server
//!     .serve(link_config, listener, |conn: &Connection| MyBackend::new(conn, shared.clone()), shutdown)
//!     .await?;
//! ```
//!
//! A connection's requests start in the order they came. Shared calls and reads (`receiver_model`) run side by
//! side, everything else runs alone behind them; items of a credit sink and the Ack, Query and Resend of a stream
//! of a `serve_trait` server run beside the calls, one at a time. While handlers run, the connection keeps reading, answers pings and
//! sends the events handlers queue, so a slow handler holds up its own connection's requests only.
//!
//! Listeners: `in_process` (feature `in_process`) for clients of the same process; [byte_stream] for any byte
//! stream, with several APIs on one source: TCP and stdio (feature `tokio`), streams the program accepted itself,
//! and `local_socket` (feature `local_socket`) for programs of the same user, also on a socket systemd socket
//! activation passed; `udp` (feature `udp`) for hosts on a datagram socket, a connection per host address.
//! [opened] takes connections the program opened itself (answered their preamble, as the ww hub does).
//! [Server::accepting] hands out connections for the program to spawn on a multi-threaded runtime.
//!
//! [Server::authorize] puts an [Authorize] hook in front of every handler (SRV-46): who asked, as the transport
//! saw it, and what the request does where. The hook is `wire_weaver::authorize`'s, the one [Authorized] asks in
//! front of a local trait's implementation (SRV-72); a [Pending] verdict holds the request until its answer comes.
//!
//! A server generated with `serve_trait` forwards to the API's local trait ([Serves]); the items written to its
//! sinks reach the trait as streams it reads ([sink], [ServesSinks]).
//!
//! Between requests a [Backend] does its own work: it sends stream items and observed properties when its
//! [wait](Backend::wait) completes or its [next_wake](Backend::next_wake) comes. A [Fanout] carries what many
//! connections follow at once.

mod authorize;
mod backend;
pub mod batch;
pub mod byte_stream;
mod connection;
mod fanout;
#[cfg(feature = "in_process")]
pub mod in_process;
mod lifecycle;
mod listener;
#[cfg(feature = "local_socket")]
pub mod local_socket;
pub mod mount;
pub mod opened;
mod outbox;
pub mod positioned;
mod pump;
pub mod reliable;
mod server;
mod serves;
pub mod sink;
mod sync;
#[cfg(feature = "udp")]
pub mod udp;

pub use backend::Backend;
pub use connection::{Connection, LocalConnection};
pub use fanout::{Fanout, Lagged, Subscription};
pub use lifecycle::ShutdownReason;
pub use listener::{Accept, Accepted, Listener};
pub use pump::{LocalPumps, PumpHandle, PumpId, Pumps};
pub use server::{Accepting, Limits, Local, MakeBackend, Server};
pub use serves::{Serves, ServesSinks};
pub use wire_weaver::authorize::{
    Access, Authorize, Authorized, Denied, Pending, Place, Resource, Step, TraitRef, Verdict,
    from_fn,
};
