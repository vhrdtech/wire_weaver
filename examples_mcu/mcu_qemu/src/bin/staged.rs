//! Staged properties and a commit at a shared time, point to point on a Cortex-M (API-66): the host's side of the
//! link is scripted here too, and frames its requests for the firmware's server of `src/staged_server.rs`, whose
//! answers it checks. The shared clock is set by hand.
//!
//! A run that answers or applies anything else than expected fails. Each step is bracketed by `mark_start` /
//! `mark_end` for `qemu_icount`, and prints the stack it used below `main`'s frame, from a painted stack. Built for
//! Cortex-M0+ (`thumbv6m-none-eabi`) it runs on the same Cortex-M3 machine, so the count is of the M0+ build's
//! instructions. `examples_mcu/fw_budget --staged` (`just staged-budget`) runs both and adds the flash.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[path = "../staged_server.rs"]
mod staged_server;

use core::cell::Cell;
use core::fmt::Write;
use core::hint::black_box;
use cortex_m_rt::{ExceptionFrame, entry, exception};
use cortex_m_semihosting::hio::HostStream;
use cortex_m_semihosting::{debug, hio};
use staged_server::{Applied, MESSAGE_LEN_MAX, PACKET_LEN, Packets, PowerStage, api_impl};
use static_cell::ConstStaticCell;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::UVlq32Backfill;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_client_server::timed::{AtQueue, SharedTime};
use ww_client_server::{Event, EventKind, PathKind, Priority, Request, RequestKind, resource_path};
use ww_device::link::LinkEvent;
use ww_device::timed::TimedRequests;
use ww_device::transport::{RxFramer, TxFramer};
use ww_device::{Instant, blocking};
use ww_link::{Hello, Kind, LinkSetup, Message, Role, UsbFraming};
use ww_si::origins::UnixMicros;

/// Bytes of stack painted below `main`'s frame before each measured step: more than any step here takes.
const PAINT_BYTES: usize = 8 * 1024;
/// The paint pattern.
const PAINT: u32 = 0xA5A5_A5A5;

/// The shared time at the start: far from the server's own clock, so that a mix-up shows.
const EPOCH: u64 = 1_700_000_000_000_000;
/// How far ahead the commit is asked for, µs.
const AHEAD: u64 = 500;
/// The host's token of the link setup.
const TOKEN: u64 = 0x5EED_0000_0000_0001;

/// The answer a step expects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    None,
    Written,
    Queued,
}

type Server<Q> = blocking::Server<'static, &'static mut Packets, (), Q>;

/// The bench: the server, the host's buffers and the step it is at.
struct Bench<Q> {
    server: Server<Q>,
    stage: &'static mut PowerStage,
    now: Instant,
    stdout: HostStream,
    steps: usize,
    run: usize,
}

impl<Q: TimedRequests> Bench<Q> {
    /// Runs one measured step and checks what it answered and applied.
    fn step(
        &mut self,
        label: &str,
        expected: (Answer, &[Applied]),
        step: impl FnOnce(&mut Server<Q>, &mut PowerStage, Instant),
    ) {
        self.server.sink_mut().clear();
        let top = paint();
        mark_start();
        step(&mut self.server, self.stage, self.now);
        mark_end();
        let stack = high_water(top);
        self.server.sink(self.now).sink.flush().expect("link up");
        let answer = answer(self.server.sink_mut());
        let (steps, run) = (self.steps, self.run);
        writeln!(self.stdout, "bracket={steps} {label} run={run} ops=1")
            .expect("semihosting write");
        writeln!(self.stdout, "stack {stack} {label}").expect("semihosting write");
        assert_eq!(answer, expected.0, "{label}: the answer");
        assert_eq!(self.stage.take_applied(), expected.1, "{label}: applied");
        self.steps += 1;
    }

    /// Hands a request to the server in a packet of its own.
    fn request<const N: usize>(
        &mut self,
        label: &str,
        expected: (Answer, &[Applied]),
        path: [u32; N],
        kind: RequestKind<'_>,
    ) {
        let mut message = [0; MESSAGE_LEN_MAX];
        let request = Request {
            seq: UVlq32Backfill(7),
            priority: Priority::NORMAL.to_wire(),
            context: Default::default(),
            path_kind: PathKind::Absolute {
                path: wire_weaver::shrink_wrap::RefVec::Slice {
                    slice: &resource_path(path),
                },
            },
            kind,
        };
        let bytes = request.to_ww_bytes(&mut message).expect("fits");
        let mut packet = [0; PACKET_LEN];
        let packet = framed(&Message::Data { channel: 0, bytes }, &mut packet);
        self.step(label, expected, |server, stage, now| {
            black_box(server.on_packet(now, black_box(packet), stage));
        });
    }

    fn write<const N: usize>(
        &mut self,
        label: &str,
        applied: &[Applied],
        path: [u32; N],
        value: &impl SerializeShrinkWrap,
    ) {
        let mut data = [0; 8];
        let data = TailBytes(value.to_ww_bytes(&mut data).expect("fits"));
        let expected = (Answer::Written, applied);
        self.request(label, expected, path, RequestKind::Write { data });
    }

    /// Stages what the commits of the run apply.
    fn stage_all(&mut self, label: &str, duty: u8) {
        self.write(label, &[], [4, 1, 1], &true);
        self.write(label, &[], [4, 1, 0], &duty);
        self.write(label, &[], [1], &13_000u16);
        self.write(label, &[], [0], &12_000u16);
    }

