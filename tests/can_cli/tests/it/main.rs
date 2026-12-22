//! The `ww` binary on a CAN bus it opens by name, end to end (TEST-48): each command reaches the board behind the
//! registered `loop` interface and closes the bus before the process ends, also when it is stopped.

use std::path::{Path, PathBuf};
use std::process::Command;

use can_cli::{BOARD_NODE, BOARD_UID, MARKS_ENV};

/// The board as `--can` names it.
fn node() -> String {
    format!("loop@1M:{BOARD_NODE}")
}

/// An empty directory of its own for the test `name`: its marks file and the WireWeaver home of its `ww` runs, so
/// what one test's `ww` learned of the board is not known in another.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("can_cli_{name}"));
    match std::fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => panic!("{}: {e}", dir.display()),
        _ => {}
    }
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    dir
}

fn marks(scratch: &Path) -> PathBuf {
    scratch.join("marks")
}

/// `ww_loop` with `args` in `scratch`: offline, no hub and none of the caller's selection.
fn ww(scratch: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ww_loop"));
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("WW_") {
            command.env_remove(key);
        }
    }
    command
        .env("WW_HUB", "off")
        .env("WW_OFFLINE", "1")
        .env("WIRE_WEAVER_HOME", scratch.join("home"))
        .env(MARKS_ENV, marks(scratch))
        .arg("--no-config")
        .args(args);
    command
}

/// Runs `ww_loop` with `args` in `scratch`: its stdout and the marks the bus left, which it clears.
fn run(scratch: &Path, args: &[&str]) -> (String, String) {
    let output = ww(scratch, args).output().expect("ww_loop runs");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "{args:?}: {}\n{stderr}",
        output.status
    );
    let marked = std::fs::read_to_string(marks(scratch)).expect("the bus was opened");
    std::fs::remove_file(marks(scratch)).expect("marks cleared");
    (String::from_utf8_lossy(&output.stdout).into_owned(), marked)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn info_names_the_api_and_closes_the_bus() {
    let (out, marks) = run(&scratch("info"), &["--can", &node(), "info"]);
    assert!(out.contains("chorus_node_api@0.1.0"), "{out}");
    assert_eq!(marks, "opened\nclosed\n");
}

#[test]
fn call_reaches_the_board_and_closes_the_bus() {
    let (out, marks) = run(&scratch("call"), &["--can", &node(), "call", "brake"]);
    assert_eq!(out.trim(), "false");
    assert_eq!(marks, "opened\nclosed\n");
}

#[test]
fn introspect_shows_the_tree_and_closes_the_bus() {
    let (out, marks) = run(&scratch("introspect"), &["--can", &node(), "introspect"]);
    assert!(out.contains("fn identify()"), "{out}");
    assert_eq!(marks, "opened\nclosed\n");
}

/// A roll call reads the node's serial (its unique id), firmware and API hash. The product shows as that hash until
/// the API is known, here from the board's own introspection data.
#[test]
fn list_names_the_node_by_roll_call() {
    let scratch = scratch("list");
    let list = ["list", "--can", "loop@1M", "--roll-call", "--plain"];
    let hash = chorus::joint_board::api_impl::api_hash();
    let hash = hex(hash.no_docs.hash.as_slice());

    // heard only: the start of the same hash
    let (out, _) = run(&scratch, &["list", "--can", "loop@1M", "--plain"]);
    let heard = format!("product=\"API {}..\"", &hash[..4]);
    assert!(out.contains(&heard), "{out}");

    let (out, marks) = run(&scratch, &list);
    let unknown = format!("product=\"unknown API {hash}\"");
    assert!(out.contains(&unknown), "{out}");
    assert!(
        out.contains(&format!("serial={}", hex(&BOARD_UID.0))),
        "{out}"
    );
    assert!(out.contains("firmware=1.2.3"), "{out}");
    assert_eq!(marks, "opened\nclosed\n");

    run(&scratch, &["--can", &node(), "introspect"]);
    let (out, _) = run(&scratch, &list);
    assert!(out.contains("product=\"chorus_node_api\""), "{out}");
}

