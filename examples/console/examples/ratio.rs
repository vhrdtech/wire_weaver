//! What compression saves on the console's `output` stream: the shell prints its boot log and frames of `top`, the
//! host reads them compressed and raw, and prints how many bytes each took on the link.
//!
//! `cargo run -p console --example console_ratio`

use std::io::{self, Write};
use std::mem::MaybeUninit;

use anyhow::{Result, ensure};
use console::{Console, Device, OutputStream};
use console_api::{ChunkLen, Command, Frames};
use static_cell::StaticCell;
use tokio::sync::oneshot;
use wire_weaver_client::{StreamEvent, StreamStats};

/// Where the device serves, in this process.
const PATH: &str = "console/ratio";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tokio::task::LocalSet::new()
        .run_until(run(PATH, &mut io::stdout()))
        .await
}

// --8<-- [start:boot]
/// The `output` stream's state: in a `static`, set up in place by [console::output_stream].
static OUTPUT: StaticCell<OutputStream> = StaticCell::new();

/// Starts the console; it serves until the sender fires.
fn boot(path: &str) -> oneshot::Sender<()> {
    let slot: &'static mut MaybeUninit<OutputStream> = OUTPUT.uninit();
    let device = Device::new(console::output_stream(slot));
    // --8<-- [end:boot]
    let (tx, rx) = wire_weaver_client::in_process::device(path, console::MAX_MESSAGE_LEN);
    let (stop_tx, stop_rx) = oneshot::channel();
    tokio::task::spawn_local(console::serve(device, tx, rx, async {
        _ = stop_rx.await;
    }));
    stop_tx
}

/// Runs each command with each chunk size, compressed and raw, one line per run.
pub async fn run(path: &str, out: &mut impl Write) -> Result<()> {
    let stop = boot(path);
    let console = Console::config(|c| c.in_process_path(path.to_owned()).no_ww_usb())
        .connect()
        .await?;
    let top = Command::Top {
        frames: Frames::bounded(20),
    };
    writeln!(
        out,
        "{:<14} {:>5}  {:>10}  {:>8}  {:>11}  {:>5}",
        "command", "chunk", "open", "items", "on the link", "ratio"
    )?;
    for (name, command) in [("dmesg", Command::Dmesg), ("top, 20 frames", top)] {
        for chunk in [512, 64] {
            console
                .write_chunk(ChunkLen::bounded(chunk))
                .write()
                .await?;
            for compressed in [true, false] {
                let (stats, text) = read_output(&console, command, compressed).await?;
                let expected = match command {
                    Command::Dmesg => console::dmesg(),
                    _ => console::top(20),
                };
                ensure!(text == expected.as_bytes(), "the host got the shell's text");
                // a compressed open counts what it decoded; a raw one only what it received
                let (open, link, items) = if compressed {
                    ("compressed", stats.codec_bytes_in, stats.codec_bytes_out)
                } else {
                    ("raw", stats.received, stats.received)
                };
                writeln!(
                    out,
                    "{name:<14} {:>5}  {open:>10}  {items:>8}  {link:>11}  {:>4.1}x",
                    format!("{chunk} B"),
                    items as f64 / link as f64
                )?;
            }
        }
    }
    console.disconnect().asynch().await?;
    _ = stop.send(());
    Ok(())
}

// --8<-- [start:read]
/// Opens `output`, compressed or raw, runs `command` and reads all it prints. Returns what the stream's statistics
/// say, and the text.
async fn read_output(
    console: &Console,
    command: Command,
    compressed: bool,
) -> Result<(StreamStats, Vec<u8>)> {
    let mut output = console.output().compression(compressed).call().await?;
    let printed = console.run(command).call().await?;
    let mut text = Vec::new();
    while text.len() < printed.get() as usize {
        match output.recv_event().await? {
            StreamEvent::Item { value, .. } => text.extend_from_slice(&value),
            ev => anyhow::bail!("only items, no gap: {ev:?}"),
        }
    }
    let stats = output.stats();
    output.close().await?;
    Ok((stats, text))
}
// --8<-- [end:read]
