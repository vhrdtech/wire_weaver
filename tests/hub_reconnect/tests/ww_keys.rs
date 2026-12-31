//! `ww` reaches a device the hub holds under each key `ww list` shows: `ipc:` and `usbsim:` here.

use std::path::Path;
use std::process::{Command, Output};

use wire_weaver_client::hub::{self, HubClient};

const HUB_DEV: &str = env!("CARGO_BIN_EXE_hub_dev");
const WW: &str = env!("CARGO_BIN_EXE_ww_keys");

async fn ww(args: &[&str]) -> Output {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    tokio::task::spawn_blocking(move || {
        Command::new(WW)
            .args(args)
            .env_remove("WW_SERIAL")
            .env("WW_NO_CONFIG", "true")
            .output()
            .expect("start ww")
    })
    .await
    .unwrap()
}

fn text(out: &Output) -> (String, String) {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (text(&out.stdout), text(&out.stderr))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ww_takes_the_keys_the_hub_holds_devices_under() {
    let Some(dir) = hub_reconnect::in_child_with_env(
        "ww_takes_the_keys_the_hub_holds_devices_under",
        "ww-keys",
        &[(hub::EXE_ENV, HUB_DEV), (ww_hub::IDLE_EXIT_ENV, "5")],
    ) else {
        return;
    };
    let (ipc_socket, sim_socket) = (dir.join("ipc.sock"), dir.join("sim.sock"));
    let (_ipc, ipc_seen) = hub_reconnect::start_device_ipc(&ipc_socket);
    let (_sim, sim_seen) = hub_reconnect::start_device_usb_sim(&sim_socket);
    let key = |scheme: &str, socket: &Path| format!("{scheme}:{}", socket.display());
    let ipc = key("ipc", &ipc_socket);
    let sim = key("usbsim", &sim_socket);
    for key in [&ipc, &sim] {
        hub::take(key).await.expect("the hub opens the device");
    }

    let out = ww(&["list", "--plain"]).await;
    eprintln!("STATUS {} OUT {:?}", out.status, text(&out));
    let (listed, err) = text(&out);
    assert!(
        listed.contains(&ipc) && listed.contains(&sim),
        "{listed}{err}"
    );
    let only = text(&ww(&["list", "--plain", "-s", &sim]).await).0;
    assert!(only.contains(&sim) && !only.contains(&ipc), "{only}");

    for (key, seen) in [(&ipc, &ipc_seen), (&sim, &sim_seen)] {
        let called = ww(&["call", "-s", key, "add(20, 22)"]).await;
        let (out, err) = text(&called);
        assert!(called.status.success(), "{key}: {err}");
        assert_eq!(out.trim(), "42", "{key}");
        assert_eq!(seen.lock().unwrap().adds, [(20, 22)], "{key}");

        let shown = ww(&["lifecycle", "show", "-s", key]).await;
        assert!(shown.status.success(), "{key}: {}", text(&shown).1);
        // the device has no level to arm: the refusal shows that `ww` reached it and read its API
        for command in ["arm", "hold"] {
            let refused = ww(&[command, key, "add", "--", "true"]).await;
            let err = text(&refused).1;
            assert!(!refused.status.success(), "{command} {key}");
            assert!(!err.contains("No devices found"), "{command} {key}: {err}");
            assert!(err.contains("'add'"), "{command} {key}: {err}");
        }
        let tried = ww(&["lifecycle", "test", key, "add", "--yes"]).await;
        let err = text(&tried).1;
        assert!(!err.contains("No devices found"), "{key}: {err}");
    }

    let gone = key("ipc", &dir.join("nothing.sock"));
    let missing = ww(&["call", "-s", &gone, "add(1, 1)"]).await;
    let err = text(&missing).1;
    assert!(!missing.status.success() && err.contains(&gone), "{err}");

    HubClient::config(|c| c.hub_api().hub_reconnect(None))
        .connect()
        .await
        .expect("the hub runs")
        .shutdown()
        .call()
        .await
        .expect("the hub exits");
}
