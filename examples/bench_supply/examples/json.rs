//! Shows a channel's rating of the bench supply in the three forms `ww_json` writes: JSON, TOML and a JSON Schema.
//!
//! `cargo run -p bench_supply --example bench_supply_json` against `bench_supply_sim` on this PC, or
//! `-- ws://ADDRESS:8081/ww` against another device.

use std::io::{self, Write};

use anyhow::{Result, anyhow};
use wire_weaver_client::{ClientConfig, DynClient, DynResource, DynResourceKind};
use ww_json::Codec;

#[tokio::main]
async fn main() -> Result<()> {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "ws://127.0.0.1:8081/ww".to_owned());
    let device = DynClient::from_config(ClientConfig::new().websocket_url(url).no_ww_usb())
        .connect()
        .await?;
    run(&device, &mut io::stdout()).await?;
    Ok(())
}

/// Prints channel 1's rating as JSON and TOML, then the JSON Schema of the type, and reads a value back from JSON.
pub async fn run(device: &DynClient, out: &mut impl Write) -> Result<()> {
    let bundle = device
        .device_introspect()
        .ok_or_else(|| anyhow!("the device sent no introspection data"))?
        .api_bundle;
    let root = DynResource::root(bundle.clone());
    let rating = root.walk("channel[1].RATING")?;
    let DynResourceKind::Property { ty, .. } = rating.kind()? else {
        return Err(anyhow!("RATING is not a property"));
    };
    let value = rating.read(device.cmd()).await?;

    // --8<-- [start:forms]
    let codec = Codec::new(&bundle);
    let json = codec.to_json(&value, ty)?;
    writeln!(out, "json: {json}")?;
    let toml = codec.to_toml(&value, ty)?;
    writeln!(out, "toml:\n{toml}")?;
    // --8<-- [end:forms]

    // --8<-- [start:schema]
    let schema = ww_json::schema::type_schema(ty, &bundle)?;
    let properties = &schema["$defs"];
    writeln!(
        out,
        "schema definitions: {}",
        properties.as_object().map_or(0, |o| o.len())
    )?;
    // --8<-- [end:schema]

    // --8<-- [start:back]
    let edited = serde_json::json!({"voltage": "12 V", "current": "2 A"});
    let back = codec.from_json(&edited, ty)?;
    writeln!(out, "read back: {}", codec.to_json(&back, ty)?)?;
    // --8<-- [end:back]
    Ok(())
}
