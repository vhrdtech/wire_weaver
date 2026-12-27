//! Redundant CAN (TR-49): the drivers of several buses as one.
//!
//! [RedundantCan] takes the transmit halves of the CAN drivers ([CanQueue]), one per bus.
//! [split](RedundantCan::split) gives a [RedundantTx] and a [RedundantRx], which are a [CanTx] and a [CanRx]: a server,
//! a client in firmware and a Chorus node run on them as on one bus. Every frame goes out on all buses, and the first
//! copy of a received one is delivered. See [ww_link::can::redundant] for how copies are told apart and when frames are
//! taken back.
//!
//! ```ignore
//! static CAN: StaticCell<RedundantCan<CriticalSectionRawMutex, McanTx, EmbassyClock, 2>> = StaticCell::new();
//! let can = CAN.init(RedundantCan::new([tx_1, tx_2], EmbassyClock, CopyWindow::classic(BIT_RATE)));
//! let (tx, rx) = can.split::<_, 32, 8>([rx_1, rx_2]);
//! let sink = CanSink::new(tx, own);
//! let source = CanSource::new(rx, own);
//! ```
//!
//! - **One setting.** All buses run at the same bit rate with the same frame type.
//! - **A stuck bus** delays a sender once, for at most a window and a half after its queue is full (3.1 ms at 1
//!   Mbit/s). Then the frames that wait there are taken back, and the bus gets one frame at a time for trial until it
//!   works again.
//! - **Frames are taken back** while one half is polled: [CanRx::receive] of a server that waits does it. Where a
//!   handler may take longer than a window, run [RedundantCan::run] in a task of its own.
//! - **Time.** Received frames keep the timestamp of the bus they came from, so a node follows a time leader on one bus.
//!   It is never the leader itself ([CanTx::stamps_tx] is false): a frame has another start on each bus.

use core::cell::{Cell, RefCell};
use core::future::{Future, poll_fn};
use core::pin::pin;
use core::task::{Context, Poll};
use core::time::Duration;

use embassy_futures::select::{Either, select, select_array};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::RawMutex;
use embassy_sync::waitqueue::WakerRegistration;
use ww_link::can::redundant::{Arrival, CameAt, CopyFrame, CopyMatcher, CopySender, Offer};
pub use ww_link::can::redundant::{CanBusHealth, CanTxHealth, CopyWindow};

use super::{CanQueue, CanQueueState, CanRx, CanRxFrame, CanTx};
use crate::Clock;
use crate::time::Instant;

/// How long a frame waits for room when no bus sends, by default.
pub const SEND_TIMEOUT: Duration = Duration::from_millis(100);

/// The longest a frame is taken to have waited in a receive queue, in microseconds: ages are kept in 32 bits.
const STALL_MAX_US: u64 = 60_000_000;

/// Why a frame could not be sent or received.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum RedundantError<E> {
    /// The driver of a bus failed.
    Bus {
        /// The index of the bus.
        bus: usize,
        /// The driver's error.
        error: E,
    },
    /// No bus took the frame within the send timeout. The frames that waited on all of them were dropped.
    SendTimeout,
}

/// What a node knows of one of its buses, see [RedundantCan::health].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BusHealth {
    /// From the frames it sent there.
    pub tx: CanTxHealth,
    /// From the frames it got from there.
    pub rx: CanBusHealth,
}

/// What both halves share.
struct Shared<T, const BUSES: usize> {
    drivers: [T; BUSES],
    sender: CopySender<BUSES>,
    /// Of the receiving half, copied here for [RedundantCan::health].
    rx: [CanBusHealth; BUSES],
    /// Frames were queued since the last [look](RedundantCan::look) of the task that takes frames back.
    unseen: bool,
    /// Wakes that task while it has no time to wait for.
    waker: WakerRegistration,
}

impl<T: CanQueue, const BUSES: usize> Shared<T, BUSES> {
    fn states(&mut self) -> [CanQueueState; BUSES] {
        self.drivers.each_mut().map(|driver| driver.state())
    }

