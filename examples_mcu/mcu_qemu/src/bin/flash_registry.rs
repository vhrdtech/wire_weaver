//! Flash of an API built at start (SRV-123): the registry of `src/registry_app.rs`, fed one request whose bytes are
//! opaque, as the `qemu-flash-*` servers of generated code are. Only for `thumbv6m-none-eabi`, whose critical section
//! this crate has.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[path = "../registry_app.rs"]
mod registry_app;
#[path = "../registry_sink.rs"]
mod registry_sink;

use core::hint::black_box;
use cortex_m_rt::entry;
use cortex_m_semihosting::debug;
use wire_weaver::CallContext;
use ww_registry::Instant;

#[entry]
fn main() -> ! {
    let mut app = registry_app::freeze(registry_app::register());
    let mut request = [0u8; 64];
    let mut scratch = [0u8; 128];
    let mut out = registry_sink::Sink::new();
    let request = black_box(&mut request[..]);
    let origin = black_box(CallContext::new(1));
    _ = black_box(app.process_request(&origin, request, &mut scratch, &mut out));
    black_box(app.runner().run());
    black_box(app.poll(Instant::from_millis(1), |_| true, &mut out));
    debug::exit(debug::EXIT_SUCCESS);
    loop {}
}
