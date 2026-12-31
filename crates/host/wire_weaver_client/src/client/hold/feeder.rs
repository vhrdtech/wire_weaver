//! The signs of life the client gives by itself, on the event loop's runtime.

use super::kept::Level;
use super::state::Shared;
use crate::Error;
use crate::client::arming::ArmingCalls;
use crate::connection_event::ConnectionState;
use crate::event_loop::commander::WeakTransport;
use crate::rt::StdInstant;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use tracing::debug;
use ww_client_core::Feeding;
use ww_client_server::PathKindOwned;

/// Between two signs once the arming must be over: they still learn the device's record, or that the level is on after all.
const AFTER_LOSS: Duration = Duration::from_secs(1);

pub(super) struct Feeder {
    /// Doesn't keep the connection open
    pub(super) transport: WeakTransport,
    pub(super) path_kind: PathKindOwned,
    pub(super) speaks: ArmingCalls,
    pub(super) shared: Arc<Shared>,
    pub(super) connection: Option<watch::Receiver<ConnectionState>>,
}

impl Feeder {
    /// Signs for the level taken at `taken` until `stop` closes, the level is lost for good, or the connection's
    /// last handle is gone.
    pub(super) async fn run(mut self, taken: StdInstant, mut stop: oneshot::Receiver<()>) {
        let mut feeding = Feeding::new(self.shared.time(), taken);
        if let Some(connection) = &mut self.connection {
            connection.mark_unchanged();
        }
        while self.shared.wants_signs() {
            let now = super::clock::now();
            let mut wait = feeding.next().saturating_duration_since(now);
            if self.shared.check(now).is_err() {
                wait = wait.max(AFTER_LOSS);
            }
            tokio::select! {
                _ = &mut stop => return,
                () = crate::rt::sleep(wait) => {}
                // what was sent on the old link is gone, and part of the time with it
                () = connected_again(&mut self.connection) => {}
            }
            if !self.sign() {
                return;
            }
            feeding.sent(super::clock::now());
        }
    }

    /// Sends one, on its own: the next one goes out in time also when this one is never answered. `false` when the
    /// connection's last handle is gone.
    fn sign(&self) -> bool {
        let Some(transport_cmd_tx) = self.transport.upgrade() else {
            return false;
        };
        // its answer counts for as long as the arming may last, and later only as news
        let wait = Duration::from_millis(self.shared.time().get().into())
            .max(transport_cmd_tx.default_timeout().min(AFTER_LOSS * 3));
        let level = Level {
            transport_cmd_tx,
            path_kind: self.path_kind.clone(),
            speaks: self.speaks.clone(),
        };
        let shared = self.shared.clone();
        crate::rt::spawn(async move {
            match level.sign(wait, &shared).await {
                Ok(()) => {}
                Err(Error::Timeout) => debug!("a sign of life got no answer in {wait:?}"),
                Err(e) => debug!("a sign of life failed: {e}"),
            }
        });
        true
    }
}

/// Waits until the link is up anew. Never, where nothing reconnects it.
async fn connected_again(connection: &mut Option<watch::Receiver<ConnectionState>>) {
    if let Some(connection) = connection {
        while connection.changed().await.is_ok() {
            let up = matches!(
                *connection.borrow_and_update(),
                ConnectionState::Connected { .. }
            );
            if up {
                return;
            }
        }
    }
    std::future::pending().await
}
