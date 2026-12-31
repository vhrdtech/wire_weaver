//! A board with a USB side and a CAN bus behind it (CBUS-22): programs use both at once, through the ww hub or without
//! one. The board refuses a second holder, so a program that is not served through the first one would fail.

use std::io::{BufRead as _, BufReader, Lines, Read as _};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use can_cli::{
    ADAPTER_BOARD, ADAPTER_ENV, BOARD_NODE, BUS_ARG, BUS_CLOSED, BUS_OPENED, HANDOVER_ENV,
    board_socket,
};
use hub_reconnect::Seen;
use hub_reconnect::client::Client;
use tests_common::TestDevice;
use wire_weaver_client::hub::{Exclusive, HubMode, Lend};
use wire_weaver_client::{ClientKind, ClientMeta};
use ww_hub::{Bound, Exit, HubConfig};

use crate::hub::{Hub, through_hub, wait_until};
use crate::{marks, scratch};

/// The hub in the test's process opens the bus too.
mod opener {
    inventory::submit! {
        wire_weaver_client::can::CanOpener::new(can_cli::PREFIX, can_cli::open, can_cli::list)
    }
}

const WW: &str = env!("CARGO_BIN_EXE_ww_loop");
const BOARD: (&str, &str) = (ADAPTER_ENV, ADAPTER_BOARD);
/// Rounds of a race: with the bug it tests, one of the first is lost.
const ROUNDS_MAX: u32 = 5;
/// What the board sends at once, and how often: more than the queues on the way hold.
const FLOOD_ITEMS: u32 = 500;
const FLOOD_ROUNDS: u32 = 10;
/// A wait that takes longer hangs.
const HANG: Duration = Duration::from_secs(20);

/// The board, served by the test's process, and where its programs meet.
struct Bench {
    _device: TestDevice,
    seen: Arc<Mutex<Seen>>,
    scratch: PathBuf,
    runtime: PathBuf,
}

impl Drop for Bench {
    fn drop(&mut self) {
        // a failed test leaves the hub its programs started
        if std::thread::panicking() {
            let _ = self.ww(&["hub", "stop"]).output();
        }
    }
}

impl Bench {
    /// `None` in the test's own process, once the child that ran the test `test` passed.
    fn new(test: &str) -> Option<Bench> {
        let scratch = scratch(test);
        let marks = marks(&scratch).display().to_string();
        let env = [
            (wire_weaver_client::hub::EXE_ENV, WW),
            // a hub the test's process starts and leaves behind goes soon
            (ww_hub::IDLE_EXIT_ENV, "5"),
            (can_cli::MARKS_ENV, &marks),
            BOARD,
        ];
        let runtime =
            hub_reconnect::in_child_with_env(&format!("board::{test}"), "ww-board", &env)?;
        let socket = board_socket().expect("a runtime dir");
        let (device, seen) = hub_reconnect::start_device_usb_sim(&socket);
        Some(Bench {
            _device: device,
            seen,
            scratch,
            runtime,
        })
    }

    fn key() -> String {
        format!("usbsim:{}", board_socket().expect("a dir").display())
    }

    fn hub(&self, env: &[(&str, &str)]) -> Hub {
        let env = [&[BOARD], env].concat();
        Hub::start_in(self.scratch.clone(), self.runtime.clone(), &env)
    }

    /// `ww` without a hub of the test's: one that needs a hub starts it.
    fn ww(&self, args: &[&str]) -> Command {
        let mut command = through_hub(&self.scratch, &self.runtime, args);
        command.env(BOARD.0, BOARD.1).env(HANDOVER_ENV, "1");
        command
    }

    fn call_node(&self) {
        let target = format!("loop@1M:{BOARD_NODE}");
        let output = self.ww(&["--can", &target, "call", "brake"]).output();
        let output = output.expect("ww_loop runs");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
    }

    /// How often a bus asked the board for `what`.
    fn count(&self, what: u32) -> usize {
        let seen = self.seen.lock().expect("not poisoned");
        seen.adds.iter().filter(|a| **a == (what, BUS_ARG)).count()
    }

    fn marks(&self) -> String {
        std::fs::read_to_string(marks(&self.scratch)).unwrap_or_default()
    }

