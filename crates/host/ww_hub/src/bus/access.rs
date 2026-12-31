//! The one place that decides what a program may do on a bus of the hub (CBUS-12).
//!
//! Every operation of `ww_hub_api::Buses` asks [check] before it does anything. It allows everything: whoever reaches
//! the hub's socket is the user, who could open the interface just as well.

use tracing::{debug, trace};
use ww_hub_api::{BusErrorOwned, BusPart};

/// Who asks: the hub's client id of the connection, whose process and meta `Hub::state` has.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Asker(pub(crate) u32);

/// What a program wants to do on a bus.
#[derive(Copy, Clone, Debug)]
pub(crate) enum Act<'a> {
    /// See the bus and its nodes in a list
    List,
    /// Attach, and receive what the bus carries
    Attach,
    /// Have the hub act as the bus's host or allocator
    TakePart(BusPart),
    /// Send a Chorus message, decoded and checked, to an address
    Send {
        destination: u8,
        message: &'a ww_chorus::ChorusMessage<'a>,
    },
}

/// Whether `asker` may do `act` on the bus `bus`.
pub(crate) fn check(asker: Asker, bus: &str, act: Act<'_>) -> Result<(), BusErrorOwned> {
    let Asker(client) = asker;
    match act {
        Act::List => {}
        Act::Attach => debug!("ww hub: client {client} attaches to CAN bus {bus}"),
        Act::TakePart(part) => debug!("ww hub: client {client} on CAN bus {bus}: {part:?}"),
        Act::Send {
            destination,
            message,
        } => trace!("ww hub: client {client} on CAN bus {bus} to {destination}: {message:?}"),
    }
    Ok(())
}
