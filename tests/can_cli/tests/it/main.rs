//! The `ww` binary on a CAN bus it opens by name, end to end (TEST-48): each command reaches the board behind the
//! registered `loop` interface and closes the bus before the process ends, also when it is stopped.

#[cfg(unix)]
mod board;
mod hub;

#[cfg(unix)]
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use can_cli::{BOARD_NODE, BOARD_SERIAL, BOARD_UID, MARKS_ENV, UNPLUG_ENV};

/// The board as `--can` names it.
fn node() -> String {
    format!("loop@1M:{BOARD_NODE}")
}

/// An empty directory of its own for the test `name`: its marks file and the WireWeaver home of its `ww` runs. The API
/// snapshots in that home are those of the whole test run, a second of computing for each program that finds none.
fn scratch(name: &str) -> PathBuf {
    let dir = scratch_without_snapshots(name);
    #[cfg(unix)]
    share_snapshots(&dir);
    dir
}

/// Links the snapshots of the test run into `scratch`, filled by the first test that asks. The others wait for it:
/// computing them in every test at once takes a crowded PC longer than a holder has to let go of its board.
#[cfg(unix)]
fn share_snapshots(scratch: &Path) {
    let Some(run) = std::env::var_os("WIRE_WEAVER_HOME") else {
        return;
    };
    let shared = Path::new(&run).join("snapshots");
    std::fs::create_dir_all(&shared).expect("the run's snapshots");
    std::os::unix::fs::symlink(&shared, scratch.join("home").join("snapshots"))
        .expect("a link to them");

    let filled = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(Path::new(&run).join("can_cli_filled"))
        .expect("the lock of the run's snapshots");
    filled.lock().expect("locked");
    if filled.metadata().expect("its size").len() == 0 {
        hub::load_api(scratch);
        (&filled).write_all(b"filled").expect("marked");
    }
}

/// [scratch] for a test of an API nobody knows yet: a snapshot another test's `ww` learned of the board is not there.
fn scratch_without_snapshots(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("can_cli_{name}"));
    match std::fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => panic!("{}: {e}", dir.display()),
        _ => {}
    }
    std::fs::create_dir_all(dir.join("home")).expect("a scratch directory");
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

/// A roll call reads the node's serial (the board's USB serial), firmware and API hash. The product shows as that hash
/// until the API is known, here from the board's own introspection data.
#[test]
fn list_names_the_node_by_roll_call() {
    let scratch = scratch_without_snapshots("list");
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
    assert!(out.contains(&format!("serial={BOARD_SERIAL} ")), "{out}");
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

/// What a script reads is the answer alone: log lines go to stderr, without colour codes where nobody looks.
#[test]
fn log_lines_stay_out_of_the_answer() {
    let scratch = scratch("log_lines");
    let output = ww(&scratch, &["--can", &node(), "call", "brake"])
        .env("RUST_LOG", "debug")
        .output()
        .expect("ww_loop runs");
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{log}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "false");
    assert!(log.contains("DEBUG wire_weaver_client"), "{log}");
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
        &["bus", "ls", "--can", "0"],
        &["bus", "watch", "--can"],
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

/// Sends Ctrl-C's signal to `child`.
#[cfg(unix)]
fn interrupt(child: &std::process::Child) {
    let pid = i32::try_from(child.id()).expect("a pid");
    let pid = rustix::process::Pid::from_raw(pid).expect("not 0");
    rustix::process::kill_process(pid, rustix::process::Signal::INT).expect("signalled");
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
    interrupt(&child);
    let output = child.wait_with_output().expect("ww_loop ends");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(130), "{stderr}");
    assert!(stderr.contains("ww: stopping"), "{stderr}");
    assert_eq!(std::fs::read_to_string(&marks).unwrap(), "opened\nclosed\n");
}

/// The folder of the bus API the board's role is from.
fn bus_api() -> String {
    format!("{}/../chorus_bus_api", env!("CARGO_MANIFEST_DIR"))
}

/// The line of node `node` in the table `out`.
fn row_of(out: &str, node: u8) -> &str {
    let node = node.to_string();
    out.lines()
        .find(|line| line.split_whitespace().next() == Some(node.as_str()))
        .unwrap_or_else(|| panic!("no node {node} in {out}"))
}

#[test]
fn bus_ls_shows_the_node() {
    let scratch = scratch("bus-ls");
    let (out, marks) = run(&scratch, &["bus", "ls", "--can", "loop@1M"]);
    let row = row_of(&out, BOARD_NODE);
    for part in ["operational, nominal", &hex(&BOARD_UID.0), "1.2.3", "w1.0"] {
        assert!(row.contains(part), "{part} is not in {out}");
    }
    assert_eq!(marks, "opened\nclosed\n");

    // nothing sent: the unique id is not known
    let (out, _) = run(
        &scratch,
        &["bus", "ls", "--can", "loop@1M", "--listen-only"],
    );
    assert!(!out.contains(&hex(&BOARD_UID.0)), "{out}");
    assert!(row_of(&out, BOARD_NODE).contains("operational"), "{out}");
}

