//! Finds flows of the dissector by their keys, before and after the device reads its capture again.
//!
//! `cargo run -p dissector --example dissector_flows` against `dissector_sim` on this PC, or
//! `-- ws://ADDRESS:8081/ww` against another.

use std::io::{self, Write};

use anyhow::{Context as _, Result};
use dissector::{Dissector, FLOWS};
use dissector_api::{DetectorNameOwned, Endpoint, FlowKey, Port, Proto};
use ww_keyed::KeyEvent;
use ww_si::origins::DeviceMicros;

#[tokio::main]
async fn main() -> Result<()> {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "ws://127.0.0.1:8081/ww".to_owned());
    let device = Dissector::config(|c| c.websocket_url(url.clone()).no_ww_usb())
        .connect()
        .await?;
    run(&device, &mut io::stdout()).await?;
    device.disconnect().asynch().await?;
    Ok(())
}

/// Looks the web flow up by its key, watches the device read its capture again, and looks it up once more.
pub async fn run(device: &Dissector, out: &mut impl Write) -> Result<()> {
    // --8<-- [start:by_key]
    let web = FlowKey {
        proto: Proto::Tcp,
        src: Endpoint {
            addr: [10, 0, 0, 1],
            port: Port(50_000),
        },
        dst: Endpoint {
            addr: [10, 0, 0, 2],
            port: Port(443),
        },
        first_seen: DeviceMicros::from_raw(100),
    };
    let flow = device.flow_by(&web).await?.context("no web flow")?;
    let bytes = flow.read_bytes().read().await?;
    let packets = flow.read_packets().read().await?;
    writeln!(out, "web flow: {bytes} in {packets}")?;
    // --8<-- [end:by_key]

    // --8<-- [start:lookups]
    let index = device.flow_index_of(&web).await?;
    writeln!(out, "web flow is at index {index:?}")?;
    let first = device.flow_key(0).await?;
    writeln!(out, "flow 0 is {}", describe(&first))?;
    // --8<-- [end:lookups]

    // --8<-- [start:watch]
    let mut keys = device.flow_keys().await?;
    device.replay().call().await?;
    // every flow is removed, then added again
    for _ in 0..2 * FLOWS {
        match keys.recv().await? {
            KeyEvent::Added { index, key } => {
                writeln!(out, "added {} {}", index.0, describe(&key))?;
            }
            KeyEvent::Removed { index } => writeln!(out, "removed {}", index.0)?,
            // a newer device may send events this program doesn't know
            KeyEvent::Unknown(_) => writeln!(out, "unknown event")?,
        }
    }
    // --8<-- [end:watch]

    // --8<-- [start:again]
    let index = device.flow_index_of(&web).await?;
    writeln!(out, "web flow is now at index {index:?}")?;
    // --8<-- [end:again]

    // --8<-- [start:detector]
    let uplink = DetectorNameOwned("uplink".to_owned());
    let index = device.detector_by(&uplink).await?.context("no uplink")?;
    let seen = device.read_detector(index).read().await?;
    writeln!(out, "detector uplink saw {seen}")?;
    // --8<-- [end:detector]
    Ok(())
}

/// A flow's key in the words a reader uses: `tcp 10.0.0.1:50000 -> 10.0.0.2:443`.
fn describe(key: &FlowKey) -> String {
    let proto = match key.proto {
        Proto::Tcp => "tcp",
        Proto::Udp => "udp",
        Proto::Unknown(_) => "?",
    };
    let end = |e: &Endpoint| {
        let [a, b, c, d] = e.addr;
        format!("{a}.{b}.{c}.{d}:{}", e.port.0)
    };
    format!("{proto} {} -> {}", end(&key.src), end(&key.dst))
}
