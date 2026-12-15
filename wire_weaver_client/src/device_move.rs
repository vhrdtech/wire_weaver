//! Moving a device between this program and the ww hub (CLT-97): [Commander::move_to_hub] hands a device this program
//! holds directly to the hub and goes on through it, keeping the client and its streams.

use tokio::sync::{broadcast, oneshot, watch};

use crate::event_loop::command::{Command, HubMove};
use crate::{Commander, ConnectionEvent, ConnectionState, Route};

/// Why a move of the device didn't happen, see [Commander::move_to_hub].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MoveError {
    /// The connection has no keeper to go on with: it was made by `connect_blocking()`.
    #[error("a connection made by connect_blocking() can't move: connect with connect()")]
    Blocking,
    /// The connection doesn't reconnect by itself ([ClientConfig::hub_reconnect](crate::ClientConfig::hub_reconnect)
    /// is off and it isn't a keep-trying one), and a move may have to reconnect.
    #[error("the connection doesn't reconnect by itself: set ClientConfig::hub_reconnect")]
    NoReconnect,
    /// Not connected to the device now.
    #[error("not connected to the device")]
    NotConnected,
    /// No ww hub runs and none could be started, or this build has no `hub` feature.
    #[error("no ww hub: {0}")]
    NoHub(String),
    /// The hub didn't take the device, or couldn't be reached: the link goes on as it was.
    #[error("the device stays in this program: {0}")]
    Stayed(String),
    /// The link went and didn't come back.
    #[error("the connection went while moving: {0}")]
    Lost(String),
}

impl Commander {
    /// Hands the device this program holds directly to the ww hub and goes on through it, keeping this client, its
    /// calls and its streams (CLT-97). On Linux a USB device's live link goes over without a gap (CLT-44); otherwise
    /// the device is let go of and reopened by the hub, and the client reconnects through it, its streams resumed
    /// (CLT-43). The hub is started when none runs. Unlike a handover another program asks for, it needs no
    /// [ClientConfig::allow_handover](crate::ClientConfig::allow_handover).
    ///
    /// Returns once the link goes through the hub, at once when it does already;
    /// [ConnectionEvent::RouteChanged] tells the same. Fails with [MoveError::Stayed] when the hub doesn't take the
    /// device, which then stays here.
    pub async fn move_to_hub(&self) -> Result<(), MoveError> {
        let reconnect = self.reconnect_handle().ok_or(MoveError::Blocking)?;
        let mut state = reconnect.state.clone();
        match &*state.borrow_and_update() {
            ConnectionState::Connected {
                route: Route::Hub, ..
            } => return Ok(()),
            ConnectionState::Connected { .. } => {}
            _ => return Err(MoveError::NotConnected),
        }
        if !reconnect.reconnects() {
            return Err(MoveError::NoReconnect);
        }
        hub_running().await?;
        // before the move: its events are all seen
        let mut events = reconnect.events.subscribe();
        let (done_tx, done_rx) = oneshot::channel();
        if self
            .cmd_tx()
            .send(Command::MoveToHub { done_tx })
            .await
            .is_err()
        {
            // the event loop ended: the unsent command is all the error holds
            return Err(MoveError::NotConnected);
        }
        match done_rx.await {
            // the keeper publishes the new route right after the link went over
            Ok(HubMove::Live) => match &*state
                .wait_for(|s| {
                    !matches!(
                        s,
                        ConnectionState::Connected {
                            route: Route::Direct,
                            ..
                        }
                    )
                })
                .await
                .map_err(|e| MoveError::Lost(e.to_string()))?
            {
                ConnectionState::Connected { .. } => Ok(()),
                _ => Err(MoveError::Lost("the link went after the move".into())),
            },
            Ok(HubMove::Kept) => Err(MoveError::Stayed(
                "the ww hub didn't take the device".into(),
            )),
            // let go of: the keeper reconnects through the hub; or the loop ended first, the keeper tells how
            Ok(HubMove::Released) | Err(_) => {
                reconnected_through_hub(&mut events, &mut state).await
            }
        }
    }
}

/// Starts the hub when none runs: a live handover goes to a running one.
#[cfg(feature = "hub")]
async fn hub_running() -> Result<(), MoveError> {
    crate::hub::ensure_running(true)
        .await
        .map(drop)
        .map_err(|e| MoveError::NoHub(e.to_string()))
}

#[cfg(not(feature = "hub"))]
async fn hub_running() -> Result<(), MoveError> {
    Err(MoveError::NoHub(
        "built without the `hub` feature of wire_weaver_client".into(),
    ))
}

/// Waits for the reconnect after the device was let go of: through the hub, or not.
async fn reconnected_through_hub(
    events: &mut broadcast::Receiver<ConnectionEvent>,
    state: &mut watch::Receiver<ConnectionState>,
) -> Result<(), MoveError> {
    let route_now = |state: &watch::Receiver<ConnectionState>| match &*state.borrow() {
        ConnectionState::Connected {
            route: Route::Hub, ..
        } => Ok(()),
        ConnectionState::Connected { address, .. } => Err(MoveError::Stayed(format!(
            "reconnected directly at {address}, not through the ww hub"
        ))),
        ConnectionState::Disconnected => Err(MoveError::Lost("not reconnecting".into())),
        ConnectionState::Connecting { .. } => Err(MoveError::Lost("still connecting".into())),
    };
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(ConnectionEvent::Reconnected { .. }) => return route_now(state),
                Ok(ConnectionEvent::GaveUp { error }) => return Err(MoveError::Lost(error)),
                Ok(ConnectionEvent::Disconnected { reason, reconnecting: false }) => {
                    return Err(MoveError::Lost(reason.to_string()));
                }
                Ok(_) => {}
                // missed some: the state has the outcome once it is connected again
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if let ConnectionState::Connected { .. } = &*state.borrow() {
                        return route_now(state);
                    }
                }
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(MoveError::Lost("the connection is gone".into()));
                }
            },
            // a loop that ended without a reconnect sends no event
            Ok(()) = state.changed() => {
                if let ConnectionState::Disconnected = &*state.borrow_and_update() {
                    return Err(MoveError::Lost("not reconnecting".into()));
                }
            }
        }
    }
}
