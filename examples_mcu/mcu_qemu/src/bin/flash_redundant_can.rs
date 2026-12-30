//! Flash and static memory of redundant CAN (TR-49), by feature: a sender and a receiver of frames on one bus, on two
//! (`redundant-can`) and on three (`redundant-can-3`). Built only, never run: the driver and the clock are opaque, so
//! nothing is dropped. What waits in a driver's own queues is not in it.
#![no_main]
#![no_std]

#[path = "../quiet_panic.rs"]
mod quiet_panic;

use core::convert::Infallible;
use core::future::poll_fn;
use core::hint::black_box;
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use cortex_m_rt::entry;
use ww_device::Instant;
use ww_device::can::{CanRx, CanRxFrame, CanTx};
use ww_framer::can::CanHeadBits;
use ww_link::CanFraming;
use ww_link::can::{ALL, CanNodeId, CanReceiver, CanTransmitter};

/// Both halves of a controller.
struct Controller(u8);

impl CanTx for &Controller {
    type Error = Infallible;

    #[inline(never)]
    async fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), Infallible> {
        poll_fn(|cx| black_box((cx, self.0, id, data, mark, Poll::Ready(()))).5).await;
        Ok(())
    }
}

impl CanRx for &Controller {
    type Error = Infallible;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Infallible> {
        Ok(poll_fn(|cx| receive(self.0, cx, buf)).await)
    }

    fn take_rx_overflows(&mut self) -> u32 {
        black_box(0)
    }
}

/// Out of line, so that it counts once for any number of buses.
#[inline(never)]
fn receive(bus: u8, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<CanRxFrame> {
    let frame = CanRxFrame {
        id: 0,
        extended: true,
        len: 8,
        stamp: Some(Instant::from_micros(0)),
    };
    black_box((bus, cx, buf, Poll::Ready(frame))).3
}

#[cfg(feature = "redundant-can")]
mod redundant {
    use super::Controller;
    use core::convert::Infallible;
    use core::hint::black_box;
    use core::task::Waker;
    use static_cell::{ConstStaticCell, StaticCell};
    use ww_device::can::mutex::CriticalSectionRawMutex;
    use ww_device::can::redundant::{CopyWindow, RedundantCan, RedundantRx, RedundantTx};
    use ww_device::can::{CanQueue, CanQueueState};
    use ww_device::{Clock, Instant};

    impl CanQueue for &Controller {
        #[inline(never)]
        fn try_send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<bool, Infallible> {
            Ok(black_box((self.0, id, data, mark, true)).4)
        }

        #[inline(never)]
        fn state(&mut self) -> CanQueueState {
            let state = CanQueueState {
                waiting: 0,
                on_bus: true,
                is_error_passive: None,
                times_off: 0,
                unsent_at_off: None,
            };
            black_box((self.0, state)).1
        }

        #[inline(never)]
        fn cancel_waiting(&mut self) {
            black_box(self.0);
        }

        #[inline(never)]
        fn wake_on_change(&mut self, waker: &Waker) {
            black_box((self.0, waker));
        }
    }

    /// A clock the compiler can't see through.
    pub struct OpaqueClock;

    impl Clock for OpaqueClock {
        fn now(&self) -> Instant {
            Instant::from_micros(black_box(0))
        }

        async fn wait_until(&self, at: Instant) {
            core::future::poll_fn(|cx| {
                black_box((cx, at));
                black_box(core::task::Poll::Ready(()))
            })
            .await
        }
    }

    /// The number of buses.
    const BUSES: usize = if cfg!(feature = "redundant-can-3") {
        3
    } else {
        2
    };
    type Bus = &'static Controller;
    type Can = RedundantCan<CriticalSectionRawMutex, Bus, OpaqueClock, BUSES>;
    type Tx = RedundantTx<'static, CriticalSectionRawMutex, Bus, OpaqueClock, BUSES>;
    type Rx = RedundantRx<'static, CriticalSectionRawMutex, Bus, OpaqueClock, Bus, BUSES, 32, 8>;

    static CONTROLLERS: [Controller; 3] = [Controller(0), Controller(1), Controller(2)];
    #[cfg(not(feature = "redundant-can-3"))]
    const DRIVERS: [Bus; BUSES] = [&CONTROLLERS[0], &CONTROLLERS[1]];
    #[cfg(feature = "redundant-can-3")]
    const DRIVERS: [Bus; BUSES] = [&CONTROLLERS[0], &CONTROLLERS[1], &CONTROLLERS[2]];

    pub fn halves() -> (Tx, &'static mut Rx) {
        const BIT_RATE: core::num::NonZeroU32 = core::num::NonZeroU32::new(1_000_000).unwrap();
        const WINDOW: CopyWindow = CopyWindow::classic(BIT_RATE);
        static CAN: ConstStaticCell<Can> =
            ConstStaticCell::new(RedundantCan::new(DRIVERS, OpaqueClock, WINDOW));
        static RX: StaticCell<Rx> = StaticCell::new();
        let (tx, rx) = CAN.take().split(DRIVERS);
        (tx, RX.init(rx))
    }
}

async fn send(mut tx: impl CanTx, own: CanNodeId) {
    let mut link = CanTransmitter::<CanFraming>::new(own);
    loop {
        let id = link.next_id(
            ALL,
            black_box(CanHeadBits::default()),
            wire_weaver::Priority::NORMAL,
        );
        black_box(tx.send(id.to_raw(), black_box(&[0; 8]), None).await.is_ok());
    }
}

async fn receive_all(rx: &mut impl CanRx, own: CanNodeId) {
    let mut link = CanReceiver::<64, 8, CanFraming>::new(own);
    let mut buf = [0; 8];
    loop {
        if let Ok(frame) = rx.receive(&mut buf).await {
            black_box(
                link.receive(frame.id, frame.extended, &buf[..frame.len])
                    .is_some(),
            );
        }
    }
}

#[entry]
fn main() -> ! {
    let own = CanNodeId::new(5).expect("a node id");
    #[cfg(feature = "redundant-can")]
    let (tx, rx) = redundant::halves();
    #[cfg(not(feature = "redundant-can"))]
    let (tx, rx) = {
        static BUS: Controller = Controller(0);
        (&BUS, &mut &BUS)
    };
    let mut sending = pin!(send(tx, own));
    let mut receiving = pin!(receive_all(rx, own));
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        _ = sending.as_mut().poll(&mut cx);
        _ = receiving.as_mut().poll(&mut cx);
    }
}
