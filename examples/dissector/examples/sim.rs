//! The dissector simulated on this PC, served over WebSocket, with the capture it holds. Ctrl-C stops it.
//!
//! `cargo run -p dissector --example dissector_sim`, then in a second terminal
//! `cargo run -p dissector --example dissector_flows`.

use anyhow::Result;
use clap::Parser;
use futures_util::Stream;
use tokio::net::{TcpListener, TcpStream};
use tokio_util::compat::{Compat, TokioAsyncReadCompatExt};

#[derive(Parser)]
struct Args {
    /// TCP port of the WebSocket server; 0 takes a free one, which the first line names
    #[arg(long, default_value_t = 8081)]
    port: u16,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let listener = TcpListener::bind(("127.0.0.1", args.port)).await?;
        println!(
            "dissector at ws://{}{}",
            listener.local_addr()?,
            dissector::WS_PATH
        );
        let stop = async {
            _ = tokio::signal::ctrl_c().await;
        };
        dissector::simulated(incoming(listener), stop).await;
        println!("stopped");
        Ok(())
    })
}

/// The clients of `listener`, one at a time as `IoSocket` takes them, with Nagle off.
fn incoming(listener: TcpListener) -> impl Stream<Item = Compat<TcpStream>> + Unpin {
    Box::pin(futures_util::stream::unfold(
        listener,
        |listener| async move {
            loop {
                match listener.accept().await {
                    Ok((stream, peer)) => {
                        if let Err(e) = stream.set_nodelay(true) {
                            println!("{peer}: TCP_NODELAY: {e}");
                        }
                        println!("client {peer}");
                        return Some((stream.compat(), listener));
                    }
                    Err(e) => println!("accept: {e}"),
                }
            }
        },
    ))
}