    /// Stops the hub a program started.
    fn stop_hub(&self) {
        let output = self.ww(&["hub", "stop"]).output().expect("ww_loop runs");
        assert!(output.status.success(), "{output:?}");
    }
}

/// A program on the board's USB side.
async fn usb_with(mode: HubMode) -> Result<Client, String> {
    let socket = board_socket().expect("a runtime dir").display().to_string();
    let meta = ClientMeta::new().kind(ClientKind::Test).program("usb side");
    Client::config(|c| {
        c.usb_sim_path(socket.clone())
            .resolver(tests_common::resolver())
            .hub(mode)
            .client_meta(meta.clone())
    })
    .connect()
    .await
    .map_err(|e| format!("{e:#}"))
}

async fn usb() -> Client {
    let client = usb_with(HubMode::Auto).await;
    client.unwrap_or_else(|e| panic!("{e}"))
}

async fn check(client: &Client) {
    assert_eq!(client.add(20, 3).call().await.expect("a call"), 23);
}

/// `ww bus watch`, which has the bus open until it is stopped.
struct Watch {
    process: Child,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Watch {
    /// Returns once it heard the node on the bus.
    fn start(mut command: Command) -> Watch {
        let mut process = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("ww_loop runs");
        let mut lines = BufReader::new(process.stdout.take().expect("piped")).lines();
        let joined = format!("node {BOARD_NODE} joined");
        let is_joined = lines.any(|line| line.expect("text").contains(&joined));
        let mut watch = Watch { process, lines };
        if !is_joined {
            panic!("{}", watch.error());
        }
        watch
    }

    /// Waits for its end: what it wrote as its error.
    fn error(&mut self) -> String {
        let mut text = String::new();
        let mut stderr = self.process.stderr.take().expect("piped, taken once");
        stderr.read_to_string(&mut text).expect("text");
        self.process.wait().expect("a child");
        text
    }

    /// Stops it, still at work.
    fn stop(mut self) {
        crate::interrupt(&self.process);
        self.lines.by_ref().for_each(drop);
        let error = self.error();
        let status = self.process.wait().expect("a child");
        assert!(status.success(), "{status}: {error}");
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // still there only after a failed test
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn watch(hub: &Hub) -> Watch {
    Watch::start(hub.ww(&["bus", "watch", "--can", "loop@1M"]))
}

/// The reported fault: the bus stays open for its linger after a call, and holds the board.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_usb_program_gets_the_board_of_an_idle_bus() {
    let Some(bench) = Bench::new("a_usb_program_gets_the_board_of_an_idle_bus") else {
        return;
    };
    let hub = bench.hub(&[]);
    hub.call();
    check(&usb().await).await;
    assert_eq!(bench.marks(), "opened\n", "the bus is still open");
    hub.call();
    assert_eq!(hub.stop(), "opened\nclosed\n");
    assert_eq!((bench.count(BUS_OPENED), bench.count(BUS_CLOSED)), (1, 1));
}

/// While a program uses the bus, which the hub's list of clients names.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_usb_program_shares_the_board_with_a_bus_in_use() {
    let Some(bench) = Bench::new("a_usb_program_shares_the_board_with_a_bus_in_use") else {
        return;
    };
    let hub = bench.hub(&[]);
    let watch = watch(&hub);
    let usb = usb().await;
    check(&usb).await;
    let status = hub.run(&["hub", "status"]);
    assert!(status.contains("CAN bus loop@1M"), "{status}");
    hub.call();
    check(&usb).await;
    watch.stop();
    assert_eq!(hub.stop(), "opened\nclosed\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bus_opens_on_a_board_a_usb_program_has_through_the_hub() {
    let Some(bench) = Bench::new("a_bus_opens_on_a_board_a_usb_program_has_through_the_hub") else {
        return;
    };
    let hub = bench.hub(&[]);
    let usb = usb_with(HubMode::Required).await.expect("through the hub");
    hub.call();
    check(&usb).await;
    assert_eq!(hub.stop(), "opened\nclosed\n");
}

/// The program held the board before the hub had it: it hands it over and goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bus_opens_on_a_board_a_usb_program_holds_directly() {
    let Some(bench) = Bench::new("a_bus_opens_on_a_board_a_usb_program_holds_directly") else {
        return;
    };
    let usb = usb().await;
    check(&usb).await;
    let hub = bench.hub(&[]);
    hub.call();
    check(&usb).await;
    assert_eq!(hub.stop(), "opened\nclosed\n");
}

/// No hub runs at first: the program that needs one starts it, and the other hands the board over.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_hub_a_bus_opens_on_the_board_of_a_usb_program() {
    let Some(bench) = Bench::new("without_a_hub_a_bus_opens_on_the_board_of_a_usb_program") else {
        return;
    };
    let usb = usb().await;
    bench.call_node();
    check(&usb).await;
    bench.stop_hub();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_hub_a_usb_program_shares_the_board_of_a_bus() {
    let Some(bench) = Bench::new("without_a_hub_a_usb_program_shares_the_board_of_a_bus") else {
        return;
    };
    let watch = Watch::start(bench.ww(&["bus", "watch", "--can", "loop@1M"]));
    let usb = usb().await;
    check(&usb).await;
    watch.stop();
    assert_eq!(
        bench.count(BUS_CLOSED),
        1,
        "the bus still reached its board"
    );
    check(&usb).await;
    bench.stop_hub();
}

/// Both ask for the board at the same moment, over and over: the bus and the board close as soon as they are unused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bus_and_a_usb_program_open_the_board_at_once() {
    let Some(bench) = Bench::new("a_bus_and_a_usb_program_open_the_board_at_once") else {
        return;
    };
    let hub = bench.hub(&[(ww_hub::LINGER_ENV, "0")]);
    for round in 0..ROUNDS_MAX {
        let call = hub
            .ww(&["--can", &crate::node(), "call", "brake"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("ww_loop runs");
        check(&usb_with(HubMode::Required).await.expect("the board")).await;
        let output = call.wait_with_output().expect("ww_loop ends");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "round {round}: {error}");
    }
    hub.stop();
}

/// The bus's own connection to the board counts as nobody once the bus closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_bus_of_a_board_keeps_no_hub_up() {
    let Some(bench) = Bench::new("the_bus_of_a_board_keeps_no_hub_up") else {
        return;
    };
    let hub = bench.hub(&[(ww_hub::LINGER_ENV, "0"), (ww_hub::IDLE_EXIT_ENV, "1")]);
    hub.call();
    hub.gone();
    assert_eq!(bench.marks(), "opened\nclosed\n");
    // nobody holds the board
    check(&usb_with(HubMode::Direct).await.expect("a free board")).await;
}

