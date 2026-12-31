//! `ww` reaches a device the hub holds under each key `ww list` shows: `ipc:` and `usbsim:` here.

use clap::Args;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

use wire_weaver_client::hub::{self, HubClient};
use ww_hub::{Bound, HubConfig};

const HUB_DEV: &str = env!("CARGO_BIN_EXE_hub_dev");
const WW: &str = env!("CARGO_BIN_EXE_ww_keys");

async fn ww(args: &[&str]) -> Output {
    ww_logging(args, None).await
}

async fn ww_logging(args: &[&str], rust_log: Option<&'static str>) -> Output {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    tokio::task::spawn_blocking(move || {
        let mut command = Command::new(WW);
        match rust_log {
            Some(filter) => command.env("RUST_LOG", filter),
            None => command.env_remove("RUST_LOG"),
        };
        command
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

    // a plugin's exclusive claim names the device by its key, not a USB device of this PC
    let matches = wire_weaver_cli::device::DeviceArgs::augment_args(clap::Command::new("t"))
        .try_get_matches_from(["t", "--no-config", "-s", &ipc])
        .unwrap();
    let selection = wire_weaver_cli::device::Selection::resolve(&matches, false).unwrap();
    let claim = wire_weaver_cli::plugin::take_exclusive(&selection, &Default::default(), "test")
        .await
        .unwrap();
    assert!(claim.is_some(), "no claim on {ipc}");
    drop(claim);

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

/// A hub older than `ww` is running: a command that only looks says so and leaves it, `ww hub replace` replaces it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ww_replaces_an_older_hub_only_when_told() {
    let Some(dir) = hub_reconnect::in_child_with_env(
        "ww_replaces_an_older_hub_only_when_told",
        "ww-replace",
        &[(ww_hub::IDLE_EXIT_ENV, "5")],
    ) else {
        return;
    };
    let older = older_hub(&dir).await;
    for command in [&["hub", "status"][..], &["list"], &["hub", "holds"]] {
        let out = ww(command).await;
        let (_, err) = text(&out);
        assert!(out.status.success(), "{command:?}: {err}");
        assert!(
            err.contains("0.0.1") && err.contains("ww hub replace"),
            "{command:?}: {err}"
        );
        assert!(!older.is_finished(), "{command:?} replaced the hub");
    }
    let replaced = ww(&["hub", "replace"]).await;
    let (out, err) = text(&replaced);
    assert!(replaced.status.success(), "{err}");
    let old = format!("0.0.1 (pid {})", std::process::id());
    assert!(
        out.contains(&old) && out.contains(ww_hub::HUB_VERSION),
        "{out}"
    );
    assert_eq!(older.await.unwrap(), ww_hub::Exit::Handover);
    let (again, err) = text(&ww(&["hub", "replace"]).await);
    assert!(again.contains("nothing to replace"), "{again}{err}");
    let status = text(&ww(&["hub", "status"]).await);
    assert!(!status.1.contains("ww hub replace"), "{}", status.1);
    let stopped = text(&ww(&["hub", "stop"]).await).0;
    assert!(stopped.contains("hub stopped"), "{stopped}");
    // `ww hub stop` stops the older hub itself
    let older = older_hub(&dir).await;
    let stopped = ww(&["hub", "stop"]).await;
    assert!(stopped.status.success(), "{}", text(&stopped).1);
    assert_eq!(older.await.unwrap(), ww_hub::Exit::Shutdown);
}

/// Log lines go with `-v` and `RUST_LOG` only: a hub command prints its answer and what a person has to know.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ww_hub_commands_print_no_log_lines() {
    let Some(dir) = hub_reconnect::in_child_with_env(
        "ww_hub_commands_print_no_log_lines",
        "ww-quiet",
        &[(hub::EXE_ENV, HUB_DEV), (ww_hub::IDLE_EXIT_ENV, "5")],
    ) else {
        return;
    };
    let socket = dir.join("ipc.sock");
    let (_device, _seen) = hub_reconnect::start_device_ipc(&socket);
    let key = format!("ipc:{}", socket.display());
    let older = older_hub(&dir).await;

    // `replace` first, against an older hub; `stop` last
    let commands: &[&[&str]] = &[
        &["replace"],
        &["take", &key],
        &["status"],
        &["who"],
        &["keep", "1m"],
        &["armed"],
        &["armed", &key],
        &["holds"],
        &["holds", &key],
        &["disarm", &key, "1", "--yes"],
        &["end-hold", &key, "1", "--yes"],
        &["lend", &key, "--", "true"],
        &["stop"],
    ];
    // every command there is; `serve` runs the hub, whose log is its output
    let help = text(&ww(&["hub", "--help"]).await).0;
    let listed: Vec<&str> = help
        .lines()
        .skip_while(|line| !line.ends_with("Commands:"))
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.strip_prefix("  "))
        .filter(|line| !line.starts_with(' '))
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| !["serve", "help"].contains(name))
        .collect();
    assert!(!listed.is_empty(), "{help}");
    for name in listed {
        assert!(
            commands.iter().any(|c| c[0] == name),
            "`ww hub {name}` is not tested here"
        );
    }

    let mut logged = vec![];
    for command in commands {
        let out = ww(&[&["hub"], *command].concat()).await;
        let (out_text, err) = text(&out);
        // nothing is armed or held: these two have nothing to end
        let ends = ["disarm", "end-hold"].contains(&command[0]);
        assert_eq!(out.status.success(), !ends, "{command:?}: {out_text}{err}");
        let lines = out_text.lines().chain(err.lines());
        logged.extend(
            lines
                .filter(|l| is_log_line(l))
                .map(|l| format!("{command:?}: {l}")),
        );
    }
    assert!(logged.is_empty(), "{}", logged.join("\n"));
    assert_eq!(older.await.unwrap(), ww_hub::Exit::Handover);

    hub::take(&key).await.expect("a new hub opens the device");
    for (args, rust_log) in [
        (&["hub", "-v", "holds"][..], None),
        (&["hub", "holds", "--verbose"], None),
        (&["hub", "holds"], Some("info")),
    ] {
        let out = ww_logging(args, rust_log).await;
        let (out, err) = text(&out);
        assert!(
            out.lines().any(is_log_line),
            "{args:?} {rust_log:?}: {out}{err}"
        );
    }
    let stopped = ww(&["hub", "stop"]).await;
    assert!(stopped.status.success(), "{}", text(&stopped).1);
}

/// A line of the log, as the subscriber writes one (colours between the words or not).
fn is_log_line(line: &str) -> bool {
    ["TRACE", "DEBUG", "INFO", "WARN", "ERROR"]
        .iter()
        .any(|level| line.contains(level))
}

async fn older_hub(dir: &Path) -> tokio::task::JoinHandle<ww_hub::Exit> {
    let bound = Bound::bind(HubConfig {
        runtime_dir: ww_local_socket::runtime_dir().unwrap_or_else(|_| dir.to_path_buf()),
        idle_exit: Duration::from_secs(60),
        linger: Duration::from_secs(30),
        version: "0.0.1".into(),
        sync: false,
        sync_linger: None,
        sync_options: Default::default(),
        adopt_attach: Duration::from_secs(5),
        state_dir: None,
        resolver: tests_common::resolver(),
        captures: None,
        saves_exit_wait: ww_hub::SAVES_EXIT_WAIT,
    })
    .expect("bind")
    .expect("no other hub runs");
    tokio::spawn(bound.run())
}
