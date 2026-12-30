//! Keeps an output of the bench supply on for as long as this program runs: it arms the channel, so the device
//! switches the output off by itself when the program is gone. Kill it to see that.
//!
//! `cargo run -p bench_supply --example bench_supply_arm` against `bench_supply_sim` on this PC, or
//! `-- ws://ADDRESS:8081/ww` against another. Ctrl-C disarms the channel.

use std::io::Write;

use anyhow::Result;
use bench_supply::BenchSupply;
use bench_supply_api::{Current, Voltage};
use wire_weaver_client::Armed;
use ww_arming::End;

#[tokio::main]
async fn main() -> Result<()> {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "ws://127.0.0.1:8081/ww".to_owned());
    let device = BenchSupply::config(|c| c.websocket_url(url.clone()).no_ww_usb())
        .connect()
        .await?;
    let armed = switch_on(&device).await?;
    println!("output on, Ctrl-C disarms the channel");
    tokio::signal::ctrl_c().await?;
    // --8<-- [start:disarm]
    armed.disarm(End::Closed).send().await?;
    // --8<-- [end:disarm]
    device.disconnect().asynch().await?;
    Ok(())
}

/// Prints what channel 0 measures `rounds` times. Its own loop pings, so a loop that hangs loses the channel too.
pub async fn soak(device: &BenchSupply, rounds: usize, out: &mut impl Write) -> Result<()> {
    let channel = device.channel(0);
    // --8<-- [start:loop]
    let armed = channel.arm("soak test").send().await?;
    turn_on(device).await?;
    for _ in 0..rounds {
        let measured = channel.read_measured().read().await?;
        writeln!(out, "{}", measured.voltage)?;
        armed.alive().await?;
        tokio::time::sleep(armed.ping_every()).await;
    }
    armed.disarm(End::Closed).send().await?;
    // --8<-- [end:loop]
    Ok(())
}

/// Arms channel 0 and turns its output on at 5 V. The client library pings.
pub async fn switch_on(device: &BenchSupply) -> Result<Armed> {
    // --8<-- [start:auto_ping]
    let armed = device
        .channel(0)
        .arm("soak test")
        .auto_ping()
        .send()
        .await?;
    turn_on(device).await?;
    // --8<-- [end:auto_ping]
    Ok(armed)
}

/// Sets channel 0 to 5 V and 1 A, and turns its output on. Call it once the channel is armed.
async fn turn_on(device: &BenchSupply) -> Result<()> {
    let channel = device.channel(0);
    channel
        .write_voltage_limit(Voltage::bounded(5_000))
        .write()
        .await?;
    channel
        .write_current_limit(Current::bounded(1_000))
        .write()
        .await?;
    channel.set_output(true).call().await?;
    Ok(())
}
