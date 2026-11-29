//! Reads every property of a device it knows nothing about: the walk, the reads and the JSON all come from the
//! device's introspection data, none from the bench supply's API crate.
//!
//! `cargo run -p bench_supply --example bench_supply_dump` against `bench_supply_sim` on this PC, or
//! `-- ws://ADDRESS:8081/ww` against another device of any API.

use std::io::{self, Write};

use anyhow::{Context as _, Result, anyhow};
use wire_weaver_client::{DynClient, DynResource, DynResourceKind};
use ww_json::Codec;
use ww_self::PropertyAccess;

#[tokio::main]
async fn main() -> Result<()> {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "ws://127.0.0.1:8081/ww".to_owned());
    let device = DynClient::from_config(
        wire_weaver_client::ClientConfig::new()
            .websocket_url(url)
            .no_ww_usb(),
    )
    .connect()
    .await?;
    run(&device, &mut io::stdout()).await?;
    Ok(())
}

/// Prints every readable property of `device` as `path = JSON`.
pub async fn run(device: &DynClient, out: &mut impl Write) -> Result<()> {
    // --8<-- [start:root]
    let bundle = device
        .device_introspect()
        .ok_or_else(|| anyhow!("the device sent no introspection data"))?
        .api_bundle;
    let root = DynResource::root(bundle.clone());
    let codec = Codec::new(&bundle);
    // --8<-- [end:root]
    let mut pending = vec![root];
    while let Some(resource) = pending.pop() {
        match resource.kind()? {
            // --8<-- [start:levels]
            DynResourceKind::Level(_) => {
                for child in resource.children().iter().rev() {
                    pending.push(resource.child(&child.ident)?);
                }
            }
            DynResourceKind::Array(_) => {
                let indices = resource.valid_indices(device.cmd()).await?;
                for index in indices.iter().collect::<Vec<_>>().into_iter().rev() {
                    pending.push(resource.index(index)?);
                }
            }
            // --8<-- [end:levels]
            // --8<-- [start:property]
            DynResourceKind::Property { ty, access }
                if !matches!(access, PropertyAccess::WriteOnly) =>
            {
                let value = resource.read(device.cmd()).await?;
                let json = codec
                    .to_json(&value, ty)
                    .with_context(|| resource.path().to_owned())?;
                writeln!(out, "{} = {json}", resource.path())?;
            }
            // --8<-- [end:property]
            DynResourceKind::Property { .. }
            | DynResourceKind::Method { .. }
            | DynResourceKind::Stream { .. } => {}
        }
    }
    Ok(())
}
