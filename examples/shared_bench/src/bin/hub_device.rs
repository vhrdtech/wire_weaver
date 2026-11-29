//! The shared bench for the Python scripts' tests (`examples/shared_bench_py`): the ww hub, the simulated fixture
//! on a local socket in the hub's runtime dir, and a bit rate sweep that holds a claim on bus 0, in one process.
//!
//! Run by a pytest fixture with `WW_RUNTIME_DIR` set to a private temp dir, killed at teardown. Prints
//! `ready` once the sweep holds its claim; every script connects with `connect(hub_device=KEY)`, the key being
//! `ipc:` and the socket's path ([shared_bench::device_key]).

use std::time::Duration;

use anyhow::{Context as _, Result};
use shared_bench::SharedBench;
use wire_weaver_client::ClientMeta;
use ww_hub::client::HubClient;

fn main() -> Result<()> {
    let config = ww_hub::HubConfig::from_env().context("hub config from the environment")?;
    let socket = config.runtime_dir.join(shared_bench::SOCKET_NAME);
    let hub_socket = config
        .runtime_dir
        .join(ww_local_socket::files::HUB_SOCKET)
        .display()
        .to_string();
    let key = shared_bench::device_key(&socket);

    let device = std::thread::spawn(move || -> Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let listener = ww_local_socket::listen(&socket, true)?;
            shared_bench::simulated(listener, std::future::pending()).await;
            Ok(())
        })
    });
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        if let Err(e) = rt.block_on(hold_bus0(hub_socket, key)) {
            eprintln!("shared_bench_hub_device: the sweep: {e:#}");
            std::process::exit(1);
        }
    });

    let exit = ww_hub::run_blocking_with(config)?;
    eprintln!("shared_bench_hub_device: hub exited: {exit:?}");
    drop(device);
    Ok(())
}

/// The sweep: claims bus 0 through the hub at `hub_socket` once it answers, says `ready`, and holds the claim.
async fn hold_bus0(hub_socket: String, key: String) -> Result<()> {
    let meta = ClientMeta::new().program("sweep");
    let mut tries = 0;
    let hub = loop {
        match HubClient::config(|c| c.hub_api_at(hub_socket.clone()).client_meta(meta.clone()))
            .connect()
            .await
        {
            Ok(hub) => break hub,
            Err(e) if tries < 100 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(50)).await;
                let _ = e;
            }
            Err(e) => return Err(e),
        }
    };
    let bench = SharedBench::config(|c| {
        c.hub_device_at(hub_socket.clone(), key.clone())
            .client_meta(meta.clone())
    })
    .connect()
    .await?;
    hub.claims()
        .claim(key, shared_bench::bus_path(0), "bitrate sweep".into(), None)
        .call()
        .await
        .map_err(|e| anyhow::anyhow!("claim: {e:?}"))?;
    println!("ready");
    std::future::pending::<()>().await;
    drop(bench);
    Ok(())
}
