//! `ww hub holds` and `ww hub end-hold` (SRV-118): who is in charge of which level through the running hub, and
//! ending a hold for its program.

use crate::untrusted::escape;
use crate::util::display_path;
use anyhow::{Result, anyhow, bail};
use wire_weaver_client::hub::HubClient;
use wire_weaver_client::{CallError, ClientConfig, DynClient, DynResource, DynResourceKind};
use ww_hub_api::{EndHoldErrorOwned, HoldEntryOwned, HoldId};

/// One open hold, with its level by name.
#[derive(Debug)]
pub struct HeldLevel {
    /// The device's hub key.
    pub key: String,
    /// The level's name in the API, the numbers of its path where the API isn't known.
    pub level: String,
    /// What the hub says of it.
    pub entry: HoldEntryOwned,
}

impl HeldLevel {
    /// The name the program gave with the hold, or the program's own.
    pub fn holder(&self) -> String {
        let who = if self.entry.who.is_empty() {
            &self.entry.client.program
        } else {
            &self.entry.who
        };
        escape(who).into_owned()
    }
}

/// The open holds on the device `key`, on every device of the hub without one. `config` is what a connection for the
/// levels' names starts from.
///
/// # Errors
///
/// When the hub doesn't answer.
pub async fn holds(
    hub: &HubClient,
    config: &dyn Fn() -> ClientConfig,
    key: Option<&str>,
) -> Result<Vec<HeldLevel>> {
    let keys = match key {
        Some(key) => vec![key.to_owned()],
        None => {
            let devices = hub.registry().devices().call().await?;
            devices.into_iter().map(|device| device.key).collect()
        }
    };
    let socket = hub.info().call().await?.socket;
    let mut held = vec![];
    for key in keys {
        let entries = hub.holds().list(key.clone()).call().await?;
        if entries.is_empty() {
            continue;
        }
        // only for the names: without it the list shows numbers
        let device = DynClient::from_config(config().hub_device_at(socket.clone(), key.clone()))
            .connect()
            .await
            .inspect_err(|e| tracing::debug!("no level names for {key}: {e}"))
            .ok();
        for entry in entries {
            let path: Option<Vec<u32>> = entry
                .path
                .as_ref()
                .map(|path| path.iter().map(|id| id.0).collect());
            let level = match &path {
                None => "a level named by its trait".to_owned(),
                Some(path) => device
                    .as_ref()
                    .and_then(|device| level_name(device, path))
                    .unwrap_or_else(|| format!("{path:?}")),
            };
            held.push(HeldLevel {
                key: key.clone(),
                level,
                entry,
            });
        }
        if let Some(device) = device {
            device.disconnect().asynch().await?;
        }
    }
    Ok(held)
}

/// `supply[1]` for the resource ids of a level, `None` when the device's API doesn't have them.
fn level_name(device: &DynClient, path: &[u32]) -> Option<String> {
    let bundle = device.device_introspect()?.api_bundle.clone();
    let mut resource = DynResource::root(bundle);
    let mut ids = path.iter();
    while let Some(id) = ids.next() {
        let item = resource.children().iter().find(|item| item.id.0 == *id)?;
        resource = resource.child(&item.ident).ok()?;
        if matches!(resource.kind().ok()?, DynResourceKind::Array(_)) {
            resource = resource.index(*ids.next()?).ok()?;
        }
    }
    Some(escape(display_path(resource.path())).into_owned())
}

/// Ends the hold `id` on the device `key` for its program, once `confirm` says yes to what that does. Gives the hold
/// that was ended.
///
/// # Errors
///
/// When there is no such hold, `confirm` says no, or the device doesn't take the end.
pub async fn end_hold(
    hub: &HubClient,
    config: &dyn Fn() -> ClientConfig,
    key: &str,
    id: u32,
    confirm: &mut dyn FnMut(&str) -> Result<bool>,
) -> Result<HeldLevel> {
    let gone = || anyhow!("no hold {id} on {key}: `ww hub holds` lists them");
    let held = holds(hub, config, Some(key)).await?;
    let held = held
        .into_iter()
        .find(|held| held.entry.id.0 == id)
        .ok_or_else(gone)?;
    let question = format!(
        "this ends the hold of '{}' on {}: the device takes the level to its safe state. Go on?",
        held.holder(),
        held.level
    );
    if !confirm(&question)? {
        bail!("not confirmed, the hold goes on");
    }
    match hub.holds().end(key.to_owned(), HoldId(id)).call().await {
        Ok(()) => Ok(held),
        Err(CallError::Device(EndHoldErrorOwned::UnknownHold)) => Err(gone()),
        Err(CallError::Device(EndHoldErrorOwned::NoAnswer)) => {
            bail!("the device didn't answer: the hold may be open still")
        }
        Err(CallError::Device(EndHoldErrorOwned::Refused { why })) => {
            bail!("the device refused: {}", escape(&why))
        }
        Err(e) => Err(anyhow!("ending the hold: {e:?}")),
    }
}