    /// Takes back what has to be, and says when to look again.
    fn look(&mut self, now: Instant) -> Option<Instant> {
        let states = self.states();
        let cancel = self.sender.look(now, states);
        for (driver, cancel) in self.drivers.iter_mut().zip(cancel) {
            if cancel {
                driver.cancel_waiting();
            }
        }
        self.sender.next_look(now, states)
    }

    /// One try to get the frame to `bus`, and whether that is decided.
    fn offer(&mut self, bus: usize, now: Instant, sending: &mut Sending<'_, T::Error>) -> bool {
        let states = self.states();
        match self.sender.offer(bus, now, states, sending.is_taken) {
            Offer::Wait => return false,
            Offer::Skip => self.sender.skipped(bus),
            Offer::Queue => match self.drivers[bus].try_send(sending.id, sending.data, None) {
                Ok(false) => return false,
                Ok(true) => {
                    self.sender.queued(bus);
                    sending.is_taken = true;
                    self.unseen = true;
                    self.waker.wake();
                }
                Err(error) => {
                    self.sender.refused(bus, now);
                    sending.failed = Some(RedundantError::Bus { bus, error });
                }
            },
        }
        true
    }
}

/// A frame on its way to all buses.
struct Sending<'f, E> {
    id: u32,
    data: &'f [u8],
    /// A bit per bus that is still to decide.
    open: u8,
    /// A bus has it.
    is_taken: bool,
    failed: Option<RedundantError<E>>,
}

/// The CAN drivers of `BUSES` buses as one, see the [module docs](self). `M` guards what its halves share:
/// `CriticalSectionRawMutex` when they are in tasks of different executors, `NoopRawMutex` when one executor runs both.
pub struct RedundantCan<M: RawMutex, T, C, const BUSES: usize> {
    shared: Mutex<M, RefCell<Shared<T, BUSES>>>,
    clock: C,
    window: CopyWindow,
    send_timeout: Duration,
    /// [Self::run] takes frames back, not the receiving half.
    has_own_task: Mutex<M, Cell<bool>>,
}

impl<M: RawMutex, T: CanQueue, C: Clock, const BUSES: usize> RedundantCan<M, T, C, BUSES> {
    /// Sends through `drivers`, one per bus. `clock` is the clock of their timestamps, and `window` the same on all
    /// nodes.
    pub const fn new(drivers: [T; BUSES], clock: C, window: CopyWindow) -> Self {
        RedundantCan {
            shared: Mutex::new(RefCell::new(Shared {
                drivers,
                sender: CopySender::new(window),
                rx: [CanBusHealth {
                    works: false,
                    last_frame: None,
                    missing: 0,
                    differing: 0,
                    late: 0,
                }; BUSES],
                unseen: false,
                waker: WakerRegistration::new(),
            })),
            clock,
            window,
            send_timeout: SEND_TIMEOUT,
            has_own_task: Mutex::new(Cell::new(false)),
        }
    }

    /// How long a frame waits while no bus takes it, instead of [SEND_TIMEOUT].
    #[must_use]
    pub fn with_send_timeout(self, send_timeout: Duration) -> Self {
        RedundantCan {
            send_timeout,
            ..self
        }
    }

