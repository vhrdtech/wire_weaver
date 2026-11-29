//! The home hub as a process of its own: serves `media_hub_api` on a local socket until Ctrl-C.
//!
//! `cargo run -p media_box --example media_hub`, or `-- PATH` for another socket than the default one.

use std::path::PathBuf;

use anyhow::Result;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let socket = match std::env::args().nth(1) {
        Some(path) => PathBuf::from(path),
        None => media_box::default_hub_socket()?,
    };
    println!("hub at {}", socket.display());
    media_box::hub::serve(&socket, async {
        _ = tokio::signal::ctrl_c().await;
    })
    .await
}