/// Another program takes the board: the bus's program hears why, and the bus opens again after.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lent_board_takes_its_bus_with_it() {
    let Some(bench) = Bench::new("a_lent_board_takes_its_bus_with_it") else {
        return;
    };
    let hub = bench.hub(&[]);
    let mut watch = watch(&hub);
    let lend = Lend::take(&Bench::key(), "a DFU update").await;
    let lend = lend.expect("lent").expect("a hub runs");
    let error = watch.error();
    assert!(
        error.contains("lent the device to another program"),
        "{error}"
    );
    let direct = usb_with(HubMode::Direct).await.expect("a lent board");
    check(&direct).await;
    direct.disconnect().asynch().await.expect("a clean close");
    lend.release().await.expect("returned");
    hub.call();
    check(&usb().await).await;
    assert_eq!(bench.count(BUS_OPENED), 2);
    hub.stop();
}

/// A program claims the whole board while its bus is in use: it gets it, and the bus is there after.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_board_is_claimed_beside_its_bus() {
    let Some(bench) = Bench::new("a_board_is_claimed_beside_its_bus") else {
        return;
    };
    let hub = bench.hub(&[]);
    let watch = watch(&hub);
    let meta = ClientMeta::new().kind(ClientKind::Test).program("updater");
    let claim = Exclusive::take(&Bench::key(), &meta, "a DFU update").await;
    let claim = claim.expect("claimed").expect("the hub holds the board");
    let refused = usb().await.add(1, 1).call().await;
    assert!(refused.is_err(), "another program's call: {refused:?}");
    claim.release().await.expect("released");
    hub.call();
    watch.stop();
    assert_eq!(hub.stop(), "opened\nclosed\n");
}

