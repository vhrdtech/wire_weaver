//! Calls with the arguments the bench supply's later methods take: both limits as one flattened struct, and a
//! trailing argument with a default.
//!
//! `cargo run -p bench_supply --example bench_supply_arguments` against `bench_supply_sim` on this PC, or
//! `-- ws://ADDRESS:8081/ww` against another.

use std::io::{self, Write};

use anyhow::Result;
use bench_supply::BenchSupply;
use bench_supply_api::{Current, Limits, Voltage};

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

/// Sets channel 0's limits, turns its output off, then clears the limits, printing them after each step.
pub async fn run(device: &BenchSupply, out: &mut impl Write) -> Result<()> {
    let channel = device.channel(0);

    // --8<-- [start:set_limits]
    let limits = Limits {
        voltage: Voltage::bounded(5_000),
        current: Current::bounded(1_000),
    };
    channel.set_limits(limits).call().await?;
    // --8<-- [end:set_limits]
    print_limits(device, out, "set_limits").await?;

    // --8<-- [start:reset]
    channel.reset(false).call().await?;
    print_limits(device, out, "reset(false)").await?;
    channel.reset(true).call().await?;
    print_limits(device, out, "reset(true)").await?;
    // --8<-- [end:reset]
    Ok(())
}

async fn print_limits(device: &BenchSupply, out: &mut impl Write, after: &str) -> Result<()> {
    let channel = device.channel(0);
    let voltage = channel.read_voltage_limit().read().await?;
    let current = channel.read_current_limit().read().await?;
    writeln!(out, "after {after}: {voltage} {current}")?;
    Ok(())
}
