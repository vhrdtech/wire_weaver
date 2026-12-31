//! What happens to a client's connection (CLT-40, CLT-75): the link went, and, for a connection through the ww hub or
//! a keep-trying one, the client connected again by itself. From
//! [Commander::connection_events](crate::Commander::connection_events) and
//! [Commander::connection_state](crate::Commander::connection_state).

use std::time::Duration;

use wire_weaver::DisconnectReason;

use crate::Overrun;

/// `DisconnectReason::Other(DISCONNECT_LENT)`: the hub closes a tunnel to a device it lent to another program
/// (SRV-32, `ww_byte_stream::DISCONNECT_LENT`).
const DISCONNECT_LENT: u8 = 1;
/// `DisconnectReason::Other(DISCONNECT_MOVED)`: the hub closes the tunnels of a program that moves the device into
/// its own process (CLT-97, `ww_byte_stream::DISCONNECT_MOVED`).
const DISCONNECT_MOVED: u8 = 2;
/// `DisconnectReason::Other(DISCONNECT_OVERRUN)`: the hub closed a device that flooded it (SRV-113,
/// `ww_byte_stream::DISCONNECT_OVERRUN`).
const DISCONNECT_OVERRUN: u8 = 3;
/// Preamble answer status of a hub that lent the device to another program (SRV-32, `ww_byte_stream::Status::Lent`).
pub(crate) const STATUS_LENT: u8 = 5;

/// Why a connection has a gap.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum GapReason {
    /// The link broke: the medium ended (the hub exited, crashed or was killed; a device was unplugged), an IO
    /// error, or nothing came within the peer timeout.
    Lost(String),
    /// The hub handed over to a newer one (SRV-30): the device stays open in the new hub.
    HubHandover,
    /// The hub lent the device to another program for a while (SRV-32): it comes back when that one is done.
    Lent,
    /// The other side ended the link for this reason.
    Disconnect(DisconnectReason),
    /// This program handed the device it held directly to the ww hub: another program asked for it (CLT-43,
    /// [ClientConfig::allow_handover](crate::ClientConfig::allow_handover)), or this one moved it
    /// ([Commander::move_to_hub](crate::Commander::move_to_hub), CLT-97). It reconnects through the hub.
    HandedToHub,
    /// This program moved the device it reached through the ww hub into its own process
    /// ([Commander::move_to_direct](crate::Commander::move_to_direct), CLT-97): it reconnects directly.
    MovedFromHub,
    /// The device sent more than its host keeps, and lost its link for it (CLT-126): what it did, or `None` when the
    /// ww hub held the device and closed it (SRV-113).
    DeviceOverrun(Option<Overrun>),
}

impl GapReason {
    pub(crate) fn from_disconnect(reason: DisconnectReason) -> Self {
        match reason {
            DisconnectReason::HubHandover => GapReason::HubHandover,
            DisconnectReason::Other(DISCONNECT_LENT) => GapReason::Lent,
            DisconnectReason::Other(DISCONNECT_MOVED) => GapReason::MovedFromHub,
            DisconnectReason::Other(DISCONNECT_OVERRUN) => GapReason::DeviceOverrun(None),
            other => GapReason::Disconnect(other),
        }
    }

    /// The event loop ended with `error`.
    pub(crate) fn from_error(error: &anyhow::Error) -> Self {
        match error.downcast_ref() {
            Some(crate::Error::DeviceOverrun(overrun)) => {
                GapReason::DeviceOverrun(Some(overrun.clone()))
            }
            _ => GapReason::Lost(format!("{error:#}")),
        }
    }
}

impl std::fmt::Display for GapReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GapReason::Lost(why) => write!(f, "link lost: {why}"),
            GapReason::HubHandover => f.write_str("the ww hub handed over to a newer one"),
            GapReason::Lent => f.write_str("the ww hub lent the device to another program"),
            GapReason::HandedToHub => f.write_str("handed the device to the ww hub"),
            GapReason::MovedFromHub => {
                f.write_str("moved the device from the ww hub into this program")
            }
            GapReason::DeviceOverrun(Some(overrun)) => {
                write!(f, "the device {overrun}: the link was closed")
            }
            GapReason::DeviceOverrun(None) => {
                f.write_str("the device flooded the ww hub, which closed it")
            }
            GapReason::Disconnect(reason) => {
                write!(f, "disconnected by the other side: {reason:?}")
            }
        }
    }
}