    /// The two halves, with the receive halves of the drivers in the same order. Call it once: the halves share one queue
    /// on each bus.
    ///
    /// The receiving half knows the last `FRAMES` frames, see [CopyMatcher]; `LEN` is the longest frame of the bus, 8
    /// bytes or 64.
    pub fn split<R: CanRx, const FRAMES: usize, const LEN: usize>(
        &self,
        drivers: [R; BUSES],
    ) -> Halves<'_, M, T, C, R, BUSES, FRAMES, LEN> {
        let rx = RedundantRx {
            can: self,
            drivers,
            copies: CopyMatcher::new(self.window),
            slots: [const { Slot::EMPTY }; BUSES],
            turn: 0,
            empty_at: Instant::from_micros(0),
        };
        (RedundantTx { can: self }, rx)
    }

    /// What is known of each bus.
    pub fn health(&self) -> [BusHealth; BUSES] {
        self.with(|shared| {
            let tx = shared.sender.health();
            core::array::from_fn(|bus| BusHealth {
                tx: tx[bus],
                rx: shared.rx[bus],
            })
        })
    }

    /// Takes frames back on time, for ever, in a task of its own that nothing holds up. Without it the receiving half
    /// does it. Run it once.
    pub async fn run(&self) -> ! {
        self.has_own_task.lock(|own| own.set(true));
        self.tend().await
    }

    /// `frame` was read now, and came after `empty_at` unless its stamp says when.
    fn read(&self, frame: CanRxFrame, empty_at: Instant) -> Read {
        let at = frame.stamp.map_or_else(
            || {
                let now = self.clock.now();
                let bound = now.as_micros().saturating_sub(STALL_MAX_US);
                CameAt {
                    earliest: empty_at.max(Instant::from_micros(bound)),
                    latest: now,
                }
            },
            CameAt::exact,
        );
        Read {
            at,
            id: frame.id,
            // at most the 64 bytes of a CAN FD frame
            len: frame.len as u8,
            extended: frame.extended,
            is_stamped: frame.stamp.is_some(),
        }
    }

    fn with<Y>(&self, f: impl FnOnce(&mut Shared<T, BUSES>) -> Y) -> Y {
        self.shared.lock(|shared| f(&mut shared.borrow_mut()))
    }

    async fn tend(&self) -> ! {
        loop {
            let next = self.with(|shared| {
                shared.unseen = false;
                shared.look(self.clock.now())
            });
            match next {
                Some(at) => self.clock.wait_until(at).await,
                None => poll_fn(|cx| self.poll_unseen(cx)).await,
            }
        }
    }

    /// Ready once a frame was queued.
    fn poll_unseen(&self, cx: &mut Context<'_>) -> Poll<()> {
        self.with(|shared| {
            shared.waker.register(cx.waker());
            if shared.unseen {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
    }

    /// One try to get the frame to the buses that are still open. Ready when none is.
    fn poll_send(&self, cx: &mut Context<'_>, sending: &mut Sending<'_, T::Error>) -> Poll<()> {
        let now = self.clock.now();
        self.with(|shared| {
            // before the look, so that a change in between still wakes this task
            for driver in &mut shared.drivers {
                driver.wake_on_change(cx.waker());
            }
            shared.look(now);
            // twice: a bus is skipped only once another one took the frame
            for bus in (0..BUSES).chain(0..BUSES) {
                if sending.open & 1 << bus != 0 && shared.offer(bus, now, sending) {
                    sending.open &= !(1 << bus);
                }
            }
            if sending.open == 0 {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
    }

    async fn send(&self, id: u32, data: &[u8]) -> Result<(), RedundantError<T::Error>> {
        let mut now = self.clock.now();
        let deadline = now + self.send_timeout;
        let mut sending = Sending {
            id,
            data,
            open: (1u16 << BUSES).wrapping_sub(1) as u8,
            is_taken: false,
            failed: None,
        };
        let mut next = self.with(|shared| {
            let next = shared.look(now);
            shared.sender.begin(now);
            next
        });
        loop {
            let look_at = next.unwrap_or(deadline).min(deadline);
            let tried = poll_fn(|cx| self.poll_send(cx, &mut sending));
            match select(tried, self.clock.wait_until(look_at)).await {
                Either::First(()) => break,
                Either::Second(()) => {}
            }
            now = self.clock.now();
            if now >= deadline {
                break;
            }
            next = self.with(|shared| shared.look(now));
        }
        if sending.is_taken {
            return Ok(());
        }
        if let Some(e) = sending.failed {
            return Err(e);
        }
        self.with(|shared| {
            shared.sender.abandon(now);
            for driver in &mut shared.drivers {
                driver.cancel_waiting();
            }
        });
        Err(RedundantError::SendTimeout)
    }
}

/// What [RedundantCan::split] gives.
pub type Halves<'a, M, T, C, R, const BUSES: usize, const FRAMES: usize, const LEN: usize> = (
    RedundantTx<'a, M, T, C, BUSES>,
    RedundantRx<'a, M, T, C, R, BUSES, FRAMES, LEN>,
);

/// The transmit half: sends every frame on all buses, see [RedundantCan].
pub struct RedundantTx<'a, M: RawMutex, T, C, const BUSES: usize> {
    can: &'a RedundantCan<M, T, C, BUSES>,
}

impl<M: RawMutex, T: CanQueue, C: Clock, const BUSES: usize> CanTx
    for RedundantTx<'_, M, T, C, BUSES>
{
    type Error = RedundantError<T::Error>;

    /// Waits for room on each bus that works, and at most until the send timeout. Fine when one bus took the frame. The
    /// mark is dropped, see [RedundantCan].
    async fn send(&mut self, id: u32, data: &[u8], _mark: Option<u8>) -> Result<(), Self::Error> {
        self.can.send(id, data).await
    }
}

/// A frame that was read, without its bytes: a [CanRxFrame] in half of its room.
#[derive(Copy, Clone)]
struct Read {
    at: CameAt,
    id: u32,
    len: u8,
    extended: bool,
    /// `at` is its stamp.
    is_stamped: bool,
}

impl Read {
    fn frame(&self) -> CanRxFrame {
        CanRxFrame {
            id: self.id,
            extended: self.extended,
            len: usize::from(self.len),
            stamp: self.is_stamped.then_some(self.at.latest),
        }
    }
}

/// The oldest frame a bus received that was not passed on yet.
struct Slot<const LEN: usize> {
    read: Option<Read>,
    data: [u8; LEN],
}

impl<const LEN: usize> Slot<LEN> {
    const EMPTY: Self = Slot {
        read: None,
        data: [0; LEN],
    };

    /// The frame, of `bus`.
    fn copy(&self, bus: usize) -> Option<(CopyFrame<'_>, CameAt)> {
        let read = self.read?;
        let copy = CopyFrame {
            bus,
            id: read.id,
            extended: read.extended,
            data: &self.data[..usize::from(read.len)],
        };
        Some((copy, read.at))
    }
}

/// The receive half: passes on the first copy of every frame, see [RedundantCan].
///
/// The drivers' own [receive](CanRx::receive) has to wait while its bus does not work, not to fail: an error of one of
/// them is returned. Without timestamps ([CanRxFrame::stamp]) the receive queue of each driver holds at most 31 frames,
/// see [CopyMatcher].
pub struct RedundantRx<
    'a,
    M: RawMutex,
    T,
    C,
    R,
    const BUSES: usize,
    const FRAMES: usize = 32,
    const LEN: usize = 8,
> {
    can: &'a RedundantCan<M, T, C, BUSES>,
    drivers: [R; BUSES],
    copies: CopyMatcher<BUSES, FRAMES>,
    slots: [Slot<LEN>; BUSES],
    /// The bus to look at first, so that all queues are read in turn.
    turn: usize,
    /// When every queue was last seen empty. What is found waiting came after this.
    empty_at: Instant,
}

impl<M, T, C, R, const BUSES: usize, const FRAMES: usize, const LEN: usize>
    RedundantRx<'_, M, T, C, R, BUSES, FRAMES, LEN>
where
    M: RawMutex,
    T: CanQueue,
    C: Clock,
    R: CanRx,
{
    /// Reads what the buses already received into the empty slots, without waiting. False when all are still empty.
    ///
    /// The drivers are polled with the waker of the task: one that recovers from bus-off starts a timer with it.
    fn fill(&mut self, cx: &mut Context<'_>) -> Result<bool, RedundantError<R::Error>> {
        let mut is_any_full = false;
        for (bus, (driver, slot)) in self.drivers.iter_mut().zip(&mut self.slots).enumerate() {
            if slot.read.is_none()
                && let Poll::Ready(read) = pin!(driver.receive(&mut slot.data)).poll(cx)
            {
                let frame = read.map_err(|error| RedundantError::Bus { bus, error })?;
                slot.read = Some(self.can.read(frame, self.empty_at));
            }
            is_any_full |= slot.read.is_some();
        }
        Ok(is_any_full)
    }

    /// Waits for a frame of any bus, with all slots empty. Takes frames back meanwhile.
    async fn wait(&mut self) -> Result<(), RedundantError<R::Error>> {
        let can = self.can;
        self.empty_at = can.clock.now();
        let tend = async {
            if can.has_own_task.lock(Cell::get) {
                core::future::pending::<()>().await;
            }
            can.tend().await
        };
        let mut each = self.drivers.iter_mut().zip(&mut self.slots);
        let reads = core::array::from_fn::<_, BUSES, _>(|_| {
            let (driver, slot) = each.next().expect("a driver and a slot for each bus");
            driver.receive(&mut slot.data)
        });
        let (read, bus) = match select(select_array(reads), tend).await {
            Either::First(read) => read,
            Either::Second(never) => never,
        };
        self.empty_at = can.clock.now();
        let frame = read.map_err(|error| RedundantError::Bus { bus, error })?;
        self.slots[bus].read = Some(can.read(frame, self.empty_at));
        Ok(())
    }

    /// The bus whose frame goes next: one that follows what was passed on, or else one that no other slot has a frame
    /// before. The buses with an empty slot have nothing that could go before it.
    fn next(&self) -> Option<usize> {
        let mut next: Option<(usize, CopyFrame<'_>)> = None;
        for bus in (self.turn..BUSES).chain(0..self.turn) {
            let Some((copy, at)) = self.slots[bus].copy(bus) else {
                continue;
            };
            if self.copies.look(&copy, at) != (Arrival::First { gap: true }) {
                return Some(bus);
            }
            if next.is_none_or(|(_, first)| copy.precedes(&first)) {
                next = Some((bus, copy));
            }
        }
        next.map(|(bus, _)| bus)
    }
}

impl<M, T, C, R, const BUSES: usize, const FRAMES: usize, const LEN: usize> CanRx
    for RedundantRx<'_, M, T, C, R, BUSES, FRAMES, LEN>
where
    M: RawMutex,
    T: CanQueue,
    C: Clock,
    R: CanRx,
{
    type Error = RedundantError<R::Error>;

    /// Waits for a frame that is not a copy. Cancel-safe.
    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Self::Error> {
        loop {
            if !poll_fn(|cx| Poll::Ready(self.fill(cx))).await? {
                self.wait().await?;
                continue;
            }
            let Some(bus) = self.next() else { continue };
            self.turn = if bus + 1 == BUSES { 0 } else { bus + 1 };
            let slot = &mut self.slots[bus];
            let Some((copy, at)) = slot.copy(bus) else {
                continue;
            };
            let arrival = self.copies.take(&copy, at);
            let health = self.copies.health();
            self.can.with(|shared| shared.rx = health);
            let read = slot.read.take();
            if let (Arrival::First { .. }, Some(read)) = (arrival, read) {
                let frame = read.frame();
                buf[..frame.len].copy_from_slice(&slot.data[..frame.len]);
                return Ok(frame);
            }
        }
    }

    /// Of all controllers. Another bus may have brought the frames all the same.
    fn take_rx_overflows(&mut self) -> u32 {
        let each = self.drivers.iter_mut();
        each.fold(0, |sum, driver| {
            sum.saturating_add(driver.take_rx_overflows())
        })
    }
}
