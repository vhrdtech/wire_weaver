//! Keeps an output of the bench supply on for as long as this program runs: it holds the channel, so the device
//! switches the output off by itself when the program is gone. Kill it to see that.
//!
//! `cargo run -p bench_supply --example bench_supply_hold` against `bench_supply_sim` on this PC, or
//! `-- ws://ADDRESS:8081/ww` against another. Ctrl-C ends the hold in order.

use std::io::Write;
use std::time::Duration;

use anyhow::Result;
use bench_supply::BenchSupply;
use bench_supply_api::{Current, Voltage};
use wire_weaver_client::Hold;
use ww_client_server::hold::HoldEnd;

#[tokio::main]
async fn main() -> Result<()> {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "ws://127.0.0.1:8081/ww".to_owned());
    let device = BenchSupply::config(|c| c.websocket_url(url.clone()).no_ww_usb())
        .connect()
        .await?;
    let hold = switch_on(&device).await?;
    println!("output on, Ctrl-C ends the hold");
    tokio::signal::ctrl_c().await?;
    // --8<-- [start:end]
    hold.end(HoldEnd::Closed).send().await?;
    // --8<-- [end:end]
    device.disconnect().asynch().await?;
    Ok(())
}

/// Holds channel 0 and turns its output on at 5 V. The client library gives the signs of life.
pub async fn switch_on(device: &BenchSupply) -> Result<Hold> {
    // --8<-- [start:take]
    let channel = device.channel(0);
    let hold = channel.hold("soak test").auto_feed().take().await?;
    channel
        .write_voltage_limit(Voltage::bounded(5_000))
        .write()
        .await?;
    channel
        .write_current_limit(Current::bounded(1_000))
        .write()
        .await?;
    channel.set_output(true).call().await?;
    // --8<-- [end:take]
    Ok(hold)
}

/// Prints what channel 0 measures `rounds` times. Its own loop gives the signs of life, so a loop that hangs ends
/// the hold too.
pub async fn soak(device: &BenchSupply, rounds: usize, out: &mut impl Write) -> Result<()> {
    let channel = device.channel(0);
    // --8<-- [start:feed]
    let hold = channel.hold("soak test").take().await?;
    let pause = Duration::from_millis(hold.time().get().into()) / 3;
    for _ in 0..rounds {
        let measured = channel.read_measured().read().await?;
        writeln!(out, "{}", measured.voltage)?;
        hold.alive().await?;
        tokio::time::sleep(pause).await;
    }
    hold.end(HoldEnd::Closed).send().await?;
    // --8<-- [end:feed]
    Ok(())
}
