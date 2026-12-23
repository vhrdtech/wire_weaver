//! The host side of a link, without IO, a clock or allocation: what a PC client and a client in firmware share.
//!
//! A link has two halves that share nothing, so that a caller can run them on two tasks and a blocked write never
//! stops reading:
//!
//! - [LinkTx] says what to send and when: the hello and its retries, link setup, pings, flushes, the disconnect.
//! - [LinkRx] reads what arrives: version checks, messages of an earlier session, the peer timeout.
//!
//! The caller passes the time in ([Time]), writes each [Transmit] and hands every received message to
//! [LinkRx::handle]. Two of its answers go on to the sending half:
//!
//! ```text
//!  Transmit ◄── LinkTx ◄── device_info, link_ready ◄── LinkRx ◄── (kind, payload)
//! ```
#![no_std]

#[cfg(feature = "std")]
extern crate std;

mod rx;
mod time;
mod tx;

pub use rx::{Dropped, LinkRx, Received, Refused, same_line};
pub use time::{Span, Time};
pub use tx::{LinkSetupPacing, LinkTx, SetupTimeout, Timed, Transmit};

/// The generation of each foundation layer in this build, as its hello says them.
pub const GENERATIONS: ww_link::Generations =
    ww_link::Generations::this_build(ww_client_server::GENERATION);

/// The hello that opens link setup from this side.
pub const fn host_hello(token: u64) -> ww_link::Hello {
    ww_link::Hello {
        role: ww_link::Role::Host,
        generations: GENERATIONS,
        token,
    }
}
