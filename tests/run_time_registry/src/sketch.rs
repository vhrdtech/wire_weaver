//! A sketch: its API served by `ww_device`'s blocking server beside a loop that blocks.

use std::sync::atomic::{AtomicBool, Ordering};

use ww_sketch::units::{Celsius, Volts};
use ww_sketch::{Cell, Sketch, Trigger};

use crate::device::Bench;
use crate::sim_port::{Interrupt, SimPort};

/// What the interrupt of the board does.
fn poll() {
    assert!(ww_sketch::poll(), "nothing else polls the server");
}

/// Clients are served while the loop is stuck in a delay; the loop only takes the trigger afterwards. A poll inside a
/// callback finds the server busy and returns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_is_served_beside_a_blocked_loop() {
    static POLLED_INSIDE: AtomicBool = AtomicBool::new(true);
    // --8<-- [start:sketch]
    static SETPOINT: Cell<Celsius> = Cell::new(20.0);
    static SUPPLY: Cell<Volts> = Cell::new(3.3);
    static HOMING: Trigger = Trigger::new();

    let mut app = Sketch::new("oven");
    app.property("setpoint", &SETPOINT)
        .range(0.0..=100.0)
        .doc("Target of the oven.");
    app.property("supply", &SUPPLY).read_only();
    app.method("reset", || SETPOINT.set(20.0));
    app.trigger("home", &HOMING);
    // --8<-- [end:sketch]
    app.method("poll_inside", || {
        POLLED_INSIDE.store(ww_sketch::poll(), Ordering::Relaxed);
    });
    let path = "run_time_registry/sketch";
    let port = SimPort::new(path);
    assert!(!ww_sketch::poll(), "nothing runs before the start");
    assert_eq!(app.start(port), None);
    let interrupt = Interrupt::start(poll);

    // this task is the loop; from here to the end of the block it is in its delay
    {
        let bench = Bench::connect(path).await;
        assert_eq!(bench.read("setpoint").await, "20 °C");
        bench
            .write("setpoint", "Point { coord: q!(21.5 K) }")
            .await
            .expect("in range");
        assert_eq!(SETPOINT.get(), 21.5);
        assert_eq!(bench.read("supply").await, "3.3 V");
        bench.call("reset", &[]).await.expect("runs");
        assert_eq!(SETPOINT.get(), 20.0);
        bench.call("poll_inside", &[]).await.expect("runs");
        assert!(!POLLED_INSIDE.load(Ordering::Relaxed));
        bench.call("home", &[]).await.expect("runs");
    }
    assert!(HOMING.take());
    assert!(!HOMING.take());

    // a second client, after the first one is gone
    let bench = Bench::connect(path).await;
    assert_eq!(bench.read("setpoint").await, "20 °C");
    drop(bench);
    drop(interrupt);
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
    let mistake = app.start(port).expect("two items of one name");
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