/// An adapter unplugged while a command listens: what was heard is shown, then the reason, and the exit code says it.
#[test]
fn a_bus_that_closes_while_listening_fails_after_what_was_heard() {
    let scratch = scratch("unplugged");
    for command in [&["bus", "ls"][..], &["list"]] {
        let mut args = command.to_vec();
        args.extend(["--can", "loop@1M", "--listen-ms", "100000"]);
        // some heartbeats of the board
        let output = ww(&scratch, &args).env(UNPLUG_ENV, "12").output();
        let output = output.expect("ww_loop runs");
        let text = format!("{output:?}");
        assert_eq!(output.status.code(), Some(1), "{text}");
        let out = String::from_utf8_lossy(&output.stdout);
        assert!(row_of(&out, BOARD_NODE).contains("operational"), "{text}");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(err.contains("CAN bus closed: receive: unplugged"), "{text}");
        assert!(!err.contains("Heard only"), "{text}");
        let marked = std::fs::read_to_string(marks(&scratch)).expect("the bus was opened");
        std::fs::remove_file(marks(&scratch)).expect("marks cleared");
        assert_eq!(marked, "opened\nclosed\n");
    }
}

#[test]
fn bus_call_shows_what_the_node_answered() {
    let scratch = scratch("bus-call");
    let api = bus_api();
    // the call ends with the last answer: the deadline is only for a board that never gives one, however loaded the PC is
    let call = |target: &str, what: &str| {
        let args = [
            "bus",
            "call",
            "--can",
            "loop@1M",
            "--api",
            &api,
            "--deadline-ms",
            "10000",
            target,
            what,
        ];
        run(&scratch, &args)
    };
    let (out, marks) = call("all", "joint.angle");
    let row = row_of(&out, BOARD_NODE);
    assert!(row.contains('0') && !row.contains("answer"), "{out}");
    assert_eq!(marks, "opened\nclosed\n");
    let (out, _) = call(&BOARD_NODE.to_string(), "joint.freeze()");
    assert!(row_of(&out, BOARD_NODE).ends_with("()"), "{out}");
}

/// A role the node doesn't serve, and a request it can't take: the exit code says it.
#[test]
fn bus_call_fails_when_a_node_did_not_run_it() {
    let scratch = scratch("bus-call-fails");
    let api = bus_api();
    let node = BOARD_NODE.to_string();
    let args = [
        "bus", "call", "--can", "loop@1M", "--api", &api, &node, "imu.tilt",
    ];
    let output = ww(&scratch, &args).output().expect("ww_loop runs");
    let text = format!("{output:?}");
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert_eq!(
        std::fs::read_to_string(marks(&scratch)).unwrap(),
        "opened\nclosed\n"
    );
}

/// What is wrong in the words themselves is told before the bus is opened.
#[test]
fn bus_commands_refuse_wrong_words_without_opening_the_bus() {
    let scratch = scratch("bus-words");
    let api = bus_api();
    let on_bus = ["--can", "loop@1M"];
    let call = |target: &'static str, what: &'static str| {
        let mut args = vec!["bus", "call", target, what, "--api", &api];
        args.extend(on_bus);
        run_unopened(&scratch, &args)
    };
    for (target, what, says) in [
        ("leg", "joint.angle", "leg[0], leg[1]"),
        ("leg[1]", "imu.tilt", "serve `joint`, not `imu`"),
        ("all", "joint.angle = 1", "can only be read"),
        ("70", "joint.angle", "is no node id"),
    ] {
        let (ok, _, err) = call(target, what);
        assert!(!ok, "{target} {what}");
        assert!(err.contains(says), "{target} {what}: {err}");
    }
    for (args, says) in [
        (&["bus", "ls"][..], "add --can BUS"),
        (&["bus", "ls", "--can", "loop@1M:2"], "works on a whole bus"),
        (
            &["bus", "assign", "--can", "loop@1M", "1e0", "5"],
            "first 4 or more",
        ),
        (&["bus", "assign", "--can", "loop@1M", "1e00", "64"], "64"),
    ] {
        let (ok, _, err) = run_unopened(&scratch, args);
        assert!(!ok, "{args:?}");
        assert!(err.contains(says), "{args:?}: {err}");
    }
}

#[test]
fn bus_assign_moves_the_board_to_another_node_id() {
    let scratch = scratch("bus-assign");
    let uid = hex(&BOARD_UID.0);
    let assign = ["bus", "assign", "--can", "loop@1M", &uid[..6], "5"];
    let (out, marks) = run(&scratch, &assign);
    assert!(
        out.contains(&format!("Board {uid} has node id 5 now")),
        "{out}"
    );
    assert_eq!(marks, "opened\nclosed\n");
}

/// `ww bus watch` shows the node joining until Ctrl-C, which is how it ends: no error.
#[cfg(unix)]
#[test]
fn bus_watch_shows_events_until_stopped() {
    use std::io::{BufRead as _, BufReader};

    let scratch = scratch("bus-watch");
    let mut child = ww(&scratch, &["bus", "watch", "--can", "loop@1M"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("ww_loop runs");
    let stdout = BufReader::new(child.stdout.take().expect("piped"));
    let joined = format!("node {BOARD_NODE} joined");
    let mut lines = stdout.lines().map(|line| line.expect("text"));
    assert!(lines.any(|line| line.contains(&joined)), "{joined}");
    interrupt(&child);
    // read to the end: a closed pipe would fail its next line
    let rest = lines.count();
    let status = child.wait().expect("ww_loop ends");
    assert!(status.success(), "{status}, {rest} more lines");
    assert_eq!(
        std::fs::read_to_string(marks(&scratch)).unwrap(),
        "opened\nclosed\n"
    );
}
