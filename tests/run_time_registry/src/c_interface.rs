//! A firmware in C and an Arduino sketch, each compiled with the header a user gets, and a client on them.

use std::ffi::{c_ulong, c_void};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};

use futures_util::FutureExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio_util::compat::TokioAsyncReadCompatExt;
use wire_weaver_client::in_process::{UdpAddr, UdpPort, udp_device};
use wire_weaver_client::ww_numeric::NumericValue;
use wire_weaver_client::ww_self::ValueOwned;
use wire_weaver_client::{ClientConfig, StreamOpener};
use ww_device::blocking::PacketSink;
use ww_device::udp::DatagramSocket;
use ww_quantity::DynQuantity;
use ww_registry_c::{
    WW_BAD_LENGTH, WW_BAD_TEXT, WW_BUSY, WW_DATAGRAM_LEN_MAX, WW_NULL, WW_OK, WW_PACKET_LEN_MAX,
    WW_WRONG_TIME, WwApp, WwSend, ww_doc, ww_is_connected, ww_method, ww_method_in_interrupt,
    ww_new, ww_poll, ww_property_bool, ww_property_f32, ww_range_f32, ww_received, ww_run,
    ww_start,
};
use ww_sketch::Port;

use crate::device::Bench;
use crate::sim_port::{Interrupt, SimPort};
use crate::streams::{observe, stream, until};

#[expect(
    improper_ctypes,
    reason = "an app is a pointer without a content for C"
)]
unsafe extern "C" {
    // c/oven.c
    fn oven_start(send: WwSend, context: *mut c_void, error: *mut u8) -> *mut WwApp;
    fn oven_setpoint() -> f32;
    fn oven_set_heater(is_on: bool);
    fn oven_polled_inside() -> u8;
    fn oven_run_inside() -> u8;
    // c/lab.c
    fn lab_start(medium: u8, send: WwSend, context: *mut c_void, error: *mut u8) -> *mut WwApp;
    fn lab_measured(celsius: f32);
    fn lab_dropped() -> u32;
    fn lab_misuse(send: WwSend) -> u32;
    // c/sketch.cpp
    fn sketch_setup();
    fn sketch_loop();
    fn sketch_error() -> u8;
}

/// The medium of the C code. It is one per test process.
static PORT: Mutex<Option<SimPort>> = Mutex::new(None);

/// Run `with` on the medium.
fn port<R>(with: impl FnOnce(&mut SimPort) -> R) -> R {
    let mut port = PORT.lock().expect("no test panics with it");
    with(port.as_mut().expect("the test put it there"))
}

/// The next packet of the client.
fn receive() -> Option<Vec<u8>> {
    port(|port| {
        let mut packet = [0; WW_PACKET_LEN_MAX];
        let len = port
            .is_connected()
            .then(|| port.read_packet(&mut packet))??;
        Some(packet[..len].to_vec())
    })
}

/// The app of the C firmware, for the interrupt.
#[derive(Clone, Copy)]
struct Handle(*mut WwApp);

// SAFETY: the header allows calls for one app from several contexts
unsafe impl Send for Handle {}

impl Handle {
    fn pointer(&self) -> *mut WwApp {
        self.0
    }
}

fn now_us() -> u64 {
    port(|port| port.now().as_micros())
}

extern "C" fn send(_context: *mut c_void, packet: *const u8, len: usize) -> bool {
    // SAFETY: the header says that `packet` has `len` bytes
    let packet = unsafe { core::slice::from_raw_parts(packet, len) };
    port(|port| port.write_packet(packet)).is_ok()
}

#[unsafe(no_mangle)]
extern "C" fn sim_send(packet: *const u8, len: usize) -> bool {
    send(null_mut(), packet, len)
}

#[unsafe(no_mangle)]
extern "C" fn sim_receive(packet: *mut u8) -> usize {
    let received = receive().unwrap_or_default();
    // SAFETY: the library gives room for the longest packet
    unsafe { packet.copy_from_nonoverlapping(received.as_ptr(), received.len()) };
    received.len()
}

#[unsafe(no_mangle)]
extern "C" fn micros() -> c_ulong {
    now_us()
}

