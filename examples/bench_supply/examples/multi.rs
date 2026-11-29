//! Sets and reads back both channels of the bench supply with one request each, and counts the round trips.
//!
//! `cargo run -p bench_supply --example bench_supply_multi` against `bench_supply_sim` on this PC, or
//! `-- ws://ADDRESS:8081/ww` against another.

use std::io::{self, Write};

use anyhow::{Result, anyhow};
use bench_supply::BenchSupply;
use bench_supply_api::Voltage;
use wire_weaver_client::MultiRead as _;
use wire_weaver_client::multi::{read_array, write_array};
use ww_client_server::{MultiIndexOwned, resource_path};

#[tokio::main]
async fn main() -> Result<()> {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "ws://127.0.0.1:8081/ww".to_owned());
    let device = BenchSupply::config(|c| c.websocket_url(url.clone()).no_ww_usb())
        .connect()
        .await?;
    run(&device, &mut io::stdout()).await?;
    device.disconnect().asynch().await?;
    Ok(())
}

/// Sets every channel's voltage limit in one request and reads them back in one.
pub async fn run(device: &BenchSupply, out: &mut impl Write) -> Result<()> {
    // --8<-- [start:write_array]
    let channels = MultiIndexOwned::List(resource_path([0, 1]).to_vec());
    let written = write_array(channels.clone(), |i| {
        let millivolts = 5_000 * (i as u16 + 1);
        device
            .channel(i)
            .write_voltage_limit(Voltage::bounded(millivolts))
    })
    .await?;
    writeln!(out, "written: {written:?}")?;
    // --8<-- [end:write_array]

    // --8<-- [start:read_array]
    let limits = read_array(channels, |i| device.channel(i).read_voltage_limit()).await?;
    for (channel, limit) in limits.iter().enumerate() {
        writeln!(
            out,
            "channel {channel}: limit {}",
            limit.as_ref().expect("a channel answers")
        )?;
    }
    // --8<-- [end:read_array]

    // --8<-- [start:tuple]
    let channel = device.channel(0);
    let (voltage, current, on) = (
        channel.read_voltage_limit(),
        channel.read_current_limit(),
        channel.read_output_on(),
    )
        .multi_read()
        .await?;
    writeln!(
        out,
        "channel 0: {} {} output on: {}",
        voltage.map_err(|e| anyhow!("{e:?}"))?,
        current.map_err(|e| anyhow!("{e:?}"))?,
        on.map_err(|e| anyhow!("{e:?}"))?
    )?;
    // --8<-- [end:tuple]
    Ok(())
}
