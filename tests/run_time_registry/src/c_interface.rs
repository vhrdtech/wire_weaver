//! A firmware in C and an Arduino sketch, each compiled with the header a user gets, and a client on them.

use std::ffi::{c_ulong, c_void};
use std::ptr::null_mut;
use std::sync::Mutex;

use ww_device::blocking::PacketSink;
use ww_registry_c::{
    WW_BAD_LENGTH, WW_BAD_TEXT, WW_BUSY, WW_NULL, WW_OK, WW_PACKET_LEN_MAX, WW_WRONG_TIME, WwApp,
    WwSend, ww_doc, ww_method, ww_method_in_interrupt, ww_new, ww_poll, ww_property_bool,
    ww_property_f32, ww_range_f32, ww_received, ww_run, ww_start,
};
use ww_sketch::Port;

use crate::device::Bench;
use crate::sim_port::{Interrupt, SimPort};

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
