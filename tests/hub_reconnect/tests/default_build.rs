//! A program built with `wire_weaver_client`'s default features reaches a device that another program's hub holds
//! (CLT-39). The program is `tests/default_client`, built alone by `just test-default-client`: in a workspace build
//! other crates turn the `hub` feature on for it.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use wire_weaver_client::hub::{self, HubClient};

const HUB_DEV: &str = env!("CARGO_BIN_EXE_hub_dev");

/// `default_client` beside `hub_dev`, where Cargo puts every program of the workspace.
fn default_client() -> PathBuf {
    let exe = format!("default_client{}", std::env::consts::EXE_SUFFIX);
    let path = Path::new(HUB_DEV).with_file_name(exe);
    assert!(
        path.exists(),
        "no {}: run `just test-default-client`",
        path.display()
    );
    path
}

/// Runs the program on the device at `socket`, with `WW_HUB=mode`.
async fn run(socket: &Path, mode: &'static str) -> Output {
    let socket = socket.to_owned();
    tokio::task::spawn_blocking(move || {
        Command::new(default_client())
            .arg(socket)
            .env(hub::MODE_ENV, mode)
            .output()
            .expect("start default_client")
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs default_client built alone: just test-default-client"]
async fn a_default_build_reaches_a_device_the_hub_holds() {
    let Some(dir) = hub_reconnect::in_child_with_env(
        "a_default_build_reaches_a_device_the_hub_holds",
        "ww-default-build",
        &[
            (hub::EXE_ENV, HUB_DEV),
            // a hub a failed test leaves behind goes soon
            (ww_hub::IDLE_EXIT_ENV, "5"),
        ],
    ) else {
        return;
    };
    let socket = dir.join("dev.sock");
    let (_device, seen) = hub_reconnect::start_device_usb_sim(&socket);
    hub::take(&format!("usbsim:{}", socket.display()))
        .await
        .expect("the hub opens the device and keeps it");

    // directly the device is busy: the hub holds its interface
    let direct = run(&socket, "off").await;
    let error = String::from_utf8_lossy(&direct.stderr).into_owned();
    assert!(!direct.status.success(), "the hub doesn't hold the device");
    assert!(error.contains("hub"), "the error names the holder: {error}");

    let routed = run(&socket, "auto").await;
    let error = String::from_utf8_lossy(&routed.stderr).into_owned();
    assert!(routed.status.success(), "{error}");
    assert_eq!(String::from_utf8_lossy(&routed.stdout).trim(), "42");
    assert_eq!(seen.lock().unwrap().adds, [(20, 22)]);

    HubClient::config(|c| c.hub_api().hub_reconnect(None))
        .connect()
        .await
        .expect("the hub still runs")
        .shutdown()
        .call()
        .await
        .expect("the hub exits");
}
