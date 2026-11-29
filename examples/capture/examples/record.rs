//! Records a burst of 300 samples into the analyzer's reliable stream, and acknowledges each block once it is
//! safe.
//!
//! `cargo run -p capture --example capture_record` against `capture_sim` on this PC, or `-- ws://ADDRESS:8082/ww`
//! against another.

use std::io::{self, Write};

use anyhow::{Result, bail};
use capture::Analyzer;
use capture_api::StreamConfig;
use wire_weaver_client::{AckMode, StreamEvent};
use ww_si::{Fixed, Index, Prefix};

#[tokio::main]
async fn main() -> Result<()> {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "ws://127.0.0.1:8082/ww".to_owned());
    let device = Analyzer::config(|c| c.websocket_url(url.clone()).no_ww_usb())
        .connect()
        .await?;
    run(&device, &mut io::stdout()).await?;
    device.cmd().disconnect().asynch().await?;
    Ok(())
}

/// Records 300 samples at 10 MHz asked for; one line per block, then the cursor and the counts.
pub async fn run(device: &Analyzer, out: &mut impl Write) -> Result<()> {
    // --8<-- [start:open]
    let config = StreamConfig {
        rate: Fixed::try_new(10_000_000)?,
        trigger: Index::try_new(0)?,
    };
    // the call answers with what the device records at, and the stream's handle
    let (actual, mut samples) = device
        .samples(config)
        .ack_mode(AckMode::Explicit)
        .call()
        .await??;
    writeln!(out, "rate: {} Hz", actual.rate.get())?;
    device.record(Fixed::try_new(300)?).call().await?;
    // --8<-- [end:open]

    // --8<-- [start:receive]
    let mut received = 0;
    let mut t_first = None;
    while received < 300 {
        match samples.recv_event().await? {
            StreamEvent::Item {
                pos,
                units,
                t,
                run,
                value,
                ..
            } => {
                let t_us = t.map_or(0.0, |t| t.to_f64_in(Prefix::Micro));
                let t_first = *t_first.get_or_insert(t_us);
                writeln!(
                    out,
                    "block at {pos}: {units} samples, +{} us, {run:?}, first byte {}",
                    t_us - t_first,
                    value.0[0]
                )?;
                received += units;
                // written somewhere safe: the device may free the block now
                samples.ack(pos + units);
            }
            other => bail!("not an item: {other:?}"),
        }
    }
    // --8<-- [end:receive]

    // --8<-- [start:stats]
    let cursor = samples.cursor().expect("a cursor after an item");
    let stats = samples.stats();
    writeln!(
        out,
        "cursor: session {}, position {}",
        cursor.session.0, cursor.pos.0
    )?;
    writeln!(
        out,
        "received: {}, lost: {}",
        stats.received, stats.lost_device
    )?;
    // --8<-- [end:stats]
    samples.close().await?;
    Ok(())
}
