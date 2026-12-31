//! Which levels programs have armed through the running hub, and stopping a program there: `ww hub armed` and
//! `ww hub disarm` (SRV-122).

use crate::untrusted::escape;
use crate::util::display_path;
use anyhow::{Result, anyhow, bail};
use wire_weaver::call::ErrorKind;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver_client::hub::HubClient;
use wire_weaver_client::{CallError, ClientConfig, DynClient, DynResource, DynResourceKind};
use ww_hub_api::{ArmedEntryOwned, ArmedId, DisarmErrorOwned};

/// A line per level a program has armed through the hub: what replacing the hub would disturb.
///
/// # Errors
///
/// When the hub doesn't answer, or is too old to say.
pub async fn in_charge(hub: &HubClient, config: &dyn Fn() -> ClientConfig) -> Result<Vec<String>> {
    let mut lines = vec![];
    for level in armed(hub, config, None).await? {
        lines.push(format!(
            "{} on {} is armed by {} (pid {})",
            level.level,
            escape(&level.key),
            level.program(),
            level.entry.client.pid
        ));
    }
    Ok(lines)
}

/// `who`, the name a program gave with a level, or `program` where it gave none.
fn name_of(who: &str, program: &str) -> String {
    escape(if who.is_empty() { program } else { who }).into_owned()
}

/// The device `key`, or every device of the hub without one.
async fn keys(hub: &HubClient, key: Option<&str>) -> Result<Vec<String>> {
    if let Some(key) = key {
        return Ok(vec![key.to_owned()]);
    }
    let devices = hub.registry().devices().call().await?;
    Ok(devices.into_iter().map(|device| device.key).collect())
}

/// The names of the levels at `paths` in the API of the device `key`, in their order.
async fn level_names(
    config: &dyn Fn() -> ClientConfig,
    socket: &str,
    key: &str,
    paths: Vec<&[UNib32]>,
) -> Result<Vec<String>> {
    if paths.is_empty() {
        return Ok(vec![]);
    }
    // only for the names: without it the list shows numbers
    let device = DynClient::from_config(config().hub_device_at(socket.to_owned(), key.to_owned()))
        .connect()
        .await
        .inspect_err(|e| tracing::debug!("no level names for {key}: {e}"))
        .ok();
    let names = paths.into_iter().map(|path| {
        let path: Vec<u32> = path.iter().map(|id| id.0).collect();
        device
            .as_ref()
            .and_then(|device| level_name(device, &path))
            .unwrap_or_else(|| format!("{path:?}"))
    });
    let names = names.collect();
    if let Some(device) = device {
        device.disconnect().asynch().await?;
    }
    Ok(names)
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

/// One armed level, by name.
#[derive(Debug)]
pub struct ArmedLevel {
    /// The device's hub key.
    pub key: String,
    /// The level's name in the API, the numbers of its path where the API isn't known.
    pub level: String,
    /// What the hub says of it.
    pub entry: ArmedEntryOwned,
}

impl ArmedLevel {
    /// The name the program armed the level by, or the program's own.
    pub fn program(&self) -> String {
        name_of(&self.entry.who, &self.entry.client.program)
    }
}

/// The armed levels of the device `key`, of every device of the hub without one, as far as their programs told the hub.
/// `config` is what a connection for the levels' names starts from.
///
/// # Errors
///
/// When the hub doesn't answer, or is older than the list.
pub async fn armed(
    hub: &HubClient,
    config: &dyn Fn() -> ClientConfig,
    key: Option<&str>,
) -> Result<Vec<ArmedLevel>> {
    let socket = hub.info().call().await?.socket;
    let mut armed = vec![];
    for key in keys(hub, key).await? {
        let entries = hub.armed().list(key.clone()).call().await.map_err(|e| {
            if matches!(e.call_kind(), ErrorKind::Unimplemented) {
                return anyhow!(
                    "the running hub is older than this ww and knows no armed levels: `ww hub stop` ends it, the next \
                     program starts a new one"
                );
            }
            e.into()
        })?;
        let paths = entries.iter().map(|entry| entry.path.as_slice());
        let names = level_names(config, &socket, &key, paths.collect()).await?;
        armed.extend(
            names
                .into_iter()
                .zip(entries)
                .map(|(level, entry)| ArmedLevel {
                    key: key.clone(),
                    level,
                    entry,
                }),
        );
    }
    Ok(armed)
}

/// Disarms the level `id` of the device `key` in the place of its program, once `confirm` says yes to what that does.
/// Gives the level.
///
/// # Errors
///
/// When there is no such level, `confirm` says no, or the device doesn't take it.
pub async fn disarm(
    hub: &HubClient,
    config: &dyn Fn() -> ClientConfig,
    key: &str,
    id: u32,
    confirm: &mut dyn FnMut(&str) -> Result<bool>,
) -> Result<ArmedLevel> {
    let gone = || anyhow!("no armed level {id} on {key}: `ww hub armed` lists them");
    let levels = armed(hub, config, Some(key)).await?;
    let level = levels
        .into_iter()
        .find(|level| level.entry.id.0 == id)
        .ok_or_else(gone)?;
    let question = format!(
        "this disarms {}, which '{}' has armed: the device writes the level's safe values. Go on?",
        level.level,
        level.program()
    );
    if !confirm(&question)? {
        bail!("not confirmed, the level stays armed");
    }
    match hub.armed().disarm(key.to_owned(), ArmedId(id)).call().await {
        Ok(()) => Ok(level),
        Err(CallError::Device(DisarmErrorOwned::UnknownId)) => Err(gone()),
        Err(CallError::Device(DisarmErrorOwned::NoAnswer)) => {
            bail!("the device didn't answer: the level may be armed still")
        }
        Err(CallError::Device(DisarmErrorOwned::Refused { why })) => {
            bail!("the device refused: {}", escape(&why))
        }
        Err(e) => Err(anyhow!("disarming the level: {e:?}")),
    }
}