#[unsafe(no_mangle)]
extern "C" fn millis() -> c_ulong {
    now_us() / 1000
}

/// A C program registers its variables and functions, and a client uses them. The method in the interrupt runs beside
/// a stuck loop, the other in the loop. A poll inside the first and a run inside the second find the app busy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_uses_a_firmware_in_c() {
    let path = "run_time_registry/oven_c";
    *PORT.lock().expect("no test panics with it") = Some(SimPort::new(path));
    let mut error = u8::MAX;
    // SAFETY: a function of the test's C code; the app it gives is only used through the C interface
    let app = Handle(unsafe { oven_start(send, null_mut(), &mut error) });
    assert_eq!(error, WW_OK);
    let _interrupt = Interrupt::start(move || {
        let app = app.pointer();
        while let Some(packet) = receive() {
            // SAFETY: the app of `ww_new` and a packet with its length
            let code = unsafe { ww_received(app, packet.as_ptr(), packet.len(), now_us()) };
            assert_eq!(code, WW_OK);
        }
        // SAFETY: the app of `ww_new`
        assert_eq!(unsafe { ww_poll(app, now_us()) }, WW_OK);
    });

    let bench = Bench::connect(path).await;
    assert_eq!(bench.read("setpoint").await, "20 °C");
    let warmer = "Point { coord: q!(21.5 K) }";
    bench.write("setpoint", warmer).await.expect("in range");
    // SAFETY: functions of the test's C code without conditions
    assert_eq!(unsafe { oven_setpoint() }, 21.5);
    // SAFETY: as above
    unsafe { oven_set_heater(true) };
    assert_eq!(bench.read("heater").await, "Bool(true)");
    bench.call("stop", &[]).await.expect("runs");
    assert_eq!(bench.read("heater").await, "Bool(false)");
    // SAFETY: the app of `ww_new`
    let _loop = Interrupt::start(move || assert_eq!(unsafe { ww_run(app.pointer()) }, WW_OK));
    bench.call("reset", &[]).await.expect("runs");
    assert_eq!(bench.read("setpoint").await, "20 °C");
    // SAFETY: as above
    assert_eq!(unsafe { oven_polled_inside() }, WW_BUSY);
    // SAFETY: as above
    assert_eq!(unsafe { oven_run_inside() }, WW_BUSY);
}

/// The Arduino library: `setup()` and `loop()` of a sketch, and a client that uses it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_uses_an_arduino_sketch() {
    let path = "run_time_registry/sketch_arduino";
    *PORT.lock().expect("no test panics with it") = Some(SimPort::new(path));
    // SAFETY: functions of the test's C++ code; the sketch runs in one thread at a time
    unsafe {
        sketch_setup();
        assert_eq!(sketch_error(), WW_OK);
    }
    // SAFETY: as above
    let _loop = Interrupt::start(|| unsafe { sketch_loop() });

    let bench = Bench::connect(path).await;
    assert_eq!(bench.read("supply").await, "3.3 V");
    bench.call("toggle", &[]).await.expect("runs");
    assert_eq!(bench.read("led").await, "Bool(true)");
    // it runs until the PC writes `go`, which reaches the sketch through the delay() of the method
    let go = async {
        while bench.read("running").await != "Bool(true)" {}
        bench.write("go", "true").await.expect("no range");
    };
    let (home, ()) = tokio::join!(bench.call("home", &[]), go);
    home.expect("it ran");
    assert_eq!(bench.read("running").await, "Bool(false)");
}

/// A storage as `WW_STORAGE` makes it, that lives as long as the test process.
fn storage(words: usize) -> &'static mut [u64] {
    Vec::leak(vec![0; words])
}

/// An app with room for `items` items.
fn app(items: usize) -> *mut WwApp {
    let memory = storage(1024);
    let len = size_of_val(memory);
    // SAFETY: the memory is leaked and used by nothing else
    unsafe { ww_new(memory.as_mut_ptr().cast(), len, items, c"oven".as_ptr()) }
}

