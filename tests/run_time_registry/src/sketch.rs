//! A sketch: its API served by `ww_device`'s blocking server beside a loop that blocks.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use futures_util::FutureExt;
use wire_weaver_client::Error;
use wire_weaver_client::ww_numeric::NumericValue;
use wire_weaver_client::ww_self::ValueOwned;
use ww_client_server::ErrorKindOwned;
use ww_registry::CALLS;
use ww_sketch::units::{Celsius, Volts};
use ww_sketch::{App, Cell, Sketch, Trigger};

use crate::device::Bench;
use crate::sim_port::{Interrupt, SimPort};

/// What the interrupt of the board does.
fn poll() {
    assert!(ww_sketch::poll(), "nothing else polls the server");
}

/// Clients read and write while the loop is stuck, and a method that can't wait runs. A poll inside it finds the
/// server busy and returns. Another method runs once the loop comes to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_is_served_beside_a_blocked_loop() {
    static POLLED_INSIDE: AtomicBool = AtomicBool::new(true);
    // --8<-- [start:sketch]
    static SETPOINT: Cell<Celsius> = Cell::new(20.0);
    static SUPPLY: Cell<Volts> = Cell::new(3.3);
    static HEATER: Cell<bool> = Cell::new(true);
    static HOMING: Trigger = Trigger::new();

    let mut app = Sketch::new("oven");
    app.property("setpoint", &SETPOINT)
        .range(0.0..=100.0)
        .doc("Target of the oven.");
    app.property("supply", &SUPPLY).read_only();
    app.method("reset", || SETPOINT.set(20.0));
    app.method_in_interrupt("stop", || HEATER.set(false));
    app.trigger("home", &HOMING);
    // --8<-- [end:sketch]
    app.method_in_interrupt("poll_inside", || {
        POLLED_INSIDE.store(ww_sketch::poll(), Ordering::Relaxed);
    });
    let path = "run_time_registry/sketch";
    let port = SimPort::new(path);
    assert!(!ww_sketch::poll(), "nothing runs before the start");
    let app = app.start(port);
    assert_eq!(app.error(), None);
    let interrupt = Interrupt::start(poll);

    // this task is the loop; in this block it is stuck
    {
        let bench = Bench::connect(path).await;
        assert_eq!(bench.read("setpoint").await, "20 °C");
        bench
            .write("setpoint", "Point { coord: q!(21.5 K) }")
            .await
            .expect("in range");
        assert_eq!(SETPOINT.get(), 21.5);
        assert_eq!(bench.read("supply").await, "3.3 V");
        bench.call("stop", &[]).await.expect("runs");
        assert!(!HEATER.get());
        bench.call("poll_inside", &[]).await.expect("runs");
        assert!(!POLLED_INSIDE.load(Ordering::Relaxed));
        bench.call("home", &[]).await.expect("runs");
        assert!(HOMING.take());
        assert!(!HOMING.take());

        let _loop = Interrupt::start(move || assert!(app.run(), "nothing else runs methods"));
        bench.call("reset", &[]).await.expect("runs");
        assert_eq!(SETPOINT.get(), 20.0);
    }

    // a second client, after the first one is gone
    let bench = Bench::connect(path).await;
    assert_eq!(bench.read("setpoint").await, "20 °C");
    drop(bench);
    drop(interrupt);
}

/// A sketch with a method that runs until a client writes `go`, and gives the number of its run.
fn sketch_with_a_slow_method(path: &str) -> &'static App {
    static APP: OnceLock<App> = OnceLock::new();
    static GO: Cell<bool> = Cell::new(false);
    static RUNS: Cell<u32> = Cell::new(0);
    static RUNNING: Cell<bool> = Cell::new(false);
    static RAN_INSIDE: Cell<bool> = Cell::new(false);

    let mut app = Sketch::new("mill");
    app.property("go", &GO);
    app.property("running", &RUNNING).read_only();
    app.property("runs", &RUNS).read_only();
    app.property("ran_inside", &RAN_INSIDE).read_only();
    app.method("mill", || {
        RUNNING.set(true);
        let app = APP.get().expect("it started");
        if app.run() {
            RAN_INSIDE.set(true);
        }
        while !GO.get() {
            app.delay_ms(1);
        }
        RUNNING.set(false);
        RUNS.set(RUNS.get() + 1);
        RUNS.get()
    });
    let app = app.start(SimPort::new(path));
    assert_eq!(app.error(), None);
    APP.get_or_init(|| app)
}

/// The value of `mill`.
fn run_number(number: u32) -> Option<ValueOwned> {
    Some(ValueOwned::Numeric(NumericValue::U32(number)))
}

/// While a method runs, another client is served: it waits for the method to be at work, then lets it end. A
/// method called meanwhile doesn't start inside the first one.
async fn a_client_ends_a_slow_method(path: &str) {
    let bench = Bench::connect(path).await;
    let other = async {
        while bench.read("running").await != "Bool(true)" {}
        let runs = bench.read("runs").await;
        // the method ends before anything here can fail
        bench.write("go", "true").await.expect("no range");
        assert_eq!(runs, "Numeric(U32(0))");
    };
    let (first, second, ()) = tokio::join!(bench.call("mill", &[]), bench.call("mill", &[]), other);
    assert_eq!(first.expect("it ran"), run_number(1));
    assert_eq!(second.expect("it ran"), run_number(2));
    assert_eq!(bench.read("ran_inside").await, "Bool(false)");
}

