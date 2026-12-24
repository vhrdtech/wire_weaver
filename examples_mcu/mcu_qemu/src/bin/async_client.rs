//! What a call of the async client for firmware (CLT-14) takes: `boot_api` over 64-byte packets, against the main board
//! of `src/main_board.rs`, with the loop and the caller as two tasks.
//!
//! As in `qemu-client`, the first run talks to the main board and keeps its packets, the next ones read them again, so
//! only the client is counted, with the polls of both tasks. Each step is bracketed by `mark_start` / `mark_end` for
//! `qemu_icount` and prints the stack it used below `main`'s frame. A wrong answer fails the run.
//! `examples_mcu/fw_budget --client` (`just client-budget`) runs it.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[path = "../async_exec.rs"]
mod async_exec;
#[path = "../main_board.rs"]
mod main_board;
#[path = "../steps.rs"]
mod steps;

use async_exec::{Flag, Time};
use core::cell::RefCell;
use core::fmt::Write;
use core::future::{Future, poll_fn};
use core::pin::{Pin, pin};
use core::task::{Poll, Waker};
use cortex_m_rt::{ExceptionFrame, entry, exception};
use cortex_m_semihosting::hio::HostStream;
use cortex_m_semihosting::{debug, hio};
use main_board::{CRC, IMAGE, Line};
use steps::{high_water, mark_end, mark_start, paint};
use ww_device::blocking::PacketSink as _;
use ww_device::client::blocking::{Clock as _, PacketSource as _};
use ww_device::client::{CallError, Client, LINK_MESSAGE_LEN_MAX, Peer};
use ww_device::{FramedRx, FramedTx, RxBuffer};
use ww_link::UsbFraming;
use ww_si::Bytes;

mod client {
    wire_weaver::ww_codegen!(
        boot_api :: Images for MainMcu,
        client = "embedded", use_async = true,
    );
}
use client::{MainMcu, SLOT_LEN, link_config};

/// The runs after the first, which are printed.
const RUNS: usize = 2;
const PACKET_LEN: usize = 64;
const SLOTS: usize = 4;

type Main = Peer<SLOTS, SLOT_LEN, Time>;

static MAIN: Main = Peer::with_clock(Time);
static LOOP: Flag = Flag::new();
static CALLER: Flag = Flag::new();

/// The client's end of the line.
struct End<'l> {
    line: &'l Line,
    /// Who waits for a packet, which comes after one was sent.
    reader: &'l RefCell<Option<Waker>>,
}

impl ww_device::PacketSink for End<'_> {
    type Error = ();
    type Framing = UsbFraming;
    type Key = ();

    fn switch_to(&mut self, (): ()) {}

    async fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
        self.line.write_packet(packet)?;
        if let Some(reader) = self.reader.borrow_mut().take() {
            reader.wake();
        }
        Ok(())
    }
}

