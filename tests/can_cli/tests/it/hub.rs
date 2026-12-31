//! Programs on a bus the ww hub has (CBUS-22), each a process of its own. The interface refuses a second one, so a
//! program that opened it past the hub would fail.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use can_cli::BOARD_NODE;

use crate::{marks, node, scratch, ww};

/// A hub that hangs fails its test after this long.
const HANG: Duration = Duration::from_secs(10);

/// A hub process with a runtime dir of its own.
pub(crate) struct Hub {
    pub(crate) scratch: PathBuf,
    /// Short, as a socket's path must be
    runtime: PathBuf,
    process: Child,
}

impl Drop for Hub {
    fn drop(&mut self) {
        // still there only after a failed test
        let _ = self.process.kill();
        let _ = self.process.wait();
        if !self.runtime.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.runtime);
        }
    }
}

/// Runs a hub and asks it something: what that takes of API snapshots is in the home in `scratch` then.
#[cfg(unix)]
pub(crate) fn load_api(scratch: &std::path::Path) {
    let runtime = std::env::temp_dir().join(format!("ww-load-{}", std::process::id()));
    std::fs::create_dir_all(&runtime).expect("a runtime dir");
    let hub = Hub::start_in(scratch.to_path_buf(), runtime, &[]);
    hub.run(&["hub", "status"]);
}

