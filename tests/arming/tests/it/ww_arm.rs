//! `ww arm LEVEL -- PROGRAM` as processes of their own. The machine waits longer for a ping than any test runs, so no
//! time ends an arming here: only what `ww` tells it does.

use crate::live::{local, patient_machine};
use crate::machine::{MachineArms, async_impl};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tests_common::TestDevice;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use wire_weaver::lifecycle::Place;
use wire_weaver_client::cache_introspection;
use wire_weaver_client::snapshots::Resolver;
use ww_arming::{ArmState, EndRecord, Ended};

/// The laser, after the motor and the two axes with a place.
const LASER: Place = Place::new(3).expect("fewer places than a gate has bits");

/// Longer than anything here takes: only a test that hangs meets it.
const HANG: Duration = Duration::from_secs(10);

/// A machine on a WebSocket, and its table.
fn device() -> (TestDevice, &'static MachineArms, String) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let address = listener.local_addr().expect("bound");
    let machine = patient_machine();
    let arms = machine.arms_table();
    let device = tests_common::start_device_async_ws_tcp(
        listener,
        machine,
        arming_api::MACHINE_FULL_GID,
        arming_api::MACHINE_WIRE_VERSION,
        tests_common::api!(async_impl),
    );
    (device, arms, format!("ws://{address}/ww"))
}

/// `ww arm laser -- sh -c SCRIPT` on the device at `url`, with a home of its own and without a hub.
fn ww_arm(name: &str, url: &str, script: &str) -> Child {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ww_arm_{name}"));
    // the machine sends no introspection data: `ww` knows its API from before
    let known = Resolver::offline(&tests_common::test_workspace()).with_cache(&home);
    let hash = async_impl::api_hash().make_owned();
    cache_introspection(&known, &async_impl::WW_SELF_BYTES, &hash).expect("a cache of its own");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ww_arming"));
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("WW_") {
            command.env_remove(key);
        }
    }
    command
        .env("WW_HUB", "off")
        .env("WW_OFFLINE", "1")
        .env("WIRE_WEAVER_HOME", home)
        .args(["--no-config", "--websocket", url, "arm", "laser", "--"])
        .args(["sh", "-c", script])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command.spawn().expect("ww runs")
}

/// The first line the program under `ww` prints. It runs once the level is armed.
async fn first_line(ww: &mut Child) -> String {
    let mut line = String::new();
    let mut out = BufReader::new(ww.stdout.as_mut().expect("piped"));
    let read = tokio::time::timeout(HANG, out.read_line(&mut line)).await;
    read.expect("a line in time").expect("text");
    if line.is_empty() {
        let mut errors = String::new();
        let stderr = ww.stderr.as_mut().expect("piped");
        stderr.read_to_string(&mut errors).await.expect("text");
        panic!("the program never ran: {errors}");
    }
    line.trim().to_string()
}

async fn exit_code(ww: &mut Child) -> Option<i32> {
    let status = tokio::time::timeout(HANG, ww.wait()).await;
    status.expect("an end in time").expect("ww ran").code()
}

/// How the arming of the laser ended, once its safe values are written.
async fn end_of_the_laser(arms: &MachineArms) -> EndRecord {
    let ended = async {
        loop {
            match arms.state(LASER) {
                ArmState::Ended { end, .. } if end.done => return end,
                _ => tokio::time::sleep(Duration::from_millis(1)).await,
            }
        }
    };
    let ended = tokio::time::timeout(HANG, ended).await;
    ended.expect("safe in time")
}

#[tokio::test]
async fn a_killed_program_leaves_a_safe_level() {
    local(async {
        let (_device, arms, url) = device();
        let mut ww = ww_arm("killed", &url, "echo $$; exec sleep 1000");
        let program = first_line(&mut ww).await;
        let ArmState::Armed { by, .. } = arms.state(LASER) else {
            panic!("{:?} while the program runs", arms.state(LASER));
        };
        assert_eq!(by.as_str(), "sh");

        let killed = Command::new("kill").args(["-KILL", &program]).status();
        assert!(killed.await.expect("kill runs").success());
        assert_eq!(exit_code(&mut ww).await, Some(128 + 9));
        assert_eq!(end_of_the_laser(arms).await.why, Ended::Lost);
    })
    .await;
}

#[tokio::test]
async fn a_program_that_succeeds_closes_its_level() {
    local(async {
        let (_device, arms, url) = device();
        let mut ww = ww_arm("closed", &url, "echo runs");
        assert_eq!(first_line(&mut ww).await, "runs");
        assert_eq!(exit_code(&mut ww).await, Some(0));
        assert_eq!(end_of_the_laser(arms).await.why, Ended::Closed);
    })
    .await;
}