/// Runs `ww_loop` with `args`, which must not open the bus: whether it succeeded, its stdout and stderr.
fn run_unopened(scratch: &Path, args: &[&str]) -> (bool, String, String) {
    let output = ww(scratch, args).output().expect("ww_loop runs");
    assert!(!marks(scratch).exists(), "{args:?} opened the bus");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (
        output.status.success(),
        text(&output.stdout),
        text(&output.stderr),
    )
}

#[test]
fn list_without_a_bus_names_the_buses_and_opens_none() {
    let scratch = scratch("buses");
    let (ok, out, err) = run_unopened(&scratch, &["list", "--can"]);
    assert!(ok, "{err}");
    let row = out.lines().find(|l| l.starts_with("loop@RATE"));
    assert!(row.is_some_and(|row| row.contains("Loop board")), "{out}");
    // the example is a command that works
    let example = "ww list --can loop@1M";
    assert!(err.contains(example), "{err}");
    run(&scratch, &example.split(' ').skip(1).collect::<Vec<_>>());

    let (ok, out, _) = run_unopened(&scratch, &["list", "--can", "--plain"]);
    assert!(ok && out.contains("loop@RATE short=-"), "{out}");
}

/// Every way to miss a bus ends in the buses there are, whichever command it is.
#[test]
fn a_name_that_opens_nothing_lists_the_buses() {
    let scratch = scratch("unknown");
    for args in [
        &["list", "--can", "0"][..],
        &["list", "--can", "lop@1M"],
        &["list", "--can", "loop"],
        &["info", "--can", "0"],
        &["info", "--can", "lop@1M:2"],
        &["info", "--can"],
    ] {
        let (ok, _, err) = run_unopened(&scratch, args);
        assert!(!ok, "{args:?}");
        assert!(
            err.contains("  loop@RATE  Loop board, free"),
            "{args:?}: {err}"
        );
        for internal in ["CanBus::attach", "feature"] {
            assert!(!err.contains(internal), "{args:?}: {err}");
        }
    }
    let (_, _, err) = run_unopened(&scratch, &["list", "--can", "lop@500k"]);
    assert!(err.contains("try 'loop@500k'"), "{err}");
    let (_, _, err) = run_unopened(&scratch, &["list", "--can", "loop"]);
    assert!(err.contains("bit rate is missing"), "{err}");
    assert!(err.contains("try 'loop@1M'"), "{err}");
}

#[test]
fn the_shell_completes_the_buses() {
    let scratch = scratch("complete");
    let complete = |typed: &str| {
        let line = format!("ww_loop list --can {typed}");
        let output = Command::new(env!("CARGO_BIN_EXE_ww_loop"))
            .env("COMPLETE", "bash")
            .env("WW_HUB", "off")
            .env("WIRE_WEAVER_HOME", scratch.join("home"))
            .env(MARKS_ENV, marks(&scratch))
            .env("_WW_COMP_LINE", &line)
            .env("_WW_COMP_WORDBREAKS", " \t\n")
            .env("_CLAP_IFS", "\n")
            .args(["--", "ww_loop"])
            .output()
            .expect("ww_loop runs");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    assert_eq!(complete("lo").trim(), "loop@");
    let rates = complete("loop@");
    assert!(rates.lines().any(|l| l == "loop@1M"), "{rates}");
    assert!(!marks(&scratch).exists(), "completion opened the bus");
}

/// Ctrl-C while a command waits: the command is given up, the bus closed, and the exit code says it was stopped.
#[cfg(unix)]
#[test]
fn a_stopped_command_closes_the_bus() {
    use std::time::Duration;

    let scratch = scratch("stopped");
    let marks = marks(&scratch);
    let child = ww(
        &scratch,
        &["list", "--can", "loop@1M", "--listen-ms", "100000"],
    )
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .expect("ww_loop runs");
    // the bus is open once the interface says so: the signal comes after ww took it over
    while std::fs::read_to_string(&marks)
        .unwrap_or_default()
        .is_empty()
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    let pid =
        rustix::process::Pid::from_raw(i32::try_from(child.id()).expect("a pid")).expect("not 0");
    rustix::process::kill_process(pid, rustix::process::Signal::INT).expect("signalled");
    let output = child.wait_with_output().expect("ww_loop ends");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(130), "{stderr}");
    assert!(stderr.contains("ww: stopping"), "{stderr}");
    assert_eq!(std::fs::read_to_string(&marks).unwrap(), "opened\nclosed\n");
}