/// Every misuse gives a number and leaves the app as it was.
#[test]
fn misuse_gives_an_error() {
    extern "C" fn run(_context: *mut c_void) {}
    let not_text = c"\xff";
    let value: &'static mut f32 = Box::leak(Box::new(0.0));
    let value: *mut f32 = value;
    let memory = storage(16);
    // SAFETY: every pointer is null, or one its function asks for
    unsafe {
        let start = memory.as_mut_ptr().cast::<c_void>();
        assert!(ww_new(null_mut(), 4096, 1, c"a".as_ptr()).is_null());
        assert!(ww_new(start, 128, 1, c"a".as_ptr()).is_null(), "too short");
        assert!(ww_new(start, 128, usize::MAX, c"a".as_ptr()).is_null());
        assert!(ww_new(start.byte_add(1), 127, 1, c"a".as_ptr()).is_null());
        assert!(ww_new(start, 128, 1, core::ptr::null()).is_null());

        let volt = c"V".as_ptr();
        assert_eq!(ww_property_f32(null_mut(), volt, value, volt), WW_NULL);
        let one = app(1);
        assert!(!one.is_null());
        let name = c"supply".as_ptr();
        assert_eq!(
            ww_property_f32(one, core::ptr::null(), value, volt),
            WW_NULL
        );
        assert_eq!(ww_property_f32(one, name, null_mut(), volt), WW_NULL);
        assert_eq!(ww_property_bool(one, name, null_mut()), WW_NULL);
        assert_eq!(ww_method(one, name, None, null_mut()), WW_NULL);
        assert_eq!(
            ww_property_f32(one, not_text.as_ptr(), value, volt),
            WW_BAD_TEXT
        );
        assert_eq!(ww_doc(one, not_text.as_ptr()), WW_BAD_TEXT);
        assert_eq!(ww_method_in_interrupt(one, name, None, null_mut()), WW_NULL);
        assert_eq!(ww_poll(one, 0), WW_WRONG_TIME);
        assert_eq!(ww_run(one), WW_WRONG_TIME);
        assert_eq!(ww_run(null_mut()), WW_NULL);
        assert_eq!(ww_start(one, None, null_mut()), WW_NULL);

        // nothing of the above counts as an item or a mistake
        assert_eq!(ww_property_f32(one, name, value, volt), WW_OK);
        assert_eq!(ww_method(one, c"reset".as_ptr(), Some(run), null_mut()), 1);
        assert_eq!(ww_doc(one, c"text".as_ptr()), 1, "the first mistake stays");

        let codes = [
            (c"supply", c"V", 1.0, 0.0, 4),
            (c"Supply", c"V", 0.0, 1.0, 3),
            (c"supply", c"furlong", 0.0, 1.0, 6),
        ];
        for (name, unit, min, max, code) in codes {
            let app = app(2);
            ww_property_f32(app, name.as_ptr(), value, unit.as_ptr());
            assert_eq!(ww_range_f32(app, min, max), code, "{name:?} in {unit:?}");
        }
        let two = app(2);
        assert_eq!(ww_property_f32(two, name, value, volt), WW_OK);
        assert_eq!(ww_property_f32(two, name, value, volt), 2);
        assert_eq!(ww_start(two, Some(never_sent), null_mut()), 2);
        assert_eq!(ww_start(two, Some(never_sent), null_mut()), WW_WRONG_TIME);
        assert_eq!(ww_property_f32(two, name, value, volt), WW_WRONG_TIME);
        let packet = [0; WW_PACKET_LEN_MAX + 1];
        assert_eq!(
            ww_received(two, packet.as_ptr(), packet.len(), 0),
            WW_BAD_LENGTH
        );
        assert_eq!(ww_received(two, core::ptr::null(), 1, 0), WW_NULL);
        assert_eq!(
            ww_received(two, packet.as_ptr(), WW_PACKET_LEN_MAX, 0),
            WW_OK
        );
        assert_eq!(ww_poll(two, 1), WW_OK);
    }
}

extern "C" fn never_sent(_context: *mut c_void, _packet: *const u8, _len: usize) -> bool {
    false
}

/// The firmware's end of the medium of `lab.c`.
trait Wire: Send {
    /// What the client sent since the last call, at most one packet of a medium that has them.
    fn receive(&mut self, is_connected: bool) -> Option<Vec<u8>>;

