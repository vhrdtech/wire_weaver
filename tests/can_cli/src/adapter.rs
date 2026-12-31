//! The board whose adapter the `loop` interface is: the bus holds a connection to it while it is open, as a `ww_can`
//! board's does. The board is the device of `hub_reconnect`, which has a USB side of its own.

use std::io;
use std::path::PathBuf;

use hub_reconnect::client::Client;
use tokio::sync::{broadcast, watch};
use wire_weaver_client::ConnectionEvent;
use wire_weaver_client::can::CanNodeId;

/// Names the adapter of a `loop` bus: [ADAPTER_BOARD], or `can:<bus>:<node>` for one that is a node of another bus;
/// unset, the interface is no device's.
pub const ADAPTER_ENV: &str = "WW_LOOP_ADAPTER";
/// Set for a program that stands for one started from a shell: it hands its adapter over to the ww hub when asked. A hub
/// is started from none.
pub const HANDOVER_ENV: &str = "WW_LOOP_HANDOVER";
/// The simulated USB board on [board_socket].
pub const ADAPTER_BOARD: &str = "board";
/// What a bus asks its adapter to `add` to [BUS_ARG] as it opens and as it closes: the board's record of both.
pub const BUS_OPENED: u32 = 1;
pub const BUS_CLOSED: u32 = 2;
pub const BUS_ARG: u32 = 0xb05;

/// Where the simulated USB board is served: `dev.sock` in the runtime dir the test gave.
pub fn board_socket() -> io::Result<PathBuf> {
    Ok(ww_local_socket::runtime_dir()?.join("dev.sock"))
}

/// A bus's connection to its adapter.
pub(crate) struct Adapter {
    client: Client,
    /// Why the board is gone, once it is
    gone: watch::Receiver<Option<String>>,
}

impl Adapter {
    /// Connects to the adapter [ADAPTER_ENV] names, as any program connects to a device.
    pub(crate) async fn from_env() -> anyhow::Result<Option<Adapter>> {
        let Ok(name) = std::env::var(ADAPTER_ENV) else {
            return Ok(None);
        };
        let node = name.strip_prefix("can:").and_then(|n| n.rsplit_once(':'));
        let socket = board_socket()?.display().to_string();
        let hands_over = std::env::var_os(HANDOVER_ENV).is_some();
        let config = |c: wire_weaver_client::ClientConfig| {
            let c = c.resolver(tests_common::resolver());
            c.allow_handover(hands_over)
        };
        let client = match node {
            Some((bus, node)) => {
                let node = CanNodeId::new(node.parse()?);
                let node = node.ok_or_else(|| anyhow::anyhow!("{name} names no node"))?;
                Client::config(|c| config(c).can(bus, node))
                    .connect()
                    .await?
            }
            None => {
                Client::config(|c| config(c).usb_sim_path(socket.clone()))
                    .connect()
                    .await?
            }
        };
        let (tell, gone) = watch::channel(None);
        tokio::spawn(watch_link(client.cmd.connection_events(), tell));
        let adapter = Adapter { client, gone };
        adapter.record(BUS_OPENED).await?;
        Ok(Some(adapter))
    }

    async fn record(&self, what: u32) -> io::Result<()> {
        let sum = self.client.add(what, BUS_ARG).call().await;
        sum.map(drop).map_err(io::Error::other)
    }

    /// Tells the board that its bus closes.
    pub(crate) async fn close(&self) -> io::Result<()> {
        self.record(BUS_CLOSED).await
    }

    /// Waits until the board is gone, and says why. Cancel-safe.
    pub(crate) async fn lost(&self) -> io::Error {
        let mut gone = self.gone.clone();
        let why = gone.wait_for(Option::is_some).await;
        let why = why.ok().and_then(|why| why.clone());
        io::Error::other(why.unwrap_or_else(|| "the connection ended".to_owned()))
    }
}

/// Tells why the link went, the first time it does.
async fn watch_link(
    mut events: broadcast::Receiver<ConnectionEvent>,
    tell: watch::Sender<Option<String>>,
) {
    loop {
        match events.recv().await {
            Ok(ConnectionEvent::Disconnected { reason, .. }) => {
                tell.send_replace(Some(reason.to_string()));
                return;
            }
            Err(broadcast::error::RecvError::Closed) => return,
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
        }
    }
}