/// The bus's program finds the next hub, which opens the board and its bus again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_bus_comes_back_after_a_crash_of_the_hub() {
    let Some(bench) = Bench::new("the_bus_comes_back_after_a_crash_of_the_hub") else {
        return;
    };
    let hub = bench.hub(&[]);
    let watch = watch(&hub);
    hub.kill();
    let hub = bench.hub(&[]);
    wait_until("the bus is open again", || {
        bench.marks() == "opened\nopened\n"
    });
    check(&usb().await).await;
    hub.call();
    watch.stop();
    assert_eq!(hub.stop(), "opened\nopened\nclosed\n");
}

/// The old hub, in the test's process, lets the board and its bus go without waiting for itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_bus_comes_back_on_a_newer_hub() {
    let Some(bench) = Bench::new("the_bus_comes_back_on_a_newer_hub") else {
        return;
    };
    let old = HubConfig {
        version: "0.0.1".into(),
        resolver: tests_common::resolver(),
        state_dir: None,
        idle_exit: Duration::from_secs(60),
        ..HubConfig::from_env().expect("a config")
    };
    let old = Bound::bind(old).expect("a socket").expect("the only hub");
    let old = tokio::spawn(old.run());
    let watch = Watch::start(bench.ww(&["bus", "watch", "--can", "loop@1M"]));

    let replaced = bench
        .ww(&["hub", "replace"])
        .output()
        .expect("ww_loop runs");
    assert!(replaced.status.success(), "{replaced:?}");
    let exit = tokio::time::timeout(HANG, old)
        .await
        .expect("the old hub ends");
    assert_eq!(exit.expect("no panic"), Exit::Handover);
    wait_until("the bus is open again", || {
        bench.marks() == "opened\nclosed\nopened\n"
    });
    check(&usb().await).await;
    watch.stop();
    bench.stop_hub();
}

/// A flood from the board to a connection made in the hub's own process, all on one thread as `ww hub serve` runs:
/// every item arrives, in order.
#[tokio::test]
async fn the_hub_loses_nothing_of_its_own_connection() {
    let Some(_bench) = Bench::new("the_hub_loses_nothing_of_its_own_connection") else {
        return;
    };
    let config = HubConfig {
        resolver: tests_common::resolver(),
        state_dir: None,
        ..HubConfig::from_env().expect("a config")
    };
    let hub = Bound::bind(config)
        .expect("a socket")
        .expect("the only hub");
    let stop = hub.shutdown_handle();
    let hub = tokio::spawn(hub.run());
    // served once the hub's task ran
    tokio::task::yield_now().await;
    let client = usb().await;
    let mut ticks = client.ticks().call().await.expect("a stream");
    for round in 0..FLOOD_ROUNDS {
        client.emit(FLOOD_ITEMS).call().await.expect("a call");
        for i in 0..FLOOD_ITEMS {
            let tick = tokio::time::timeout(HANG, ticks.recv()).await;
            let tick = tick.expect("in time").expect("no item lost");
            assert_eq!(tick, round * FLOOD_ITEMS + i);
        }
    }
    // a second holder: the first is served through the hub
    check(&usb_with(HubMode::Required).await.expect("shared")).await;
    stop.shutdown();
    tokio::time::timeout(HANG, hub)
        .await
        .expect("ends")
        .expect("no panic");
}

/// A bus whose adapter is a node of another bus, or of itself: the hub says so and doesn't wait for itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bus_over_a_bus_is_refused() {
    let Some(bench) = Bench::new("a_bus_over_a_bus_is_refused") else {
        return;
    };
    for over in ["can:loop@500k:2", "can:loop@1M:2"] {
        let env = [BOARD, (ADAPTER_ENV, over)];
        // the program opens the bus itself when the hub can't: one with no adapter of its own
        let hub = Hub::start_in(bench.scratch.clone(), bench.runtime.clone(), &env);
        let output = hub.ww(&["bus", "ls", "--can", "loop@1M"]);
        let output = { output }.env("WW_HUB", "required").output();
        let output = output.expect("ww_loop runs");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{over}: {error}");
        assert!(
            error.contains("its adapter is a node of CAN bus"),
            "{error}"
        );
        hub.run(&["hub", "stop"]);
        hub.gone();
    }
}
