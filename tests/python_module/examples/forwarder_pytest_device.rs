//! `forwarder_pytest_device PATH`: serves the media box on the local socket at PATH until it is killed, and says
//! `listening` once a program can connect. Its `hub` slot forwards to another server, on a socket beside PATH.
//!
//! Each line on its stdin changes that server, answered `done` once it is started or gone. The box notices by itself,
//! a moment later:
//!
//! - `serve hub`: the home hub;
//! - `serve box`: another media box, an API the slot didn't have before;
//! - `stop`: nothing.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use media_box::MESSAGE_LEN_MAX;
use media_box::tv::BoxConfig;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_server::byte_stream::{PreambleFraming, listen};
use wire_weaver_server::local_socket::LocalSocketIncoming;

/// Serves a box with `config` on the local socket at `path`, listening once this returns.
fn serve_box(
    path: &Path,
    config: BoxConfig,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<JoinHandle<Result<()>>> {
    let listener = listen(
        LocalSocketIncoming::new(ww_local_socket::listen(path, true)?),
        PreambleFraming::new("media_box 0.1.0", MESSAGE_LEN_MAX),
        TokioClock::new(),
    );
    Ok(tokio::spawn(media_box::tv::serve(
        config, listener, shutdown,
    )))
}

/// The server behind the slot, until stopped.
struct Behind {
    stop: oneshot::Sender<()>,
    served: JoinHandle<Result<()>>,
}

impl Behind {
    fn start(what: &str, socket: PathBuf) -> Result<Self> {
        let (stop, stopped) = oneshot::channel();
        let shutdown = async {
            // an error: this program ends
            _ = stopped.await;
        };
        let served = match what {
            "hub" => tokio::spawn(async move { media_box::hub::serve(&socket, shutdown).await }),
            "box" => serve_box(&socket, BoxConfig::default(), shutdown)?,
            other => bail!("no server {other:?}"),
        };
        Ok(Behind { stop, served })
    }

    async fn stop(self) -> Result<()> {
        // an error: it ended by itself, which `served` tells
        _ = self.stop.send(());
        self.served.await?
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let path = std::env::args_os().nth(1);
    let path = PathBuf::from(path.context("usage: forwarder_pytest_device PATH")?);
    let socket = path.with_extension("hub.sock");
    let config = BoxConfig {
        hub: Some(socket.clone()),
        apps: vec![],
    };
    let _served = serve_box(&path, config, std::future::pending())?;
    println!("listening");
    let mut behind: Option<Behind> = None;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        if let Some(server) = behind.take() {
            server.stop().await?;
        }
        behind = match line.strip_prefix("serve ") {
            Some(what) => Some(Behind::start(what, socket.clone())?),
            None if line == "stop" => None,
            None => bail!("no command {line:?}"),
        };
        println!("done");
    }
    Ok(())
}
