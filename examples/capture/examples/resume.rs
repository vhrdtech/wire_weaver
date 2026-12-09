//! Closes a recording after its first block and resumes it from the saved cursor: the blocks the device kept in
//! its store meanwhile arrive, the newest first.
//!
//! `cargo run -p capture --example capture_resume` against `capture_sim` on this PC, or `-- ws://ADDRESS:8082/ww`
//! against another.

use std::io::{self, Write};

use anyhow::{Result, bail};
use capture::Analyzer;
use capture_api::StreamConfig;
use wire_weaver_client::{AckMode, StreamEvent};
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

/// Records one block, closes the stream, records three more blocks and resumes; one line per event.
pub async fn run(device: &Analyzer, out: &mut impl Write) -> Result<()> {
    let config = StreamConfig {
        rate: Fixed::try_new(1_000_000)?,
        trigger: Index::try_new(0)?,
    };
    // --8<-- [start:close]
    let (_, mut samples) = device
        .samples(config)
        .ack_mode(AckMode::Explicit)
        .call()
        .await??;
    device.record(Fixed::try_new(64)?).call().await?;
    if let StreamEvent::Item { pos, units, .. } = samples.recv_event().await? {
        samples.ack(pos + units);
    }
    // saved with the data, e.g. in the recording's file
    let saved = samples.cursor().expect("a cursor after an item");
    writeln!(
        out,
        "saved: session {}, position {}",
        saved.session.0, saved.pos.0
    )?;
    samples.close().await?;
    // --8<-- [end:close]

    // --8<-- [start:resume]
    // nobody listens now: the device keeps these blocks in its store
    device.record(Fixed::try_new(192)?).call().await?;
    let mut samples = device.samples_resume(saved).call().await?;
    let mut received = 0;
    let mut caught_up = false;
    // until all 192 samples are in, and the backfill has caught up with the live run
    while received < 192 || !caught_up {
        match samples.recv_event().await? {
            StreamEvent::Resumed { cursor, session } => writeln!(
                out,
                "resumed at {} in session {}",
                cursor.pos.0, session.session
            )?,
            StreamEvent::Item {
                pos, units, run, ..
            } => {
                writeln!(out, "block at {pos}: {units} samples, {run:?}")?;
                received += units;
                samples.ack(pos + units);
            }
            StreamEvent::BackfillDone => {
                writeln!(out, "backfill done")?;
                caught_up = true;
            }
            other => bail!("unexpected: {other:?}"),
        }
    }
    // --8<-- [end:resume]
    samples.close().await?;
    Ok(())
}
