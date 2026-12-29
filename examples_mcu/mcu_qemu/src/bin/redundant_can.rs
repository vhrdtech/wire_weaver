//! Instructions per CAN frame on one bus, on two (`redundant-can`) and on three (`redundant-can-3`), sent and received
//! (TR-49). The controllers and the clock are simulated here, with a few instructions each. Built for Cortex-M0+
//! (`thumbv6m-none-eabi`) it runs on QEMU's Cortex-M3: the same instructions, not the same cycles.
//!
//! Each step is bracketed by `mark_start` / `mark_end` for `qemu_icount` and handles `FRAMES` frames. A receiving task
//! waits for the next frame, as a server does: it polls until nothing is left.
#![no_main]
#![no_std]

extern crate panic_semihosting;

use core::cell::{Cell, RefCell};
use core::convert::Infallible;
use core::fmt::Write;
use core::future::poll_fn;
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use cortex_m_rt::{ExceptionFrame, entry, exception};
use cortex_m_semihosting::{debug, hio};
use critical_section::Mutex;
use ww_device::Instant;
use ww_device::can::{CanRx, CanRxFrame, CanTx};
use ww_framer::can::CanHeadBits;
use ww_link::CanFraming;
use ww_link::can::{ALL, CanNodeId, CanTransmitter};

const BUSES: usize = if cfg!(feature = "redundant-can-3") {
    3
} else if cfg!(feature = "redundant-can") {
    2
} else {
    1
};
/// Frames of a step.
const FRAMES: u32 = 64;
/// An 8-byte frame takes this long at 1 Mbit/s.
const FRAME_US: u32 = 130;
/// Frames of so many nodes in turn.
const NODES: usize = 4;

#[inline(never)]
fn mark_start() {
    // SAFETY: a nop
    unsafe { core::arch::asm!("nop", options(nostack, preserves_flags)) }
}

#[inline(never)]
fn mark_end() {
    // SAFETY: two nops
    unsafe { core::arch::asm!("nop", "nop", options(nostack, preserves_flags)) }
}

#[exception]
unsafe fn HardFault(_frame: &ExceptionFrame) -> ! {
    debug::exit(debug::EXIT_FAILURE);
    loop {}
}

static NOW: Mutex<Cell<u32>> = Mutex::new(Cell::new(1_000_000));

fn now() -> Instant {
    Instant::from_micros(critical_section::with(|cs| NOW.borrow(cs).get()).into())
}

fn pass(us: u32) {
    critical_section::with(|cs| {
        let now = NOW.borrow(cs);
        now.set(now.get() + us);
    });
}

/// A frame of 8 bytes that came at a time.
#[derive(Copy, Clone)]
struct Frame {
    id: u32,
    at: Instant,
    data: [u8; 8],
}

/// Both queues of a controller, for one frame each way.
struct Controller {
    received: Mutex<RefCell<Option<Frame>>>,
    sent: Mutex<Cell<u32>>,
}

static CONTROLLERS: [Controller; 3] = [const {
    Controller {
        received: Mutex::new(RefCell::new(None)),
        sent: Mutex::new(Cell::new(0)),
    }
}; 3];

type Bus = &'static Controller;

impl CanTx for Bus {
    type Error = Infallible;

    async fn send(&mut self, id: u32, data: &[u8], _: Option<u8>) -> Result<(), Infallible> {
        poll_fn(|_| {
            queue(self, id, data);
            Poll::Ready(Ok(()))
        })
        .await
    }
}

#[inline(never)]
fn queue(bus: &Controller, id: u32, data: &[u8]) {
    core::hint::black_box((id, data));
    critical_section::with(|cs| bus.sent.borrow(cs).set(1));
}

impl CanRx for Bus {
    type Error = Infallible;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Infallible> {
        poll_fn(|_| match take(self, buf) {
            Some(frame) => Poll::Ready(Ok(frame)),
            None => Poll::Pending,
        })
        .await
    }

    fn take_rx_overflows(&mut self) -> u32 {
        0
    }
}

#[inline(never)]
fn take(bus: &Controller, buf: &mut [u8]) -> Option<CanRxFrame> {
    let frame = critical_section::with(|cs| bus.received.borrow_ref_mut(cs).take())?;
    buf[..8].copy_from_slice(&frame.data);
    Some(CanRxFrame {
        id: frame.id,
        extended: true,
        len: 8,
        stamp: Some(frame.at),
    })
}

#[cfg(feature = "redundant-can")]
mod redundant {
    use super::*;
    use core::num::NonZeroU32;
    use static_cell::{ConstStaticCell, StaticCell};
    use ww_device::Clock;
    use ww_device::can::mutex::CriticalSectionRawMutex;
    use ww_device::can::redundant::{CopyWindow, RedundantCan, RedundantRx};
    use ww_device::can::{CanQueue, CanQueueState};

    impl CanQueue for Bus {
        fn try_send(&mut self, id: u32, data: &[u8], _: Option<u8>) -> Result<bool, Infallible> {
            queue(self, id, data);
            Ok(true)
        }

        #[inline(never)]
        fn state(&mut self) -> CanQueueState {
            CanQueueState {
                waiting: critical_section::with(|cs| self.sent.borrow(cs).get()) as usize,
                on_bus: true,
                is_error_passive: None,
                times_off: 0,
                unsent_at_off: None,
            }
        }

