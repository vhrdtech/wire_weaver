//! The board on the async server, whose task is polled when it was woken.

use core::cell::{Cell, RefCell};
use core::future::{Future, poll_fn};
use core::pin::{Pin, pin};
use core::task::{Poll, Waker};

use static_cell::ConstStaticCell;
use ww_device::{FramedRx, FramedTx, Instant, Server};
use ww_link::UsbFraming;

use crate::async_exec::{Flag, Time};
use crate::board::{Board, Buffers, OUTPUTS, PACKET_LEN, Packets, config};
use crate::host::Drive;

static TASK: Flag = Flag::new();

/// The medium: one packet for the device at a time, and what it sent.
pub struct Wire {
    arrived: RefCell<([u8; PACKET_LEN], usize)>,
    reader: RefCell<Option<Waker>>,
    sent: RefCell<Packets>,
    /// The time of the device's own next work.
    own_wake: Cell<Option<Instant>>,
}

impl ww_device::PacketSink for &Wire {
    type Error = ();
    type Framing = UsbFraming;
    type Key = ();

    fn switch_to(&mut self, (): ()) {}

    async fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
        self.sent.borrow_mut().push(packet)
    }
}

impl ww_device::PacketSource for &Wire {
    type Error = ();
    type Framing = UsbFraming;
    type Key = ();

    fn max_packet_len(&self) -> usize {
        PACKET_LEN
    }

    async fn read_packet(&mut self, buf: &mut [u8]) -> Result<(usize, ()), ()> {
        poll_fn(|cx| {
            let mut arrived = self.arrived.borrow_mut();
            let len = core::mem::take(&mut arrived.1);
            if len == 0 {
                *self.reader.borrow_mut() = Some(cx.waker().clone());
                return Poll::Pending;
            }
            let (to, from) = (buf.get_mut(..len), arrived.0.get(..len));
            let (to, from) = to.zip(from).ok_or(())?;
            to.copy_from_slice(from);
            Poll::Ready(Ok((len, ())))
        })
        .await
    }

    async fn wait_connected(&mut self) {}
}

/// The task and what it is driven with.
pub struct Device<'t, F> {
    task: Pin<&'t mut F>,
    wire: &'static Wire,
    is_on: &'static RefCell<[bool; OUTPUTS]>,
    now: Instant,
}

impl<F: Future> Device<'_, F> {
    /// Polls the task until nothing wakes it.
    #[inline(always)]
    fn settle(&mut self) {
        while TASK.poll(self.task.as_mut()).is_some() {}
    }
}

impl<F: Future> Drive for Device<'_, F> {
    fn now(&self) -> Instant {
        self.now
    }

    fn set_now(&mut self, now: Instant) {
        self.now = now;
    }

    /// A packet comes in, and is answered.
    #[inline(always)]
    fn packet(&mut self, packet: &[u8; PACKET_LEN], len: usize) {
        *self.wire.arrived.borrow_mut() = (*packet, len);
        Time.set(self.now);
        TASK.wake();
        self.settle();
    }

    /// The device's own work comes due: the server looks at the deadlines when it waits again.
    #[inline(always)]
    fn idle(&mut self) {
        Time.set(self.now);
        TASK.wake();
        self.settle();
    }

    fn is_on(&self) -> [bool; OUTPUTS] {
        *self.is_on.borrow()
    }

    fn sent<R>(&mut self, read: impl FnOnce(&mut Packets) -> R) -> R {
        read(&mut self.wire.sent.borrow_mut())
    }

    /// Has the device's own work come due at `at`.
    fn plan(&mut self, at: Instant) {
        self.wire.own_wake.set(Some(at));
        TASK.wake();
        self.settle();
    }
}

async fn serve(wire: &'static Wire, mut board: Board) {
    let Buffers {
        frame,
        rx,
        scratch,
        events,
    } = Buffers::take();
    let tx = FramedTx::new(wire, frame);
    let rx = FramedRx::new(wire, rx.assembly_buf(PACKET_LEN));
    let server: Server<'_, _, _, _> = Server::new(config(), tx, rx, Time, scratch, events);
    #[cfg(feature = "arming")]
    let server = server.with_arming(&crate::board::ARMS);
    let mut server = server;
    #[cfg(feature = "arming")]
    server
        .on_device_start(crate::board::START, &mut board)
        .await;
    loop {
        let ready = server.wait_until(wire.own_wake.get()).await;
        if ready.is_due() {
            wire.own_wake.set(None);
        }
        server.handle(ready, &mut board).await;
    }
}

/// Runs `bench` on the board after its start.
pub fn with_device() {
    static WIRE: ConstStaticCell<Wire> = ConstStaticCell::new(Wire {
        arrived: RefCell::new(([0; PACKET_LEN], 0)),
        reader: RefCell::new(None),
        sent: RefCell::new(Packets::new()),
        own_wake: Cell::new(None),
    });
    let wire = &*WIRE.take();
    let (board, is_on) = Board::new();
    Time.set(crate::STARTED);
    let task = pin!(serve(wire, board));
    let mut device = Device {
        task,
        wire,
        is_on,
        now: crate::STARTED,
    };
    device.settle();
    crate::bench(device);
}
