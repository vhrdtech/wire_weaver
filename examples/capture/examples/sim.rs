//! The logic analyzer simulated on this PC, served over WebSocket. Ctrl-C stops it.
//!
//! `cargo run -p capture --example capture_sim`

use std::future::ready;

use anyhow::Result;
use clap::Parser;
use futures_util::StreamExt;
use wire_weaver_server::byte_stream::TcpIncoming;

#[derive(Parser)]
struct Args {
    /// TCP port of the WebSocket server; 0 takes a free one, which the first line names
    #[arg(long, default_value_t = 8082)]
    port: u16,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let incoming = TcpIncoming::bind(("127.0.0.1", args.port)).await?;
        println!(
            "logic analyzer at ws://{}{}",
            incoming.local_addr()?,
            capture::WS_PATH
        );
        let clients = incoming
            .take_while(|accepted| ready(accepted.is_ok()))
            .filter_map(|accepted| ready(accepted.ok().map(|(stream, _peer)| stream)));
        let stop = async {
            _ = tokio::signal::ctrl_c().await;
        };
        capture::simulated(clients, stop).await;
        println!("stopped");
        Ok(())
    })
}