pub(crate) fn wait_until(what: &str, mut is_so: impl FnMut() -> bool) {
    let deadline = Instant::now() + HANG;
    while !is_so() {
        assert!(Instant::now() < deadline, "{what}: not within {HANG:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn through_hub(
    scratch: &std::path::Path,
    runtime: &std::path::Path,
    args: &[&str],
) -> Command {
    let mut command = ww(scratch, args);
    command.env("WW_HUB", "auto").env("WW_RUNTIME_DIR", runtime);
    command
}

impl Hub {
    fn start(name: &str) -> Hub {
        Hub::start_with(name, &[])
    }

    fn start_with(name: &str, env: &[(&str, &str)]) -> Hub {
        let runtime = std::env::temp_dir().join(format!("ww-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&runtime).expect("a runtime dir");
        Hub::start_in(scratch(name), runtime, env)
    }

    /// A hub whose runtime dir `runtime` is there already, and is removed with it.
    pub(crate) fn start_in(scratch: PathBuf, runtime: PathBuf, env: &[(&str, &str)]) -> Hub {
        let process = through_hub(&scratch, &runtime, &["hub", "serve"])
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the hub starts");
        let socket = runtime.join("ww").join("hub.sock");
        wait_until("the hub listens", || socket.exists());
        Hub {
            scratch,
            runtime,
            process,
        }
    }

    /// Kills the hub, as a crash would end it, and waits until it is gone. Its socket file is removed, so the next
    /// hub's is not taken for it.
    pub(crate) fn kill(mut self) {
        self.process.kill().expect("killed");
        self.process.wait().expect("a child");
        let socket = self.runtime.join("ww").join("hub.sock");
        std::fs::remove_file(socket).expect("the killed hub's socket");
        // the next hub's
        self.runtime = PathBuf::new();
    }

    /// Waits for the end of a hub that was stopped; its runtime dir stays.
    pub(crate) fn gone(mut self) {
        wait_until("the hub ends", || {
            self.process.try_wait().expect("a child").is_some()
        });
        self.runtime = PathBuf::new();
    }

    pub(crate) fn ww(&self, args: &[&str]) -> Command {
        through_hub(&self.scratch, &self.runtime, args)
    }

    /// What `ww` with `args` prints.
    pub(crate) fn run(&self, args: &[&str]) -> String {
        let output = self.ww(args).output().expect("ww_loop runs");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {stderr}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn list(&self) {
        let out = self.run(&["list", "--can", "loop@1M", "--plain"]);
        assert!(out.starts_with(&format!("{BOARD_NODE} state=")), "{out}");
    }

    pub(crate) fn call(&self) {
        let out = self.run(&["--can", &node(), "call", "brake"]);
        assert_eq!(out.trim(), "false");
    }

    /// Stops the hub: what the interface marked in its life.
    pub(crate) fn stop(self) -> String {
        self.run(&["hub", "stop"]);
        self.ended()
    }

    /// Waits for the hub's end: what the interface marked in its life.
    pub(crate) fn ended(mut self) -> String {
        wait_until("the hub ends", || {
            self.process.try_wait().expect("a child").is_some()
        });
        std::fs::read_to_string(marks(&self.scratch)).expect("the bus was opened")
    }
}

#[test]
fn a_node_is_reached_after_the_hub_opened_the_bus() {
    let hub = Hub::start("list-call");
    hub.list();
    hub.call();
    hub.call();
    assert_eq!(hub.stop(), "opened\nclosed\n");
}

#[test]
fn a_bus_is_shared_after_a_node_was_reached() {
    let hub = Hub::start("call-list");
    hub.call();
    hub.list();
    hub.call();
    assert_eq!(hub.stop(), "opened\nclosed\n");
}

/// While the other program watches, and once it left.
#[cfg(unix)]
#[test]
fn a_node_is_reached_while_a_program_watches_the_bus() {
    use std::io::{BufRead as _, BufReader};

    let hub = Hub::start("watch-call");
    let mut watch = hub
        .ww(&["bus", "watch", "--can", "loop@1M"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("ww_loop runs");
    let stdout = BufReader::new(watch.stdout.take().expect("piped"));
    let mut lines = stdout.lines().map(|line| line.expect("text"));
    let joined = format!("node {BOARD_NODE} joined");
    assert!(lines.any(|line| line.contains(&joined)), "{joined}");
    hub.call();

    crate::interrupt(&watch);
    let rest = lines.count();
    let status = watch.wait().expect("ww_loop ends");
    assert!(status.success(), "{status}, {rest} more lines");
    hub.call();
    assert_eq!(hub.stop(), "opened\nclosed\n");
}

/// A program waits for a bus the hub needs a while to open, and doesn't open it beside the hub.
#[test]
fn a_bus_that_opens_slowly_is_waited_for() {
    let hub = Hub::start_with("hub-slow", &[(can_cli::SLOW_OPEN_ENV, "1")]);
    hub.call();
    assert_eq!(hub.stop(), "opened\nclosed\n");
}

/// The hub's word on a node that isn't there, not that the interface is held by another program.
#[test]
fn a_silent_node_is_not_looked_for_past_the_hub() {
    let hub = Hub::start("silent");
    hub.list();
    let output = hub.ww(&["--can", "loop@1M:9", "call", "brake"]).output();
    let output = output.expect("ww_loop runs");
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{err}");
    assert!(err.contains("can:loop@1M:9 through the ww hub"), "{err}");
    assert!(!err.contains("held by another"), "{err}");
    assert_eq!(hub.stop(), "opened\nclosed\n");
}

/// It exits a second after its last connection, long before it would close the unused bus.
#[test]
fn a_hub_that_ends_by_itself_closes_the_bus() {
    let hub = Hub::start_with("idle-exit", &[("WW_HUB_IDLE_EXIT", "1")]);
    hub.list();
    assert_eq!(hub.ended(), "opened\nclosed\n");
}

/// A bus nobody uses is closed after the linger, while the hub goes on: the next program opens it again.
#[test]
fn a_bus_closes_after_its_last_node() {
    let hub = Hub::start_with("linger", &[("WW_HUB_LINGER", "0")]);
    hub.call();
    let marks = marks(&hub.scratch);
    wait_until("the bus closes", || {
        std::fs::read_to_string(&marks).is_ok_and(|marks| marks == "opened\nclosed\n")
    });
    hub.call();
    assert_eq!(hub.stop(), "opened\nclosed\nopened\nclosed\n");
}

/// A hub that runs but answers nothing ends a command with an error, not a wait without end.
#[cfg(unix)]
#[test]
fn a_hub_that_hangs_is_an_error() {
    let hub = Hub::start("a_hub_that_hangs_is_an_error");
    let process = rustix::process::Pid::from_child(&hub.process);
    rustix::process::kill_process(process, rustix::process::Signal::STOP).expect("stopped");
    let status = hub
        .ww(&["hub", "status"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn();
    let mut status = status.expect("ww_loop runs");
    wait_until("ww hub status ends", || {
        status.try_wait().expect("a child").is_some()
    });
    let output = status.wait_with_output().expect("ended");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("a hub runs (it holds hub.lock)"),
        "{stderr}"
    );
}