    fn send(&mut self, bytes: &[u8]) -> bool;
}

impl Wire for SimPort {
    fn receive(&mut self, _is_connected: bool) -> Option<Vec<u8>> {
        let mut packet = [0; WW_PACKET_LEN_MAX];
        let len = self
            .is_connected()
            .then(|| self.read_packet(&mut packet))??;
        Some(packet[..len].to_vec())
    }

    fn send(&mut self, bytes: &[u8]) -> bool {
        self.write_packet(bytes).is_ok()
    }
}

/// A serial line, connected when the client opens it. Its reads end in the middle of packets.
#[derive(Clone, Default)]
struct SerialLine(Arc<Mutex<Option<DuplexStream>>>);

impl Wire for SerialLine {
    fn receive(&mut self, _is_connected: bool) -> Option<Vec<u8>> {
        let mut line = self.0.lock().expect("nothing panics with it");
        let mut piece = [0; 7];
        let read = line.as_mut()?.read(&mut piece).now_or_never()?;
        match read.expect("a pipe") {
            0 => None,
            len => Some(piece[..len].to_vec()),
        }
    }

    fn send(&mut self, bytes: &[u8]) -> bool {
        let mut line = self.0.lock().expect("nothing panics with it");
        let written = line
            .as_mut()
            .and_then(|line| line.write_all(bytes).now_or_never());
        matches!(written, Some(Ok(())))
    }
}

/// A UDP socket, used as the header asks for.
struct Socket {
    port: UdpPort,
    client: Option<UdpAddr>,
}

impl Wire for Socket {
    fn receive(&mut self, is_connected: bool) -> Option<Vec<u8>> {
        let mut datagram = vec![0; WW_DATAGRAM_LEN_MAX];
        loop {
            let received = self.port.recv_from(&mut datagram).now_or_never()?;
            let (len, from) = received.expect("the socket is open");
            if !is_connected || self.client == Some(from) {
                self.client = Some(from);
                datagram.truncate(len);
                return Some(datagram);
            }
        }
    }

    fn send(&mut self, bytes: &[u8]) -> bool {
        let sent = self
            .client
            .and_then(|client| self.port.send_to(bytes, client).now_or_never());
        // with nobody to send to it is lost, as over UDP
        !matches!(sent, Some(Err(_)))
    }
}

/// The medium of `lab.c`. It is one per test process.
static WIRE: Mutex<Option<Box<dyn Wire>>> = Mutex::new(None);

fn wire<R>(with: impl FnOnce(&mut dyn Wire) -> R) -> R {
    let mut wire = WIRE.lock().expect("no test panics with it");
    with(wire.as_mut().expect("the test put it there").as_mut())
}

extern "C" fn wire_send(_context: *mut c_void, bytes: *const u8, len: usize) -> bool {
    // SAFETY: the header says that `bytes` has `len` bytes
    let bytes = unsafe { core::slice::from_raw_parts(bytes, len) };
    wire(|wire| wire.send(bytes))
}

