//! A sketch: its API served by `ww_device`'s blocking server beside a loop that blocks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use futures_util::FutureExt;
use wire_weaver_client::in_process::{Disconnected, UsbSink, UsbSource, usb_device};
use ww_device::{Instant, PacketSink as _, PacketSource as _, blocking};
use ww_link::UsbFraming;
use ww_sketch::units::{Celsius, Volts};
use ww_sketch::{Cell, Home, PACKET_LEN_MAX, Port, Sketch, Trigger};

use crate::device::Bench;

/// A USB device in this process, driven without waiting.
struct SimPort {
    sink: UsbSink,
    source: UsbSource,
    is_connected: bool,
    since: std::time::Instant,
}

impl SimPort {
    fn new(path: &str) -> Self {
        let (sink, source) = usb_device(path, PACKET_LEN_MAX);
        SimPort {
            sink,
            source,
            is_connected: false,
            since: std::time::Instant::now(),
        }
    }
}

impl blocking::PacketSink for SimPort {
    type Error = Disconnected;
    type Framing = UsbFraming;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), Disconnected> {
        let write = self.sink.write_packet(packet).now_or_never();
        write.expect("the simulated endpoint always takes a packet")
    }
}

impl Port for SimPort {
    fn now(&mut self) -> Instant {
        let elapsed = self.since.elapsed().as_micros();
        Instant::from_micros(elapsed.try_into().expect("a test is short"))
    }

    fn is_connected(&mut self) -> bool {
        self.is_connected |= self.source.wait_connected().now_or_never().is_some();
        self.is_connected
    }

    fn read_packet(&mut self, packet: &mut [u8; PACKET_LEN_MAX]) -> Option<usize> {
        match self.source.read_packet(packet).now_or_never()? {
            Ok((len, ())) => Some(len),
            Err(Disconnected) => {
                self.is_connected = false;
                None
            }
        }
    }

    fn home() -> &'static Home<Self> {
        static HOME: Home<SimPort> = Home::new();
        &HOME
    }
}

/// The interrupt: polls the server every millisecond until it is dropped.
struct Interrupt(Option<(mpsc::Sender<()>, std::thread::JoinHandle<()>)>);

impl Interrupt {
    fn start() -> Self {
        let (stop, stopped) = mpsc::channel();
        let tick = Duration::from_millis(1);
        let thread = std::thread::spawn(move || {
            while stopped.recv_timeout(tick) == Err(mpsc::RecvTimeoutError::Timeout) {
                assert!(ww_sketch::poll(), "nothing else polls the server");
            }
        });
        Interrupt(Some((stop, thread)))
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.0.take() {
            drop(stop);
            if thread.join().is_err() && !std::thread::panicking() {
                panic!("the interrupt panicked");
            }
        }
    }
}

/// Clients are served while the loop is stuck in a delay; the loop only takes the trigger afterwards. A poll inside a
/// callback finds the server busy and returns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_is_served_beside_a_blocked_loop() {
    static SETPOINT: Cell<Celsius> = Cell::new(20.0);
    static SUPPLY: Cell<Volts> = Cell::new(3.3);
    static HOMING: Trigger = Trigger::new();
    static POLLED_INSIDE: AtomicBool = AtomicBool::new(true);

    let path = "run_time_registry/sketch";
    let port = SimPort::new(path);
    let mut app = Sketch::new("oven");
    app.property("setpoint", &SETPOINT)
        .range(0.0..=100.0)
        .doc("Target of the oven.");
    app.property("supply", &SUPPLY).read_only();
    app.method("reset", || {
        POLLED_INSIDE.store(ww_sketch::poll(), Ordering::Relaxed);
        SETPOINT.set(20.0);
    });
    app.trigger("home", &HOMING);
    assert!(!ww_sketch::poll(), "nothing runs before the start");
    assert_eq!(app.start(port), None);
    let interrupt = Interrupt::start();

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
    let _interrupt = Interrupt::start();
    let bench = Bench::connect(path).await;
    assert!(
        bench
            .read("setup_error")
            .await
            .contains("two items are named `led`"),
        "the person sees what is wrong"
    );
}
