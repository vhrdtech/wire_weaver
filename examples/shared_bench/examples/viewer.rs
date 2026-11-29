//! A viewer of the shared bench, through the ww hub: prints a few readings of the supply voltage, the programs
//! connected to the hub, and the claims on the device. It claims nothing, so it runs next to any other program.
//!
//! `cargo run -p shared_bench --example shared_bench_viewer` with `shared_bench_sim` running, or `-- KEY` for
//! another device.

use std::io::{self, Write};

use anyhow::Result;
use shared_bench::SharedBench;
use wire_weaver_client::ClientMeta;
use ww_hub::client::HubClient;

/// Supply readings the viewer prints.
const READINGS: usize = 3;

#[tokio::main]
async fn main() -> Result<()> {
    ww_hub::main_if_hub();
    let key = match std::env::args().nth(1) {
        Some(key) => key,
        None => shared_bench::device_key(&shared_bench::default_socket()?),
    };
    let meta = ClientMeta::new();
    let bench = SharedBench::config(|c| c.hub_device(key.clone()).client_meta(meta.clone()))
        .connect()
        .await?;
    let hub = HubClient::config(|c| c.hub_api().client_meta(meta.clone()))
        .connect()
        .await?;
    run(&hub, &bench, &key, &mut io::stdout()).await
}

/// Prints [READINGS] supply readings, the hub's clients and the claims on the device `key`.
pub async fn run(
    hub: &HubClient,
    bench: &SharedBench,
    key: &str,
    out: &mut impl Write,
) -> Result<()> {
    // --8<-- [start:supply]
    let mut supply = bench.supply().call().await?;
    for _ in 0..READINGS {
        let reading = supply.recv().await?;
        writeln!(out, "supply: {reading}")?;
    }
    // --8<-- [end:supply]

    // --8<-- [start:clients]
    // a program's connections (to the hub's API, to each device) share its instance id
    let mut seen = Vec::new();
    for client in hub.registry().clients().call().await? {
        if !seen.contains(&client.instance_id) {
            seen.push(client.instance_id);
            writeln!(out, "program: {} ({})", client.program, client.kind)?;
        }
    }
    for claim in hub.claims().claims(key.into()).call().await? {
        writeln!(
            out,
            "claim {} on {}: {} by {}",
            claim.id, claim.label, claim.purpose, claim.holder.program
        )?;
    }
    // --8<-- [end:clients]
    Ok(())
}
