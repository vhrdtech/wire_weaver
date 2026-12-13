//! A command line client as a user writes it: the default features of `wire_weaver_client` and no word about the hub.
//! `default_client <socket>` asks the simulated USB device on `<socket>` for 20 + 22 and prints the answer.

use anyhow::Context;
use wire_weaver_client::{ClientConfig, Commander, WwClient};

struct Client {
    cmd: Commander,
}

impl WwClient for Client {
    fn default_config() -> ClientConfig {
        ClientConfig::default()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        hub_reconnect_api :: HubReconnect for super::Client,
        client = "std_client",
    );
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let socket = std::env::args()
        .nth(1)
        .context("usage: default_client <socket>")?;
    let client = Client::config(|c| c.usb_sim_path(socket.clone()))
        .connect()
        .await?;
    println!("{}", client.add(20, 22).call().await?);
    client.cmd.disconnect().asynch().await?;
    Ok(())
}
