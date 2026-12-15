//! Moving a device between this program and the ww hub (CLT-97), keeping the client and its streams:
//! [Commander::move_to_hub] hands a device this program holds directly to the hub and goes on through it,
//! [Commander::move_to_direct] takes a device it reaches through the hub into its own process.

use tokio::sync::{broadcast, oneshot, watch};

use crate::event_loop::command::{Command, HubMove};
use crate::{Commander, ConnectionEvent, ConnectionState, Route};

/// Why a move of the device didn't happen, see [Commander::move_to_hub] and [Commander::move_to_direct].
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
    /// The device stays where it is: the hub didn't take it or didn't give it, or couldn't be reached. The link goes
    /// on as it was.
    #[error("the device stays where it is: {0}")]
    Stayed(String),
    /// Other programs use the device through the hub, named in the text: the device stays in the hub.
    #[error("other programs use the device through the ww hub: {0}")]
    InUse(String),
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
                reconnected(&mut events, &mut state, Route::Hub).await
            }
        }
    }

    /// Takes the device this program reaches through the ww hub into its own process and goes on directly, keeping
    /// this client and its streams (CLT-97). The hub closes the device, and the client opens it again and resumes its
    /// streams, as after a reconnect; calls in flight fail with [Error::Disconnected](crate::Error::Disconnected).
    ///
    /// Returns once the link goes directly to the device, at once when it does already. Refused with
    /// [MoveError::InUse], naming them, while other programs use the device through the hub.
    pub async fn move_to_direct(&self) -> Result<(), MoveError> {
        let reconnect = self.reconnect_handle().ok_or(MoveError::Blocking)?;
        let mut state = reconnect.state.clone();
        match &*state.borrow_and_update() {
            ConnectionState::Connected {
                route: Route::Direct,
                ..
            } => return Ok(()),
            ConnectionState::Connected { .. } => {}
            _ => return Err(MoveError::NotConnected),
        }
        if !reconnect.reconnects() {
            return Err(MoveError::NoReconnect);
        }
        let key = reconnect.device_key().ok_or_else(|| {
            MoveError::Stayed(
                "this connection can't open the device itself: it names the device by its ww hub key, or the \
                 device takes more than one host"
                    .into(),
            )
        })?;
        // before the move: its events are all seen
        let mut events = reconnect.events.subscribe();
        let given = give(reconnect.config(), &key).await?;
        let moved = reconnected(&mut events, &mut state, Route::Direct).await;
        // the claim kept other programs from reopening it through the hub meanwhile
        given.release().await;
        moved
    }
}

/// The hub's claim on a device it gave this program, released once the program holds it.
#[cfg(feature = "hub")]
struct Given {
    hub: crate::hub::HubClient,
    id: u32,
}

#[cfg(feature = "hub")]
impl Given {
    async fn release(self) {
        if let Err(e) = self.hub.claims().release(self.id).call().await {
            // the claim goes with this connection anyway
            tracing::debug!("the ww hub: releasing claim {}: {e:?}", self.id);
        }
    }
}

/// Asks the hub the config reached it at to give the device `key` to this program, as the same client its tunnel
/// is, so that the tunnel doesn't count as another program's.
#[cfg(feature = "hub")]
async fn give(config: &crate::config::ValidatedConfig, key: &str) -> Result<Given, MoveError> {
    use crate::CallError;
    use crate::config::ConfigPiece;
    use ww_hub_api::GiveErrorOwned;

    let Some(meta) = &config.client_meta else {
        return Err(MoveError::Stayed(
            "the connection sends no client meta, so the ww hub can't tell its tunnel from other programs'".into(),
        ));
    };
    let meta = crate::ClientMeta::from_resolved(meta);
    let at = config.pieces.iter().rev().find_map(|p| match p {
        ConfigPiece::HubApi { path } | ConfigPiece::HubDevice { path, .. } => Some(path.clone()),
        _ => None,
    });
    let hub = crate::hub::HubClient::config(|c| {
        let c = match at.clone().flatten() {
            Some(path) => c.hub_api_at(path),
            None => c.hub_api(),
        };
        c.hub_reconnect(None).client_meta(meta.clone())
    })
    .connect()
    .await
    .map_err(|e| MoveError::Stayed(format!("connecting to the ww hub: {e}")))?;
    match hub.claims().give(key.to_owned()).call().await {
        Ok(id) => Ok(Given { hub, id }),
        Err(CallError::Device(GiveErrorOwned::InUse { clients })) => Err(MoveError::InUse(
            clients
                .iter()
                .map(crate::hub::describe_client)
                .collect::<Vec<_>>()
                .join(", "),
        )),
        Err(CallError::Device(GiveErrorOwned::Claimed { claim })) => Err(MoveError::Stayed(
            format!("{key} is claimed by {}", crate::hub::describe_claim(&claim)),
        )),
        Err(CallError::Device(GiveErrorOwned::NotOpen)) => Err(MoveError::Stayed(format!(
            "the ww hub doesn't hold {key} open"
        ))),
        Err(e) if e.is_unimplemented() => Err(MoveError::Stayed(
            "the running ww hub can't give devices out yet: `ww hub stop` it, or let it go idle"
                .into(),
        )),
        Err(e) => Err(MoveError::Stayed(format!("the ww hub: {key}: {e:?}"))),
    }
}

#[cfg(not(feature = "hub"))]
struct Given;

#[cfg(not(feature = "hub"))]
impl Given {
    async fn release(self) {}
}

#[cfg(not(feature = "hub"))]
async fn give(_config: &crate::config::ValidatedConfig, _key: &str) -> Result<Given, MoveError> {
    Err(MoveError::NoHub(
        "built without the `hub` feature of wire_weaver_client".into(),
    ))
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

/// Waits for the reconnect after the device was let go of: by `route`, or not.
async fn reconnected(
    events: &mut broadcast::Receiver<ConnectionEvent>,
    state: &mut watch::Receiver<ConnectionState>,
    to: Route,
) -> Result<(), MoveError> {
    let route_now = |state: &watch::Receiver<ConnectionState>| match &*state.borrow() {
        ConnectionState::Connected { route, .. } if *route == to => Ok(()),
        ConnectionState::Connected { address, .. } => Err(MoveError::Stayed(format!(
            "reconnected at {address}, {}",
            match to {
                Route::Hub => "directly, not through the ww hub",
                Route::Direct => "through the ww hub, not directly",
            }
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
