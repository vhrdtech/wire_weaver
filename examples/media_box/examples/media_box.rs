//! The media box: serves `media_box_api` on a WebSocket at `ws://127.0.0.1:8090/` until Ctrl-C, with the hub of
//! `media_hub` mounted at its `hub` slot and as the app `lights`.
//!
//! `cargo run -p media_box --example media_box`, or `-- PATH` for another hub socket than the default one.

use std::path::PathBuf;

use anyhow::Result;
use media_box::tv::BoxConfig;
use tokio::net::TcpListener;
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_server::byte_stream::{TcpIncoming, WsFraming, listen};

/// Where the box listens.
const ADDRESS: &str = "127.0.0.1:8090";

#[tokio::main]
async fn main() -> Result<()> {
    let hub = match std::env::args().nth(1) {
        Some(path) => PathBuf::from(path),
        None => media_box::default_hub_socket()?,
    };
    // --8<-- [start:config]
    let config = BoxConfig {
        hub: Some(hub.clone()),
        apps: vec![("lights".to_owned(), hub)],
    };
    // --8<-- [end:config]
    let listener = listen(
        TcpIncoming::new(TcpListener::bind(ADDRESS).await?),
        WsFraming::new(media_box::MESSAGE_LEN_MAX),
        TokioClock::new(),
    );
    println!("media box at ws://{ADDRESS}/");
    media_box::tv::serve(config, listener, async {
        _ = tokio::signal::ctrl_c().await;
    })
    .await
}