impl ww_device::PacketSource for End<'_> {
    type Error = ();
    type Framing = UsbFraming;
    type Key = ();

    fn max_packet_len(&self) -> usize {
        PACKET_LEN
    }

    async fn read_packet(&mut self, buf: &mut [u8]) -> Result<(usize, ()), ()> {
        poll_fn(|cx| {
            if let Some(len) = self.line.read_packet(buf)? {
                return Poll::Ready(Ok((len, ())));
            }
            *self.reader.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    async fn wait_connected(&mut self) {}
}

/// Runs steps next to the loop, and prints what they took; nothing in the first run.
struct Bench<'l, L> {
    stdout: HostStream,
    client_loop: Pin<&'l mut L>,
    line: &'l Line,
    reader: &'l RefCell<Option<Waker>>,
    steps: usize,
    run: Option<usize>,
}

impl<L: Future> Bench<'_, L> {
    /// Polls both tasks until the step is done.
    #[inline(always)]
    fn finish<F: Future>(&mut self, mut step: Pin<&mut F>) -> F::Output {
        CALLER.wake();
        loop {
            let caller = CALLER.poll(step.as_mut());
            if let Some(Poll::Ready(result)) = caller {
                return result;
            }
            let client_loop = LOOP.poll(self.client_loop.as_mut());
            if caller.is_none() && client_loop.is_none() {
                self.line.idle();
                Time.set(self.line.now());
                // the main board may have sent by itself
                if let Some(reader) = self.reader.borrow_mut().take() {
                    reader.wake();
                }
            }
        }
    }

    /// Runs one step between the marks.
    fn step<F: Future>(&mut self, label: &str, step: F) -> F::Output {
        let step = pin!(step);
        let Some(run) = self.run else {
            return self.finish(step);
        };
        let top = paint();
        mark_start();
        let result = self.finish(step);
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
#[inline(never)]
fn calls(stdout: HostStream, line: &Line, run: Option<usize>, steps: usize) -> usize {
    let (mut frame, mut scratch) = ([0; PACKET_LEN], [0; LINK_MESSAGE_LEN_MAX]);
    let mut rx = RxBuffer::<PACKET_LEN, SLOT_LEN>::new();
    let reader = RefCell::new(None);
    let end = || End {
        line,
        reader: &reader,
    };
    let mut client = Client::new(
        FramedTx::new(end(), &mut frame),
        FramedRx::new(end(), rx.assembly_buf(PACKET_LEN)),
        Time,
        &mut scratch,
        [MAIN.on_line(link_config(token))],
    );
    let client_loop = pin!(client.run());
    LOOP.wake();
    let mut bench = Bench {
        stdout,
        client_loop,
        line,
        reader: &reader,
        steps,
        run,
    };
    let main = MainMcu::new(&MAIN);
    bench.step("connect", main.connected());

    let info = bench.step("info(), 13 B back", main.info().call());
    let info = info.expect("info");
    let got = info.get().expect("info");
    assert_eq!((got.size.get() as usize, got.crc), (IMAGE.len(), CRC));
    drop(info);

    for (label, len) in [
        ("read(), 16 B back, one packet", 16),
        ("read(), 128 B back, three packets", 128),
    ] {
        let chunk = bench.step(label, main.read(Bytes::new(0), Bytes::new(len)).call());
        let chunk = chunk.expect("read");
        let got = chunk.get().expect("read");
        assert_eq!(got.data.as_slice(), &IMAGE[..len as usize]);
    }

    let read = || main.read(Bytes::new(5000), Bytes::new(16)).call();
    let refused = bench.step("read(), its own error back", read());
    let refused = refused.expect("read");
    assert!(matches!(
        refused.get(),
        Err(CallError::Api(boot_api::ReadError::OutOfRange))
    ));
    drop(refused);
    bench.step("info() dropped before it is sent", async {
        let mut call = pin!(main.info().call());
        poll_fn(|cx| {
            _ = call.as_mut().poll(cx);
            Poll::Ready(())
        })
        .await
    });
    bench.steps
}

#[exception]
unsafe fn HardFault(_frame: &ExceptionFrame) -> ! {
    debug::exit(debug::EXIT_FAILURE);
    loop {}
}

#[entry]
fn main() -> ! {
    let mut stdout = hio::hstdout().expect("semihosting stdout");
    let main = MainMcu::new(&MAIN);
    let read = main.read(Bytes::new(0), Bytes::new(16)).call();
    for (what, size) in [
        ("Peer of 4 slots", size_of::<Main>()),
        (
            "one slot of it",
            size_of::<Peer<2, SLOT_LEN, Time>>() - size_of::<Peer<1, SLOT_LEN, Time>>(),
        ),
        ("the longest message", SLOT_LEN),
        (
            "the packet buffers",
            PACKET_LEN + size_of::<RxBuffer<PACKET_LEN, SLOT_LEN>>(),
        ),
        ("the future of read()", size_of_val(&read)),
    ] {
        writeln!(stdout, "static {size} {what}").expect("semihosting write");
    }
    drop(read);
    let line = &Line::new();
    Time.set(line.now());
    let mut steps = calls(hio::hstdout().expect("semihosting stdout"), line, None, 0);
    mark_start();
    mark_end();
    for run in 0..RUNS {
        line.rewind();
        let out = hio::hstdout().expect("semihosting stdout");
        steps = calls(out, line, Some(run), steps);
    }
    writeln!(stdout, "async client: ok").expect("semihosting write");
    debug::exit(debug::EXIT_SUCCESS);
    loop {}
}
