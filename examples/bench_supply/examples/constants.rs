//! Reads the bench supply's constants: the serial number and what each channel's hardware takes.
//!
//! `cargo run -p bench_supply --example bench_supply_constants` against `bench_supply_sim` on this PC, or
//! `-- ws://ADDRESS:8081/ww` against another.

use std::io::{self, Write};

use anyhow::Result;
use bench_supply::BenchSupply;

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

/// Prints the serial number and each channel's rating.
pub async fn run(device: &BenchSupply, out: &mut impl Write) -> Result<()> {
    // --8<-- [start:read]
    let serial = device.read_SERIAL().read().await?;
    writeln!(out, "serial {serial}")?;
    for index in 0..2 {
        let rating = device.channel(index).read_RATING().read().await?;
        writeln!(
            out,
            "channel {index}: up to {} {}",
            rating.voltage, rating.current
        )?;
    }
    // --8<-- [end:read]
    Ok(())
}
