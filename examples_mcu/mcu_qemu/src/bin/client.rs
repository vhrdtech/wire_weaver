//! What a call of the blocking client for firmware (CLT-14) takes: the bootloader's client of `boot_api`, over
//! 64-byte packets, against the main board of `src/main_board.rs`.
//!
//! The first run talks to the main board and keeps its packets, the next ones read them again, so only the client is
//! counted. Each step is bracketed by `mark_start` / `mark_end` for `qemu_icount` and prints the stack it used below
//! `main`'s frame. A wrong answer fails the run. `examples_mcu/fw_budget --client` (`just client-budget`) runs it and
//! adds the flash.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[path = "../main_board.rs"]
mod main_board;
#[path = "../steps.rs"]
mod steps;

use boot_loader::{MESSAGE_LEN, MainMcu, link_config};
use core::fmt::Write;
use cortex_m_rt::{ExceptionFrame, entry, exception};
use cortex_m_semihosting::hio::HostStream;
use cortex_m_semihosting::{debug, hio};
use main_board::{CRC, IMAGE, Line};
use steps::{high_water, mark_end, mark_start, paint};
use ww_device::client::CallError;
use ww_device::client::blocking::Buffers;
use ww_si::Bytes;

/// The runs after the first, which are printed.
const RUNS: usize = 2;

type Client<'l, 'b> = MainMcu<'b, &'l Line, &'l Line>;

/// Prints what the steps took; nothing in the first run.
struct Bench {
    stdout: HostStream,
    steps: usize,
    run: Option<usize>,
}

impl Bench {
    /// Runs one step between the marks.
    fn step<R>(&mut self, label: &str, step: impl FnOnce() -> R) -> R {
        let Some(run) = self.run else {
            return step();
        };
        let top = paint();
        mark_start();
        let result = step();
        mark_end();
        let stack = high_water(top);
        let steps = self.steps;
        writeln!(self.stdout, "bracket={steps} {label} run={run} ops=1")
            .expect("semihosting write");
        writeln!(self.stdout, "stack {stack} {label}").expect("semihosting write");
        self.steps += 1;
        result
    }
}

fn token() -> u64 {
    0x5EED_0000_0000_0001
}

/// Connects and calls; the same in every run.
fn calls(bench: &mut Bench, line: &Line) {
    let mut buffers = Buffers::<MESSAGE_LEN>::new();
    let mut main: Client<'_, '_> = MainMcu::new(line, line, link_config(token), &mut buffers);
    bench
        .step("connect", || main.link().reconnect())
        .expect("the main board answers");

    let info = bench.step("info(), 13 B back", || main.info().blocking_call());
    let info = info.expect("info");
    assert_eq!((info.size.get() as usize, info.crc), (IMAGE.len(), CRC));

    for (label, len) in [
        ("read(), 16 B back, one packet", 16),
        ("read(), 128 B back, three packets", 128),
    ] {
        let chunk = bench.step(label, || {
            main.read(Bytes::new(0), Bytes::new(len)).blocking_call()
        });
        assert_eq!(chunk.expect("read").data.as_slice(), &IMAGE[..len as usize]);
    }

    let refused = bench.step("read(), its own error back", || {
        main.read(Bytes::new(5000), Bytes::new(16)).blocking_call()
    });
    assert!(matches!(
        refused,
        Err(CallError::Api(boot_api::ReadError::OutOfRange))
    ));
    bench
        .step("poll(), nothing to do", || main.link().poll())
        .expect("the link is up");
}

#[exception]
unsafe fn HardFault(_frame: &ExceptionFrame) -> ! {
    debug::exit(debug::EXIT_FAILURE);
    loop {}
}

#[entry]
fn main() -> ! {
    let mut stdout = hio::hstdout().expect("semihosting stdout");
    for (what, size) in [
        ("Buffers", size_of::<Buffers<MESSAGE_LEN>>()),
        ("the client", size_of::<Client<'_, '_>>()),
    ] {
        writeln!(stdout, "static {size} {what}").expect("semihosting write");
    }
    let line = Line::new();
    let mut bench = Bench {
        stdout,
        steps: 0,
        run: None,
    };
    calls(&mut bench, &line);
    mark_start();
    mark_end();
    for run in 0..RUNS {
        line.rewind();
        bench.run = Some(run);
        calls(&mut bench, &line);
    }
    writeln!(bench.stdout, "client: ok").expect("semihosting write");
    debug::exit(debug::EXIT_SUCCESS);
    loop {}
}
