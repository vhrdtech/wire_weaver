//! A bit rate sweep on bus 0 of the shared bench, through the ww hub: claims the bus, so that no other program
//! sends there meanwhile, sends a frame at each bit rate, and lets go.
//!
//! `cargo run -p shared_bench --example shared_bench_sweep` with `shared_bench_sim` running, or `-- KEY` for
//! another device. Starts the hub when none runs: this program can serve as the hub itself.

use std::io::{self, Write};

use anyhow::{Result, anyhow};
use shared_bench::SharedBench;
use shared_bench_api::{Bitrate, FrameId};
use wire_weaver_client::{CallError, ClientMeta};
use ww_hub::client::HubClient;

#[tokio::main]
async fn main() -> Result<()> {
    // --8<-- [start:main]
    ww_hub::main_if_hub();
    let key = match std::env::args().nth(1) {
        Some(key) => key,
        None => shared_bench::device_key(&shared_bench::default_socket()?),
    };
    // one program: its device client and its hub client share one client instance
    let meta = ClientMeta::new().purpose("bitrate sweep");
    let bench = SharedBench::config(|c| c.hub_device(key.clone()).client_meta(meta.clone()))
        .connect()
        .await?;
    let hub = HubClient::config(|c| c.hub_api().client_meta(meta.clone()))
        .connect()
        .await?;
    // --8<-- [end:main]
    run(&hub, &bench, &key, &mut io::stdout()).await
}

/// Claims bus 0 of the device `key`, sweeps its bit rate with a frame at each, and releases the claim.
pub async fn run(
    hub: &HubClient,
    bench: &SharedBench,
    key: &str,
    out: &mut impl Write,
) -> Result<()> {
    // --8<-- [start:claim]
    let claim = hub
        .claims()
        .claim(
            key.into(),
            shared_bench::bus_path(0),
            "bitrate sweep".into(),
            Some(600),
        )
        .call()
        .await
        .map_err(|e| match e {
            CallError::Device(e) => anyhow!("bus 0 is not free: {e:?}"),
            e => anyhow!("the hub: {e:?}"),
        })?;
    writeln!(out, "claimed bus 0: claim {claim}")?;
    // --8<-- [end:claim]

    // --8<-- [start:sweep]
    let bus = bench.bus(0);
    for kbit in [125, 250, 500] {
        bus.write_bitrate(Bitrate::bounded(kbit)).write().await?;
        let sent = bus.send(FrameId(0x123)).call().await?;
        writeln!(out, "{kbit} kbit/s: frame {} sent", sent.get())?;
    }
    // --8<-- [end:sweep]

    // --8<-- [start:release]
    hub.claims()
        .release(claim)
        .call()
        .await
        .map_err(|e| anyhow!("releasing claim {claim}: {e:?}"))?;
    writeln!(out, "released bus 0")?;
    // --8<-- [end:release]
    Ok(())
}
