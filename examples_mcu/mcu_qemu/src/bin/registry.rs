//! An API built at start (SRV-123): what the registry of `src/registry_app.rs` takes.
//!
//! Each step is bracketed by `mark_start` / `mark_end` for `qemu_icount`: the empty calibration pair, then registering
//! the items, `freeze` (writes the model twice and hashes it), a read and a write of `setpoint`, a call of
//! `add_cycles` in three steps (the poll takes it, the loop runs it, the next poll sends its reply), `introspect` (sends
//! the whole model), and the live values: a poll while nobody watches, opening the stream, a push of one item, a poll
//! that sends a batch of 10 `f32`, observing `temperature`, a poll that sends its change, one with nothing to send, and observing all 8 properties.
//! Each step prints its stack high-water mark below `main`'s frame, measured by painting the stack below it.
//!
//! Only for `thumbv6m-none-eabi`, whose critical section this crate has; QEMU's Cortex-M3 runs its code.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[path = "../registry_app.rs"]
mod registry_app;
#[path = "../registry_sink.rs"]
mod registry_sink;

use core::fmt::Write;
use core::hint::black_box;
use cortex_m_rt::{ExceptionFrame, entry, exception};
use cortex_m_semihosting::{debug, hio};
use registry_app::AppStorage;
use registry_sink::Sink;
use wire_weaver::CallContext;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::UVlq32Backfill;
use wire_weaver::shrink_wrap::ref_box::RefBox;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_client_server::observe::{ObserveEntry, ObserveMode, ObserveRequest};
use ww_client_server::{PathKind, Priority, Request, RequestKind, ResourceIndex, resource_path};
use ww_registry::{Frozen, Instant, Registry, Runner};
use ww_si::Micros;

/// Bytes of stack painted below `main`'s frame before each measured step: more than any step here takes.
const PAINT_BYTES: usize = 16 * 1024;
/// The paint pattern.
const PAINT: u32 = 0xA5A5_A5A5;

/// Paints [PAINT_BYTES] below the caller's stack pointer and returns that stack pointer.
#[inline(never)]
fn paint() -> usize {
    let top = cortex_m::register::msp::read() as usize;
    // this function's own frame sits right below `top`: left alone
    for addr in (top - PAINT_BYTES..top - 64).step_by(4) {
        // SAFETY: free stack below the live frames (64 KB of RAM, the bench's frames take a few KB), written
        // before the measured step uses it
        unsafe { (addr as *mut u32).write_volatile(PAINT) }
    }
    top
}

/// Bytes below `top` written since [paint]: the deepest stack of the steps in between.
#[inline(never)]
fn high_water(top: usize) -> usize {
    let mut addr = top - PAINT_BYTES;
    // SAFETY: the same painted range as in `paint`
    while addr < top && unsafe { (addr as *const u32).read_volatile() } == PAINT {
        addr += 4;
    }
    top - addr
}

#[inline(never)]
fn mark_start() {
    // SAFETY: a `nop` touches no memory, stack or flags
    unsafe { core::arch::asm!("nop", options(nostack, preserves_flags)) }
}

#[inline(never)]
fn mark_end() {
    // SAFETY: two `nop`s touch no memory, stack or flags
    unsafe { core::arch::asm!("nop", "nop", options(nostack, preserves_flags)) }
}

#[exception]
unsafe fn HardFault(_frame: &ExceptionFrame) -> ! {
    debug::exit(debug::EXIT_FAILURE);
    loop {}
}

/// Run `step` between the marks and give its result and the stack it used.
#[inline(always)]
fn measured<T>(step: impl FnOnce() -> T) -> (T, usize) {
    let top = paint();
    mark_start();
    let result = step();
    mark_end();
    (result, high_water(top))
}

/// Serve one request of `kind` to the item `id` and print what it took.
#[inline(never)]
fn serve(app: &mut Frozen, name: &str, id: u32, kind: RequestKind<'_>) {
    let path = resource_path([id]);
    let nothing: [ResourceIndex; 0] = [];
    let request = Request {
        seq: UVlq32Backfill(7),
        priority: Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: match kind {
            RequestKind::Introspect | RequestKind::Observe { .. } => PathKind::absolute(&nothing),
            _ => PathKind::absolute(&path),
        },
        kind,
    };
    let mut bytes = [0u8; 128];
    let bytes = request.to_ww_bytes(&mut bytes).expect("fits");
    let mut scratch = [0u8; 128];
    let mut sink = Sink::new();
    let (reply, stack) = measured(|| {
        let origin = CallContext::new(7);
        let reply = app.process_request(&origin, black_box(bytes), &mut scratch, &mut sink);
        reply.map_or(0, |reply| black_box(reply).len())
    });
    let mut stdout = hio::hstdout().expect("semihosting stdout");
    let sent = sink.bytes;
    writeln!(
        stdout,
        "{name}: stack {stack} B, reply {reply} B, events {sent} B"
    )
    .expect("semihosting write");
}