        fn cancel_waiting(&mut self) {
            panic!("no bus is stuck");
        }

        #[inline(never)]
        fn wake_on_change(&mut self, waker: &Waker) {
            core::hint::black_box(waker);
        }
    }

    pub struct BenchClock;

    impl Clock for BenchClock {
        fn now(&self) -> Instant {
            super::now()
        }

        async fn wait_until(&self, at: Instant) {
            poll_fn(|_| {
                if super::now() >= at {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
            .await
        }
    }

    type Can = RedundantCan<CriticalSectionRawMutex, Bus, BenchClock, BUSES>;
    type Rx = RedundantRx<'static, CriticalSectionRawMutex, Bus, BenchClock, Bus, BUSES, 32, 8>;

    pub fn halves() -> (impl CanTx, &'static mut Rx) {
        const WINDOW: CopyWindow = CopyWindow::classic(NonZeroU32::new(1_000_000).unwrap());
        static CAN: ConstStaticCell<Can> = ConstStaticCell::new(RedundantCan::new(
            {
                let mut drivers = [&CONTROLLERS[0]; BUSES];
                let mut bus = 1;
                while bus < BUSES {
                    drivers[bus] = &CONTROLLERS[bus];
                    bus += 1;
                }
                drivers
            },
            BenchClock,
            WINDOW,
        ));
        static RX: StaticCell<Rx> = StaticCell::new();
        let (tx, rx) = CAN
            .take()
            .split(core::array::from_fn(|bus| &CONTROLLERS[bus]));
        (tx, RX.init(rx))
    }
}

struct Bench<T, R: 'static> {
    tx: T,
    rx: &'static mut R,
    stdout: hio::HostStream,
    steps: u32,
    nodes: [CanTransmitter<CanFraming>; NODES],
    count: u32,
}

impl<T: CanTx, R: CanRx> Bench<T, R> {
    fn step(&mut self, run: u32, label: &str, frame: impl Fn(&mut Self)) {
        mark_start();
        for _ in 0..FRAMES {
            frame(self);
        }
        mark_end();
        self.steps += 1;
        let steps = self.steps;
        writeln!(
            self.stdout,
            "bracket={steps} {label} run={run} ops={FRAMES}"
        )
        .expect("semihosting write");
    }

    /// An idle bus: the frame before went out on each.
    fn send(&mut self) {
        pass(FRAME_US);
        for bus in &CONTROLLERS[..BUSES] {
            critical_section::with(|cs| bus.sent.borrow(cs).set(0));
        }
        let mut cx = Context::from_waker(Waker::noop());
        let sent = pin!(self.tx.send(0x1234_5678, &[7; 8], None)).poll(&mut cx);
        assert!(matches!(sent, Poll::Ready(Ok(()))));
    }

    /// The next frame of one of the nodes in turn.
    fn frame(&mut self) -> Frame {
        pass(FRAME_US);
        self.count += 1;
        let node = &mut self.nodes[self.count as usize % NODES];
        let id = node.next_id(ALL, CanHeadBits::default(), wire_weaver::Priority::NORMAL);
        Frame {
            id: id.to_raw(),
            at: now(),
            data: [self.count as u8; 8],
        }
    }

    /// Reads until nothing is left: `expected` frames.
    fn read(&mut self, expected: u32) {
        let mut cx = Context::from_waker(Waker::noop());
        let mut buf = [0; 8];
        let mut frames = 0;
        while pin!(self.rx.receive(&mut buf)).poll(&mut cx).is_ready() {
            frames += 1;
        }
        assert_eq!(frames, expected);
    }

    /// All buses bring the frame before the task runs.
    fn receive_at_once(&mut self) {
        let frame = self.frame();
        for bus in &CONTROLLERS[..BUSES] {
            critical_section::with(|cs| bus.received.replace(cs, Some(frame)));
        }
        self.read(1);
    }

    /// The task runs after each copy.
    fn receive_in_turn(&mut self) {
        let frame = self.frame();
        for (index, bus) in CONTROLLERS[..BUSES].iter().enumerate() {
            critical_section::with(|cs| bus.received.replace(cs, Some(frame)));
            self.read(u32::from(index == 0));
        }
    }
}

#[entry]
fn main() -> ! {
    #[cfg(feature = "redundant-can")]
    let (tx, rx) = redundant::halves();
    #[cfg(not(feature = "redundant-can"))]
    let (tx, rx) = {
        static RX: static_cell::StaticCell<Bus> = static_cell::StaticCell::new();
        (&CONTROLLERS[0], RX.init(&CONTROLLERS[0]))
    };
    let mut bench = Bench {
        tx,
        rx,
        stdout: hio::hstdout().expect("semihosting"),
        steps: 0,
        nodes: core::array::from_fn(|node| {
            CanTransmitter::new(CanNodeId::new(node as u8 + 1).expect("a node id"))
        }),
        count: 0,
    };
    mark_start();
    mark_end();
    for run in 0..2 {
        bench.step(run, "send", Bench::send);
        bench.step(run, "receive, copies together", Bench::receive_at_once);
        bench.step(run, "receive, copies apart", Bench::receive_in_turn);
    }
    writeln!(bench.stdout, "redundant-can: ok").expect("semihosting write");
    debug::exit(debug::EXIT_SUCCESS);
    loop {}
}
