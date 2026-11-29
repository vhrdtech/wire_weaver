//! Reads the edges of the trigger input, a counted stream: the edges the device could not send arrive as a gap.
//!
//! `cargo run -p capture --example capture_edges` against `capture_sim` on this PC, or `-- ws://ADDRESS:8082/ww`
//! against another.

use std::io::{self, Write};

use anyhow::Result;
use capture::Analyzer;
use capture_api::StreamConfig;
use wire_weaver_client::StreamEvent;
use ww_si::{Fixed, Index};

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

/// Records 100 samples of an input that changes at every sample, then two more; one line per event.
pub async fn run(device: &Analyzer, out: &mut impl Write) -> Result<()> {
    // --8<-- [start:edges]
    let mut edges = device.edges().call().await?;
    let config = StreamConfig {
        rate: Fixed::try_new(1_000_000)?,
        trigger: Index::try_new(0)?,
    };
    let (_, _samples) = device.samples(config).call().await??;
    // input 0 is a counter's lowest bit: it changes at every one of the 100 samples
    device.record(Fixed::try_new(100)?).call().await?;
    for _ in 0..8 {
        print_event(out, edges.recv_event().await?)?;
    }
    // the device sends at most 8 edges per burst and counts the other 91; the next burst's event says so
    device.record(Fixed::try_new(2)?).call().await?;
    for _ in 0..2 {
        print_event(out, edges.recv_event().await?)?;
    }
    // --8<-- [end:edges]
    // --8<-- [start:stats]
    let stats = edges.stats();
    writeln!(
        out,
        "received: {}, lost on the device: {}",
        stats.received, stats.lost_device
    )?;
    // --8<-- [end:stats]
    Ok(())
}

// --8<-- [start:print]
fn print_event(out: &mut impl Write, event: StreamEvent<capture_api::Edge>) -> io::Result<()> {
    match event {
        StreamEvent::Item { pos, value, .. } => {
            let direction = if value.rising { "rising" } else { "falling" };
            writeln!(out, "edge {pos} at sample {}, {direction}", value.at.get())
        }
        StreamEvent::Gap {
            at, units, cause, ..
        } => writeln!(
            out,
            "gap: {units} edges lost at position {at}, cause {cause:?}"
        ),
        other => writeln!(out, "{other:?}"),
    }
}
// --8<-- [end:print]
