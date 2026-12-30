//! Tells the ww hub which level this program arms (SRV-122): the hub knows an arming call only by its path. It then
//! lets the pings past a claim, and disarms the level at once when this program is gone. A direct link needs none of it.

use crate::client::hold::run_on_loop;
use crate::client::prepared_connection::Reconnect;
use crate::config::ConfigPiece;
use crate::connection_event::is_through_hub;
use crate::event_loop::command::Command;
use crate::hub::HubClient;
use crate::{CallError, Error};
use std::sync::Weak;
use tokio::sync::{oneshot, watch};
use tracing::{debug, warn};
use wire_weaver::call::ErrorKind as CallErrorKind;
use wire_weaver::shrink_wrap::UNib32;
use ww_client_server::ResourceIndex;
use ww_hub_api::{TellError, TraitIdOwned};
use ww_si::Millis;

/// The time in force, once the device granted one. The hub is told until this is dropped.
pub(crate) type Telling = watch::Sender<Option<Millis<u32>>>;

/// What to tell the hub of a level.
pub(crate) struct TellTarget {
    reconnect: Weak<Reconnect>,
    /// The level's place in the device's own API
    level: Vec<UNib32>,
    /// The item id of the trait's mount in the level
    mount: UNib32,
    who: String,
    /// A hub that can't help was warned about: one warning is enough
    is_warned: bool,
}

/// The hub being told.
pub(crate) struct Starting {
    /// Starts it.
    pub(crate) start: Command,
    /// Closes or answers once the hub was told, or can't be.
    pub(crate) told: oneshot::Receiver<()>,
    pub(crate) telling: Telling,
}

impl TellTarget {
    pub(crate) fn new(
        reconnect: Weak<Reconnect>,
        level: &[ResourceIndex],
        mount: UNib32,
        who: String,
    ) -> Self {
        TellTarget {
            reconnect,
            level: level.iter().map(|n| n.get()).collect(),
            mount,
            who,
            is_warned: false,
        }
    }

    pub(crate) fn start(self) -> Starting {
        let (told_tx, told) = oneshot::channel();
        let (telling, time) = watch::channel(None);
        Starting {
            start: run_on_loop(move || self.keep(told_tx, time)),
            told,
            telling,
        }
    }

    /// Tells the hub now, and again when the link reaches a hub anew: a new hub knows nothing of the level.
    async fn keep(
        mut self,
        told: oneshot::Sender<()>,
        mut time: watch::Receiver<Option<Millis<u32>>>,
    ) {
        let Some(mut state) = self.reconnect.upgrade().map(|r| r.state.clone()) else {
            return;
        };
        if is_through_hub(&state.borrow_and_update()) {
            self.tell(None).await;
        }
        // whoever asked may be gone
        _ = told.send(());
        loop {
            tokio::select! {
                granted = time.changed() => match granted {
                    Ok(()) => continue,
                    Err(_) => return,
                },
                changed = state.changed() => if changed.is_err() { return },
            }
            if is_through_hub(&state.borrow_and_update()) {
                let time = *time.borrow();
                self.tell(time).await;
            }
        }
    }

    /// The level is armed with or without the hub's help, so nothing here is an error of the program.
    async fn tell(&mut self, time: Option<Millis<u32>>) {
        let Some(reconnect) = self.reconnect.upgrade() else {
            return;
        };
        let Some(key) = hub_key(&reconnect) else {
            return;
        };
        let told = match crate::device_move::connect_hub(reconnect.config()).await {
            Ok(hub) => self.tell_hub(&hub, key, time).await,
            Err(e) => Err(CallError::Client(Error::Other(e.to_string()))),
        };
        if let Some(warning) = self.warning(told) {
            warn!("{warning}");
        }
    }

    async fn tell_hub(
        &self,
        hub: &HubClient,
        key: String,
        time: Option<Millis<u32>>,
    ) -> Result<(), CallError<TellError>> {
        let of = TraitIdOwned {
            crate_id: "ww_arming".into(),
            name: "Arming".into(),
            wire: ww_arming::WIRE,
        };
        let time = time.map(|time| Millis::new(UNib32(time.get())));
        hub.armed()
            .tell(
                key,
                self.level.clone(),
                self.mount,
                of,
                self.who.clone(),
                time,
            )
            .call()
            .await
    }

    /// The warning for a hub that doesn't help, once for each arming.
    fn warning(&mut self, told: Result<(), CallError<TellError>>) -> Option<String> {
        let why = match told {
            Ok(()) => return None,
            Err(e) if is_older(&e) => "it is older than this program".to_string(),
            Err(CallError::Device(TellError::UnknownTrait)) => {
                "it knows another version of the trait Arming".to_string()
            }
            Err(CallError::Client(e)) => e.to_string(),
            Err(e) => format!("{e:?}"),
        };
        if std::mem::replace(&mut self.is_warned, true) {
            debug!("the ww hub still doesn't help with an armed level: {why}");
            return None;
        }
        Some(format!(
            "the ww hub doesn't help with the armed level /{}: {why}. The device alone ends it when this program is gone, \
             and another program's claim refuses its pings",
            self.level
                .iter()
                .map(|n| n.0.to_string())
                .collect::<Vec<_>>()
                .join("/")
        ))
    }
}

/// The key the hub names the device by: the one it was asked for with, or the one the device has.
fn hub_key(reconnect: &Reconnect) -> Option<String> {
    let mut pieces = reconnect.config().pieces.iter().rev();
    let asked = pieces.find_map(|piece| match piece {
        ConfigPiece::HubDevice { key, .. } => Some(key.clone()),
        _ => None,
    });
    asked.or_else(|| reconnect.device_key())
}

/// Whether the hub has no `Hub::armed`: one from before it answers that there is no such path.
fn is_older(e: &CallError<TellError>) -> bool {
    match e {
        CallError::Unimplemented { .. } => true,
        CallError::Client(e) => e.call_kind() == CallErrorKind::Unimplemented,
        CallError::Device(_) | CallError::Common(_) => false,
    }
}

#[cfg(test)]
mod tests;