/// Every kind of item of `lab.c`, used by a client of `config` over `medium`, the number of a start call.
async fn a_client_uses_the_lab(medium: u8, end: impl Wire + 'static, config: ClientConfig) {
    *WIRE.lock().expect("no test panics with it") = Some(Box::new(end));
    let mut error = u8::MAX;
    // SAFETY: a function of the test's C code; the app it gives is only used through the C interface
    let app = Handle(unsafe { lab_start(medium, wire_send, null_mut(), &mut error) });
    assert_eq!(error, WW_OK);
    let since = std::time::Instant::now();
    let now_us = move || u64::try_from(since.elapsed().as_micros()).expect("a test is short");
    let _interrupt = Interrupt::start(move || {
        let app = app.pointer();
        // SAFETY: the app of `ww_new`, and bytes with their length
        unsafe {
            while let Some(bytes) = wire(|wire| wire.receive(ww_is_connected(app))) {
                assert_eq!(
                    ww_received(app, bytes.as_ptr(), bytes.len(), now_us()),
                    WW_OK
                );
            }
            assert_eq!(ww_poll(app, now_us()), WW_OK);
        }
    });
    // SAFETY: the app of `ww_new`
    let _loop = Interrupt::start(move || assert_eq!(unsafe { ww_run(app.pointer()) }, WW_OK));

    let bench = Bench::connect_with(config).await;
    for (name, before, text, after) in [
        ("period", "500 ms", "q!(20 ms)", "20 ms"),
        (
            "count",
            "Numeric(U32(7))",
            "4000000000",
            "Numeric(U32(4000000000))",
        ),
        ("trim", "-3", "q!(-10)", "-10"),
        (
            "offset",
            "Numeric(I64(-5000000000))",
            "1",
            "Numeric(I64(1))",
        ),
        ("gain", "1.5", "q!(2.25)", "2.25"),
        (
            "label",
            "String(\"bench\")",
            "\"seven.7\"",
            "String(\"seven.7\")",
        ),
    ] {
        assert_eq!(bench.read(name).await, before, "{name}");
        bench.write(name, text).await.expect("a value in its range");
        assert_eq!(bench.read(name).await, after, "{name}");
    }
    // SAFETY: the app of `ww_new`
    assert!(unsafe { ww_is_connected(app.pointer()) });
    assert_eq!(bench.read("uptime").await, "Numeric(U64(1099511627776))");
    bench.write("mode", "Mode::Hold").await.expect("a mode");

    let step = bench.call("move_to", &["q!(10 mm)", "4"]).await;
    let step = format!("{:?}", step.expect("in range"));
    assert!(step.contains("2.5"), "{step}");
    let refused = format!("{:?}", bench.call("move_to", &["q!(101 mm)", "4"]).await);
    assert!(refused.contains("the axis ends at 100 mm"), "{refused}");
    let greeting = bench.call("greet", &["\"Ann\""]).await.expect("it runs");
    assert_eq!(format!("{greeting:?}"), "Some(String(\"hello Ann\"))");
    let mode = bench.call("next_mode", &["Mode::Heat"]).await;
    let mode = mode.expect("it runs").expect("a mode");
    assert_eq!(format!("{mode:?}"), bench.read("mode").await);

    let mut temperature = stream(&bench, "temperature", None).await;
    for (celsius, expected) in [(21.5, "21.5 °C"), (22.0, "22 °C")] {
        // SAFETY: a function of the test's C code without conditions
        unsafe { lab_measured(celsius) };
        let item = temperature.recv().await.expect("an item");
        let item = DynQuantity::from_value(&item, temperature.ty(), bench.root().bundle());
        assert_eq!(item.expect("a unit").to_string(), expected);
    }
    // SAFETY: as above
    assert_eq!(unsafe { lab_dropped() }, 0);

    // what the firmware or another client changes reaches an observer
    let mut observer = observe(&bench).await;
    bench.write("count", "8").await.expect("no range");
    until(
        &mut observer,
        "count",
        &ValueOwned::Numeric(NumericValue::U32(8)),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_uses_every_type_over_usb() {
    let path = "run_time_registry/lab_usb";
    let config = ClientConfig::new().in_process_path(path.to_owned());
    a_client_uses_the_lab(0, SimPort::new(path), config).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_uses_every_type_over_a_serial_line() {
    let line = SerialLine::default();
    let opened = line.clone();
    let opener = StreamOpener::new("lab", move || {
        let opened = opened.clone();
        async move {
            let (client, device) = duplex(4096);
            *opened.0.lock().expect("nothing panics with it") = Some(device);
            Ok(client.compat())
        }
    });
    a_client_uses_the_lab(1, line, ClientConfig::new().uart_stream(opener)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_uses_every_type_over_udp() {
    let path = "run_time_registry/lab_udp";
    let socket = Socket {
        port: udp_device(path),
        client: None,
    };
    let config = ClientConfig::new().in_process_path(path.to_owned());
    a_client_uses_the_lab(2, socket, config).await;
}

/// Every misuse from C gives its number: `lab.c` lists them.
#[test]
fn misuse_from_c_gives_an_error() {
    // SAFETY: a function of the test's C code
    let line = unsafe { lab_misuse(never_sent) };
    assert_eq!(line, 0, "c/lab.c:{line} got another number");
}