/// The loop's step, with a frame of its own.
#[inline(never)]
fn run(runner: Runner) -> bool {
    runner.run()
}

/// The next poll's, too.
#[inline(never)]
fn poll(app: &mut Frozen, ms: u64, sink: &mut Sink) -> bool {
    app.poll(Instant::from_millis(ms), |_| true, sink)
}

/// Poll at `ms` and print what it took.
#[inline(never)]
fn polled(app: &mut Frozen, name: &str, ms: u64) {
    let mut sink = Sink::new();
    let (has_sent, stack) = measured(|| poll(app, ms, &mut sink));
    let sent = sink.bytes;
    let mut stdout = hio::hstdout().expect("semihosting stdout");
    writeln!(
        stdout,
        "{name}: stack {stack} B, sent {has_sent}, events {sent} B"
    )
    .expect("semihosting write");
}

/// The live values: a stream of 10 items in a batch and an observed property.
#[inline(never)]
fn live_values(app: &mut Frozen) {
    let mut stdout = hio::hstdout().expect("semihosting stdout");
    polled(app, "poll unwatched", 2);
    serve(
        app,
        "open stream",
        10,
        RequestKind::StreamOpen {
            resume: None,
            max_age: None,
            raw: false,
            args: TailBytes(&[]),
        },
    );
    let (is_queued, stack) = measured(|| registry_app::SAMPLES.push(black_box(20.0)));
    writeln!(stdout, "push: stack {stack} B, queued {is_queued}").expect("semihosting write");
    for _ in 1..10 {
        registry_app::SAMPLES.push(21.0);
    }
    polled(app, "poll batch", 20);
    let entries = [ObserveEntry {
        index: ResourceIndex::new(UNib32(1)),
        mode: ObserveMode::OnChange {
            min: Micros::new(UNib32(1_000)),
        },
    }];
    let request = ObserveRequest {
        entries: RefVec::Slice { slice: &entries },
        patch: false,
        budget: None,
    };
    let cfg = RefBox::new(&request);
    serve(app, "observe", 0, RequestKind::Observe { cfg });
    // the value of the start
    poll(app, 21, &mut Sink::new());
    registry_app::TEMPERATURE.set(22.5);
    polled(app, "poll update", 30);
    polled(app, "poll watched", 31);
    let entries: [_; 8] = core::array::from_fn(|id| ObserveEntry {
        index: ResourceIndex::new(UNib32(id as u32)),
        ..entries[0].clone()
    });
    let request = ObserveRequest {
        entries: RefVec::Slice { slice: &entries },
        ..request
    };
    let cfg = RefBox::new(&request);
    serve(app, "observe 8", 0, RequestKind::Observe { cfg });
}

#[entry]
fn main() -> ! {
    let mut stdout = hio::hstdout().expect("semihosting stdout");
    mark_start();
    mark_end();
    let (app, stack) = measured(|| black_box(registry_app::register()));
    writeln!(
        stdout,
        "register: stack {stack} B, error {:?}",
        app.error().is_some()
    )
    .expect("semihosting write");
    let (mut app, stack) = measured(|| black_box(registry_app::freeze(app)));
    writeln!(
        stdout,
        "freeze: stack {stack} B, error {:?}",
        app.error().is_some()
    )
    .expect("semihosting write");
    writeln!(
        stdout,
        "RAM: storage {} B, of it model {} B in use; Registry {} B, Frozen {} B",
        size_of::<AppStorage>(),
        app.model_len(),
        size_of::<Registry>(),
        size_of::<Frozen>(),
    )
    .expect("semihosting write");
    let mut value = [0u8; 4];
    let value = 80.0f32.to_ww_bytes(&mut value).expect("fits");
    let mut more = [0u8; 4];
    let more = 5u32.to_ww_bytes(&mut more).expect("fits");
    serve(&mut app, "read", 0, RequestKind::Read);
    serve(
        &mut app,
        "write",
        0,
        RequestKind::Write {
            data: TailBytes(value),
        },
    );
    serve(
        &mut app,
        "call",
        9,
        RequestKind::Call {
            args: TailBytes(more),
        },
    );
    let runner = app.runner();
    let ((), stack) = measured(|| _ = black_box(run(runner)));
    writeln!(stdout, "run: stack {stack} B").expect("semihosting write");
    polled(&mut app, "reply", 1);
    serve(&mut app, "introspect", 0, RequestKind::Introspect);
    live_values(&mut app);
    debug::exit(debug::EXIT_SUCCESS);
    loop {}
}
