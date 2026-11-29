//! Reaches the hub's lamp through the media box: waits for the hub to be up, toggles the lamp twice and reads it
//! back, then reads the box's own volume.
//!
//! `cargo run -p media_box --example media_box_client` while `media_hub` and `media_box` run.

use std::io::{self, Write};

use anyhow::{Result, bail};
use media_box::client::{HubClient, MediaBoxClient};
use wire_weaver::ww_api::mount::MountPresenceOwned;

#[tokio::main]
async fn main() -> Result<()> {
    let media_box = MediaBoxClient::config(|c| c.websocket_url("ws://127.0.0.1:8090/").no_ww_usb())
        .connect()
        .await?;
    run(&media_box, &mut io::stdout()).await
}

/// Waits for the hub, toggles its lamp through the box and reads the box's volume; one line per step.
///
/// # Errors
///
/// A call fails, or the hub goes before it was up.
pub async fn run(media_box: &MediaBoxClient, out: &mut impl Write) -> Result<()> {
    // --8<-- [start:view]
    // a view of the hub slot, for a generated client of the hub's API
    let view = media_box.hub()?.view_for(&HubClient::client_line()).await?;
    // the hub may not be up yet: wait until the view has learned its API
    let mut status = view.status();
    let presence = status
        .wait_for(|p| matches!(p, MountPresenceOwned::Up { .. }))
        .await?
        .clone();
    let MountPresenceOwned::Up { api, wire, .. } = presence else {
        bail!("the hub is not up");
    };
    let v = &api.version;
    let wire = wire.map(|w| w.to_string()).unwrap_or_default();
    writeln!(
        out,
        "hub: up, {} {}.{}.{} {wire}",
        api.crate_id, v.major.0, v.minor.0, v.patch.0
    )?;
    let hub = HubClient::on_mount(&view)?;
    // --8<-- [end:view]

    // --8<-- [start:calls]
    // the hub's own paths: the view puts the slot's path in front
    let on = hub.lamp().toggle().call().await?;
    writeln!(out, "lamp.toggle() -> {on}")?;
    let on = hub.lamp().toggle().call().await?;
    writeln!(out, "lamp.toggle() -> {on}")?;
    let brightness = hub.lamp().read_brightness().read().await?;
    writeln!(out, "lamp.brightness: {} %", brightness.get())?;
    // --8<-- [end:calls]

    // the box's own items are as before
    let volume = media_box.read_volume().read().await?;
    writeln!(out, "volume: {} %", volume.get())?;
    Ok(())
}