/// What happened to the connection, see [Commander::connection_events](crate::Commander::connection_events).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConnectionEvent {
    /// A keep-trying connection (CLT-75) starts attempt `attempt` (1 for the first since the link went, or since the
    /// connection was made), racing its addresses (CLT-80).
    Connecting { attempt: u32 },
    /// A keep-trying connection (CLT-75) connected for the first time, at `address` (as `DeviceInfo::location` names
    /// it), after `attempts` attempts. Later connects are [Self::Reconnected].
    Connected { address: String, attempts: u32 },
    /// The link went. Calls in flight failed with [Error::Disconnected](crate::Error::Disconnected), and so does
    /// every call until a reconnect (they are never sent again by themselves). With `reconnecting`, the client
    /// connects again by itself (a connection through the hub, [crate::ClientConfig::hub_reconnect], or one handed to
    /// the hub, [crate::ClientConfig::allow_handover]): counted and
    /// reliable streams, observed levels and sinks wait for it.
    Disconnected {
        reason: GapReason,
        reconnecting: bool,
    },
    /// A reconnect attempt failed; the next comes after `retry_in`.
    AttemptFailed {
        attempt: u32,
        error: String,
        retry_in: Duration,
    },
    /// Connected again after a gap of `gap`: link setup is done and `resumed` counted and reliable streams,
    /// observed levels and credit sink sessions go on (their handles see `Resumed`, with gaps if the device didn't
    /// keep everything).
    Reconnected {
        gap: Duration,
        attempts: u32,
        resumed: usize,
    },
    /// The client stopped trying: no reconnect within the give-up time, a device with another API, versions the hub
    /// doesn't serve. The waiting streams end; connect a new client to go on.
    GaveUp { error: String },
    /// The link goes another way now (CLT-97): moved to the ww hub or back to this program, live or after a
    /// reconnect. Sent after [Self::Reconnected] when the reconnect changed the route.
    RouteChanged { route: Route },
}

/// How a connection reaches its device (CLT-97).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// This program holds the device.
    Direct,
    /// Through the ww hub, which holds the device.
    Hub,
}

impl Route {
    pub(crate) fn via_hub(via_hub: bool) -> Self {
        if via_hub { Route::Hub } else { Route::Direct }
    }
}

/// Where a connection is now, see [Commander::connection_state](crate::Commander::connection_state): what
/// [ConnectionEvent]s told so far, for an app that shows it rather than following every event.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConnectionState {
    /// Not connected, and trying: attempt `attempt` runs or waits for its turn (0 before the first one).
    Connecting { attempt: u32 },
    /// Connected to the device at `address` (as `DeviceInfo::location` names it), by `route`.
    Connected { address: String, route: Route },
    /// Not connected, and not trying: the link went on a connection that doesn't reconnect by itself, `disconnect()`
    /// was asked for, or the client gave up ([ConnectionEvent::GaveUp]).
    Disconnected,
}

/// What [Commander::retry_now](crate::Commander::retry_now) did (CLT-75), by where the connection was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RetryNow {
    /// Waiting between attempts: the next one starts now, and the wait after it is the backoff's first again.
    Attempting,
    /// An attempt was under way: it was stopped and a new one starts now, from the first address.
    Restarted,
    /// Connected: a ping went to the device. A link whose other end is gone shows up as an error of the medium when
    /// its OS knows (a reset TCP connection), otherwise at the peer timeout (10 s without a word from the device),
    /// and then reconnects as any lost link does.
    Pinged,
    /// The connection doesn't reconnect by itself, so there is nothing to hurry: a plain `connect()` (unless through
    /// the ww hub), `connect_blocking()`, one stopped by `disconnect()`, or one that gave up. Nothing was done.
    NotTrying,
}

/// The numbers above are `ww_local_socket`'s, which the client links only with the `local_socket` feature.
#[cfg(all(test, feature = "local_socket"))]
mod same_numbers {
    #[test]
    fn lent_numbers_are_the_hubs() {
        assert_eq!(super::DISCONNECT_LENT, ww_byte_stream::DISCONNECT_LENT);
        assert_eq!(super::DISCONNECT_MOVED, ww_byte_stream::DISCONNECT_MOVED);
        assert_eq!(
            super::DISCONNECT_OVERRUN,
            ww_byte_stream::DISCONNECT_OVERRUN
        );
        assert_eq!(super::STATUS_LENT, ww_byte_stream::Status::Lent.to_u8());
    }
}

/// Whether the device is reached through the ww hub now.
#[cfg(feature = "hub")]
pub(crate) fn is_through_hub(state: &ConnectionState) -> bool {
    matches!(
        state,
        ConnectionState::Connected {
            route: Route::Hub,
            ..
        }
    )
}