    fn link_up(&mut self) {
        self.server.on_transport_up(self.now);
        let hello = Message::Hello(Hello::new(Role::Host, ww_client_server::GENERATION, TOKEN));
        let setup = Message::LinkSetup(LinkSetup {
            host_user_version: staged_api::STAGED_FULL_GID,
            host_max_message_len: 1000,
            token: TOKEN,
            client_meta: None,
            host_user_wire: Some(staged_api::STAGED_WIRE_VERSION),
            host_model_wire: None,
        });
        let mut event = None;
        for message in [hello, setup] {
            let mut packet = [0; PACKET_LEN];
            let packet = framed(&message, &mut packet);
            event = self.server.on_packet(self.now, packet, self.stage);
        }
        assert_eq!(event, Some(LinkEvent::Up), "link setup");
    }
}

/// One message in one packet, as the host's framer writes it.
fn framed<'p>(message: &Message<'_>, packet: &'p mut [u8; PACKET_LEN]) -> &'p [u8] {
    let mut scratch = [0; MESSAGE_LEN_MAX];
    let (kind, payload) = message.encode(&mut scratch).expect("fits");
    let mut framer = TxFramer::<UsbFraming>::new(packet);
    assert!(
        framer.write(kind, payload).expect("fits"),
        "one packet is enough"
    );
    let len = framer.flush();
    &packet[..len]
}

/// The one answer the server sent, if any.
fn answer(sent: &Packets) -> Answer {
    let mut buf = [0; MESSAGE_LEN_MAX + PACKET_LEN];
    let mut framer = RxFramer::<UsbFraming>::new(&mut buf);
    let mut found = Answer::None;
    for packet in sent.iter() {
        framer.stage(packet).expect("a packet of the server");
        loop {
            framer.reassemble();
            let Some((kind, message)) = framer.message() else {
                break;
            };
            if Kind::from_repr(kind) != Some(Kind::Data0) {
                continue;
            }
            assert_eq!(found, Answer::None, "one answer");
            let event = Event::from_ww_bytes(message).expect("an event");
            assert_eq!(event.seq.0, 7, "the request's seq");
            found = match event.result {
                Ok(EventKind::Written) => Answer::Written,
                Ok(EventKind::Queued { .. }) => Answer::Queued,
                other => panic!("{other:?}"),
            };
        }
    }
    found
}

#[exception]
unsafe fn HardFault(_frame: &ExceptionFrame) -> ! {
    debug::exit(debug::EXIT_FAILURE);
    loop {}
}

#[entry]
fn main() -> ! {
    static QUEUE: ConstStaticCell<AtQueue> = ConstStaticCell::new(AtQueue::new());
    let mut stdout = hio::hstdout().expect("semihosting stdout");
    for (what, size) in [
        ("AtQueue", size_of::<AtQueue>()),
        ("StagedState", size_of::<api_impl::StagedState>()),
    ] {
        writeln!(stdout, "static {size} {what}").expect("semihosting write");
    }
    let shared = |us: u64| SharedTime::Locked(UnixMicros::from_raw(EPOCH + us));
    let time = Cell::new(shared(0));
    // --8<-- [start:timed]
    let (server, stage) = staged_server::link_server();
    let mut bench = Bench {
        server: server.with_timed(QUEUE.take(), || time.get()),
        // --8<-- [end:timed]
        stage,
        now: Instant::from_micros(10_000),
        stdout,
        steps: 0,
        run: 0,
    };
    bench.link_up();
    mark_start();
    mark_end();

    for run in 0..2 {
        bench.run = run;
        let applied = [
            Applied::Voltage(12_000),
            Applied::Limit(13_000),
            Applied::Duty(1, 40),
            Applied::Enabled(1, true),
        ];
        bench.write("write, not staged", &[Applied::Ramp(20)], [2], &20u16);
        bench.write("write, staged", &[], [0], &11_000u16);
        let one = [Applied::Voltage(11_000)];
        let written = Answer::Written;
        bench.request(
            "commit of one property",
            (written, &one),
            [0],
            RequestKind::Commit,
        );
        bench.request(
            "commit, nothing staged",
            (written, &[]),
            [],
            RequestKind::Commit,
        );
        bench.stage_all("(staging)", 40);
        bench.request(
            "commit of four properties",
            (written, &applied),
            [],
            RequestKind::Commit,
        );

        bench.stage_all("(staging)", 40);
        time.set(shared(0));
        let at = RequestKind::At {
            t: UnixMicros::from_raw(EPOCH + AHEAD),
            kind: wire_weaver::shrink_wrap::RefBox::new(&RequestKind::Commit),
        };
        bench.request("commit at a time, arrives", (Answer::Queued, &[]), [], at);
        let wake = bench.now + core::time::Duration::from_micros(AHEAD);
        assert_eq!(bench.server.timed_timeout(), Some(wake), "when it wakes");
        bench.step(
            "poll_timed, not due yet",
            (Answer::None, &[]),
            |server, stage, now| {
                black_box(server.poll_timed(now, stage));
            },
        );
        time.set(shared(AHEAD));
        bench.step(
            "commit at a time, runs",
            (written, &applied),
            |server, stage, now| {
                black_box(server.poll_timed(now, stage));
            },
        );
        assert_eq!(bench.server.timed_timeout(), None, "nothing waits");
        bench.step(
            "poll_timed, nothing waits",
            (Answer::None, &[]),
            |server, stage, now| {
                black_box(server.poll_timed(now, stage));
            },
        );
    }
    writeln!(bench.stdout, "staged: ok").expect("semihosting write");
    debug::exit(debug::EXIT_SUCCESS);
    loop {}
}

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
