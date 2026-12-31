//! `WW_HUB=off` keeps a command that changes a device away from the hub (CLT-39, SRV-32): the claim, the exclusive
//! and the lend helpers answer `None` and never talk to it, so a hub of another version in reach fails nothing.
//! `ww hub lend` names the hub itself and still lends. Each test runs in a child process with a runtime directory and
//! an environment of its own, never the PC's hub.

use std::fs::File;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use clap::Args;
use futures_util::io::{AsyncReadExt, AsyncWriteExt};
use wire_weaver_client::hub::{self, Exclusive, HubClient, Lend};
use ww_byte_stream::{Answer, Preamble, Status};
use ww_hub::{Bound, HubConfig};

const WW: &str = env!("CARGO_BIN_EXE_ww_keys");
const HUB_DEV: &str = env!("CARGO_BIN_EXE_hub_dev");

/// Holds the hub's lock and refuses every connection as a hub that doesn't serve this program's versions.
fn older_hub_refusing(dir: &Path) -> File {
    let lock = File::create(dir.join(ww_local_socket::files::HUB_LOCK)).unwrap();
    lock.try_lock().unwrap();
    let socket = dir.join(ww_local_socket::files::HUB_SOCKET);
    let listener = ww_local_socket::listen(&socket, true).unwrap();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (mut rx, mut tx) = stream.split();
            if Preamble::read(&mut rx).await.is_err() {
                continue;
            }
            tx.write_all(&Answer::new(Status::Versions, "0.0.1").encode())
                .await
                .unwrap();
            let _ = rx.read(&mut [0; 1]).await;
        }
    });
    lock
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hub_off_leaves_a_hub_of_another_version_alone() {
    let Some(dir) = hub_reconnect::in_child_with_env(
        "hub_off_leaves_a_hub_of_another_version_alone",
        "ww-hub-off",
        &[(hub::MODE_ENV, "off")],
    ) else {
        return;
    };
    let _lock = older_hub_refusing(&ww_local_socket::runtime_dir().unwrap());
    assert!(hub::hub_running());
    let key = format!("ipc:{}", dir.join("dev.sock").display());

    let matches = wire_weaver_cli::device::DeviceArgs::augment_args(clap::Command::new("t"))
        .try_get_matches_from(["t", "--no-config", "-s", &key])
        .unwrap();
    let selection = wire_weaver_cli::device::Selection::resolve(&matches, false).unwrap();
    let meta = Default::default();
    let claim = wire_weaver_cli::plugin::take_exclusive(&selection, &meta, "test")
        .await
        .expect("take_exclusive asked the hub");
    assert!(claim.is_none());
    let exclusive = Exclusive::take(&key, &meta, "test")
        .await
        .expect("Exclusive::take asked the hub");
    assert!(exclusive.is_none());
    let lend = Lend::take(&key, "test")
        .await
        .expect("Lend::take asked the hub");
    assert!(lend.is_none());
}

/// `ww hub lend` is a command to the hub: `WW_HUB=off`, which is about how a program reaches a device, doesn't turn
/// it into running the program with the hub still holding the device.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ww_hub_lend_lends_with_hub_off() {
    let Some(dir) = hub_reconnect::in_child_with_env(
        "ww_hub_lend_lends_with_hub_off",
        "ww-hub-off-lend",
        &[(hub::EXE_ENV, HUB_DEV), (ww_hub::IDLE_EXIT_ENV, "5")],
    ) else {
        return;
    };
    let socket = dir.join("dev.sock");
    let (_device, _seen) = hub_reconnect::start_device_ipc(&socket);
    let key = format!("ipc:{}", socket.display());
    let bound = Bound::bind(HubConfig {
        runtime_dir: ww_local_socket::runtime_dir().unwrap(),
        idle_exit: Duration::from_secs(60),
        linger: Duration::from_secs(30),
        version: ww_hub::HUB_VERSION.into(),
        sync: false,
        sync_linger: None,
        sync_options: Default::default(),
        adopt_attach: Duration::from_secs(5),
        state_dir: None,
        resolver: tests_common::resolver(),
        captures: None,
        saves_exit_wait: ww_hub::SAVES_EXIT_WAIT,
    })
    .unwrap()
    .unwrap();
    let running = tokio::spawn(bound.run());
    hub::take(&key).await.expect("the hub opens the device");

    let lend_key = key.clone();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(WW)
            .args(["hub", "lend", &lend_key, "--", "true"])
            .env(hub::MODE_ENV, "off")
            .env("WW_NO_CONFIG", "true")
            .output()
            .expect("start ww")
    })
    .await
    .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("lent to") && err.contains("returned"), "{err}");

    HubClient::config(|c| c.hub_api().hub_reconnect(None))
        .connect()
        .await
        .expect("the hub runs")
        .shutdown()
        .call()
        .await
        .expect("the hub exits");
    running.await.unwrap();
}