/// The clients of a slow method, served by an interrupt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_method_stalls_nobody() {
    let path = "run_time_registry/sketch_slow";
    let app = sketch_with_a_slow_method(path);
    let _interrupt = Interrupt::start(|| _ = ww_sketch::poll());
    let _loop = Interrupt::start(|| assert!(app.run(), "nothing else runs methods"));
    a_client_ends_a_slow_method(path).await;
}

/// The same without an interrupt: the delays of the loop and of the method serve them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delays_serve_the_clients() {
    let path = "run_time_registry/sketch_delay";
    let app = sketch_with_a_slow_method(path);
    let _loop = Interrupt::start(|| app.delay_ms(2));
    a_client_ends_a_slow_method(path).await;
}

/// A sketch that counts the runs of its method, and nobody that runs it but the test.
fn sketch_that_counts(path: &str) -> (App, &'static AtomicU32) {
    static RUNS: AtomicU32 = AtomicU32::new(0);
    static LED: Cell<bool> = Cell::new(false);

    let mut app = Sketch::new("counter");
    app.property("led", &LED);
    app.method("count", || _ = RUNS.fetch_add(1, Ordering::Relaxed));
    (app.start(SimPort::new(path)), &RUNS)
}

/// A call past the length of the queue is refused at once. The others run when the loop comes to them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_queue_refuses_a_call() {
    let path = "run_time_registry/sketch_full";
    let (app, runs) = sketch_that_counts(path);
    let _interrupt = Interrupt::start(poll);
    let bench = Bench::connect(path).await;
    let mut waiting = Vec::from_iter((0..CALLS).map(|_| Box::pin(bench.call("count", &[]))));
    for call in &mut waiting {
        // sent by its first poll
        assert!(call.now_or_never().is_none(), "nobody runs it");
    }
    let refused = bench.call("count", &[]).await;
    assert!(
        matches!(&refused, Err(Error::RemoteError(e)) if matches!(e.kind, ErrorKindOwned::Overloaded)),
        "{refused:?}"
    );
    assert_eq!(runs.load(Ordering::Relaxed), 0);
    assert!(app.run());
    assert_eq!(runs.load(Ordering::Relaxed), 4);
    for call in waiting {
        call.await.expect("it ran");
    }
}

/// A loop that never runs methods: the caller's own timeout ends the wait, everything else is served, and the method
/// runs when the loop comes to it after all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_loop_that_never_runs_methods() {
    let path = "run_time_registry/sketch_never";
    let (app, runs) = sketch_that_counts(path);
    let _interrupt = Interrupt::start(poll);
    let bench = Bench::connect(path).await;
    let call = bench.call("count", &[]).await;
    assert!(matches!(call, Err(Error::Timeout)), "{call:?}");
    assert_eq!(bench.read("led").await, "Bool(false)");
    assert_eq!(runs.load(Ordering::Relaxed), 0);
    assert!(app.run());
    assert_eq!(runs.load(Ordering::Relaxed), 1);
    assert_eq!(bench.read("led").await, "Bool(false)");
}

/// The calls of a client that disconnected take no room and don't run. The next client gets its own answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_caller_that_is_gone_is_forgotten() {
    let path = "run_time_registry/sketch_gone";
    let (app, runs) = sketch_that_counts(path);
    let _interrupt = Interrupt::start(poll);
    {
        let bench = Bench::connect(path).await;
        let mut calls = Vec::from_iter((0..CALLS).map(|_| Box::pin(bench.call("count", &[]))));
        for call in &mut calls {
            assert!(call.now_or_never().is_none(), "nobody runs it");
        }
        // sent after the calls, so they are in the queue
        assert_eq!(bench.read("led").await, "Bool(false)");
    }
    let bench = Bench::connect(path).await;
    assert_eq!(bench.read("led").await, "Bool(false)");
    assert!(app.run());
    assert_eq!(runs.load(Ordering::Relaxed), 0);
    let _loop = Interrupt::start(move || assert!(app.run(), "nothing else runs methods"));
    bench.call("count", &[]).await.expect("it runs");
    assert_eq!(runs.load(Ordering::Relaxed), 1);
}

/// A mistake reaches the person at the board as a number of blinks and the one at a client in words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mistake_is_the_only_property() {
    static A: Cell<bool> = Cell::new(false);

    let path = "run_time_registry/sketch_mistake";
    let port = SimPort::new(path);
    let mut app = Sketch::new("oven");
    app.property("led", &A);
    app.property("led", &A);
    let mistake = app.start(port).error().expect("two items of one name");
    assert_eq!(mistake.blinks(), 2);
    let _interrupt = Interrupt::start(poll);
    let bench = Bench::connect(path).await;
    assert!(
        bench
            .read("setup_error")
            .await
            .contains("two items are named `led`"),
        "the person sees what is wrong"
    );
}
