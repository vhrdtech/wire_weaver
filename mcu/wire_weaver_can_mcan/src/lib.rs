//! The CAN medium of `ww_device` ([CanSink](ww_device::can::CanSink), [CanSource](ww_device::can::CanSource)) on
//! the canzone driver of Bosch M_CAN controllers (STM32 FDCAN: G0, H7).
//!
//! [McanCan] owns an [FdCan] in normal operation and lends out its two halves, [McanTx] and [McanRx], which may
//! wait at the same time from different tasks. The interrupt handlers of the instance call [on_interrupt], which
//! wakes them.
//!
//! - **Order.** Frames go through the TX FIFO only, so they leave in the order they were queued (TXBC.TFQM = 0,
//!   no dedicated TX buffers). This also keeps the frames out of ES0548 2.15.2 "Tx FIFO messages inverted under
//!   specific buffer usage and priority setting", which needs a dedicated TX buffer next to the FIFO.
//! - **Nobody listens.** A controller repeats a frame no node acknowledges for ever, so on a bus without another
//!   node the TX FIFO never empties. A frame that finds no room within the send timeout ([SEND_TIMEOUT], or
//!   [McanCan::with_send_timeout]) fails with [Error::SendTimeout] and the waiting frames are dropped, so the server
//!   goes on serving its other links.
//! - **Receive.** Frames are read from RX FIFO 0, where canzone's default global filter puts every frame that matches
//!   no filter; [set_filters] keeps out the frames for other nodes. A lost frame (IR.RF0L) is counted by
//!   [McanRx::take_rx_overflows]. Remote frames carry no data and are skipped.
//! - **Time.** With [McanCan::with_timestamps] received frames carry the time they started, and [on_interrupt] reads
//!   when each marked frame started from the TX event FIFO, for [CanTx::take_tx_stamp]: the node follows its bus's time
//!   and can be its master.
//! - **Changes while running.** [McanCan::reconfigure] takes the controller off the bus for a new node id's filters
//!   or another bit rate, and back on it.
//! - **Frames.** Classic or CAN FD, chosen once by [TxFormat]; received frames of both kinds are read.
#![no_std]

mod stamps;

use core::cell::RefCell;
use core::future::poll_fn;
use core::task::Poll;

use canzone::pac::message_ram::FrameFormat;
use canzone::{
    ConfigMode, ExtendedFilter, ExtendedId, FdCan, FdCanInstance, FilterAction, FilterMatch, Id,
    InterruptLine, Interrupts, NormalOperationMode, RxFifo, TxFrameHeader, config::GlobalFilter,
};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::waitqueue::AtomicWaker;
use embassy_time::{Duration, with_timeout};
use ww_device::Instant;
use ww_device::can::{CanFilter, CanRx, CanRxFrame, CanTx, TxStamp, instant_of};

/// Takes the extended frames `filters` accept into RX FIFO 0 and rejects every other frame in the controller, so that
/// the node is not interrupted by the traffic of others. The filters written before are dropped.
///
/// A node takes `CanFilter::to_node(own)` and `CanFilter::ALL`, a Chorus node `CanFilter::to_node(own)` and
/// `CanFilter::MULTICAST`.
///
/// Fails when `can` has fewer 29-bit filters (8 on the G0, those of the message RAM layout on the H7); the frames
/// that match none are not rejected then.
pub fn set_filters(can: &mut FdCan<ConfigMode>, filters: &[CanFilter]) -> Result<(), Error> {
    let (_, elements) = can.filter_counts();
    let mut filters = filters.iter();
    for index in 0..elements {
        let element = match filters.next() {
            Some(filter) => Some(ExtendedFilter {
                matching: FilterMatch::Mask {
                    id: ExtendedId::new(filter.id).ok_or(Error::Identifier)?,
                    mask: ExtendedId::new(filter.mask).ok_or(Error::Identifier)?,
                },
                action: FilterAction::StoreInFifo0,
            }),
            None => None,
        };
        can.set_extended_filter(index, element)?;
    }
    if filters.next().is_some() {
        return Err(Error::Driver(canzone::Error::FilterIndexOutOfRange));
    }
    can.set_global_filter(GlobalFilter::reject_all());
    Ok(())
}

/// How long [McanTx] waits for room in the TX FIFO by default. Every frame of a busy bus goes out within it: at 125
/// kbit/s the three classic frames of the G0's FIFO take 4 ms, the 32 of an H7's 40 ms.
pub const SEND_TIMEOUT: Duration = Duration::from_millis(100);

/// The frame kind [McanTx] sends.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum TxFormat {
    /// Classic CAN, at most 8 data bytes.
    Classic,
    /// CAN FD, at most 64 data bytes, the data phase at the data bit rate when `bit_rate_switching` is set.
    Fd { bit_rate_switching: bool },
}

/// Why a frame could not be sent or received.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    /// The driver refused the frame or the read, e.g. a data length the frame kind can't carry.
    Driver(canzone::Error),
    /// The identifier is wider than 29 bits.
    Identifier,
    /// No room in the TX FIFO within the send timeout: no other node acknowledges, the controller is bus-off, or
    /// more urgent frames hold the bus. The frames in the FIFO were dropped too.
    SendTimeout,
    /// The controller did not come back on the bus after [McanCan::reconfigure].
    OffBus,
}

impl From<canzone::Error> for Error {
    fn from(e: canzone::Error) -> Self {
        Error::Driver(e)
    }
}

/// Wakers of one instance: of its two halves and of a reconfigure that waits for the last frame to go out.
struct Wakers {
    tx: AtomicWaker,
    rx: AtomicWaker,
    idle: AtomicWaker,
}

impl Wakers {
    const fn new() -> Self {
        Self {
            tx: AtomicWaker::new(),
            rx: AtomicWaker::new(),
            idle: AtomicWaker::new(),
        }
    }
}

/// One per FDCAN instance (H7 has three). A static because the interrupt handler has nothing else to reach them
/// through: it only knows its instance.
static WAKERS: [Wakers; 3] = [Wakers::new(), Wakers::new(), Wakers::new()];

fn wakers(instance: FdCanInstance) -> &'static Wakers {
    &WAKERS[instance as usize]
}

/// Interrupt handler. Call it from both interrupt vectors of the instance instead of [canzone::on_interrupt]: it
/// runs that, takes the stamps of the marked frames that went out, then wakes the instance's [McanTx] and [McanRx].
pub fn on_interrupt(instance: FdCanInstance, line: InterruptLine) {
    canzone::on_interrupt(instance, line);
    stamps::read_events(instance);
    let wakers = wakers(instance);
    wakers.tx.wake();
    wakers.rx.wake();
    wakers.idle.wake();
}

/// Where the controller is.
enum State {
    Running(FdCan<NormalOperationMode>),
    /// A reconfigure could not bring it back on the bus.
    Stopped(FdCan<ConfigMode>),
    /// A reconfigure has it.
    Taken,
}

/// An FDCAN instance in normal operation, shared by its [McanTx] and [McanRx].
pub struct McanCan {
    can: Mutex<CriticalSectionRawMutex, RefCell<State>>,
    instance: FdCanInstance,
    format: TxFormat,
    send_timeout: Duration,
    counter: Option<Counter>,
}

/// See [McanCan::with_timestamps].
type Counter = fn() -> (Instant, u16);

impl McanCan {
    /// Takes `can` and enables the interrupts the halves wait on: a new frame in RX FIFO 0 and a finished
    /// transmission. Both interrupt vectors of its instance must call [on_interrupt] and be unmasked in the NVIC.
    pub fn new(mut can: FdCan<NormalOperationMode>, format: TxFormat) -> Self {
        can.enable_interrupts(
            Interrupts::rx_fifo_new_message(RxFifo::Fifo0).union(Interrupts::TX_COMPLETED),
        );
        stamps::stop(can.instance());
        Self {
            instance: can.instance(),
            can: Mutex::new(RefCell::new(State::Running(can))),
            format,
            send_timeout: SEND_TIMEOUT,
            counter: None,
        }
    }

    /// How long a frame waits for room in the TX FIFO instead of [SEND_TIMEOUT]: longer on a slow bus with much
    /// traffic of a higher priority.
    #[must_use]
    pub fn with_send_timeout(self, send_timeout: Duration) -> Self {
        Self {
            send_timeout,
            ..self
        }
    }

    /// Received frames carry the time they started ([CanRxFrame::stamp]), so the node can follow its bus's time
    /// (CBUS-5). Marked frames are stamped too ([CanTx::take_tx_stamp]), so the node can be its master. On the H7 that
    /// takes a TX event FIFO in the message RAM layout (4 elements are plenty), without one the node only follows.
    ///
    /// `counter` reads the server's clock and the controller's timestamp counter together, in one critical
    /// section: a free running 16-bit timer at 1 MHz (TIM3 on STM32), which the firmware selects as the controller's
    /// timestamp source (`TSCC.TSS = 10`). The controller's own counter ticks in bit times, which CAN FD changes in the
    /// middle of a frame. A frame must be read, and the interrupt served, within 65 ms.
    #[must_use]
    pub fn with_timestamps(self, counter: fn() -> (Instant, u16)) -> Self {
        self.lock(|can| {
            if can.tx_event_capacity() > 0 {
                stamps::start(can.instance(), can.tx_event_reader(), counter);
                can.enable_interrupts(
                    Interrupts::TX_EVENT_FIFO_NEW_ENTRY
                        .union(Interrupts::TX_EVENT_FIFO_ELEMENT_LOST),
                );
            }
        });
        Self {
            counter: Some(counter),
            ..self
        }
    }

    /// The transmit and receive halves, for [CanSink](ww_device::can::CanSink) and
    /// [CanSource](ww_device::can::CanSource).
    pub fn split(&self) -> (McanTx<'_>, McanRx<'_>) {
        (McanTx { can: self }, McanRx { can: self })
    }

    /// Runs `f` on the driver, e.g. to read the error counters or the protocol status. Interrupts are masked
    /// meanwhile. `None` while [McanCan::reconfigure] has the controller, or after it failed to come back.
    pub fn lock<R>(&self, f: impl FnOnce(&mut FdCan<NormalOperationMode>) -> R) -> Option<R> {
        self.can.lock(|can| match &mut *can.borrow_mut() {
            State::Running(can) => Some(f(can)),
            State::Stopped(_) | State::Taken => None,
        })
    }

    /// Takes the controller off the bus, runs `f` on it and goes back on the bus: [set_filters] after the node got
    /// another node id, a new bit timing after a bit rate change.
    ///
    /// The frames in the TX FIFO go out first, for at most the send timeout: the answer to the request that asked for
    /// the change is one of them. What is left then, and frames received but not read, are dropped. The controller
    /// goes back on the bus also when `f` fails, with what `f` had set by then. When it can't, [McanTx] fails with [Error::OffBus] until a
    /// later call succeeds. Interrupts are not masked meanwhile.
    pub async fn reconfigure<R>(
        &self,
        f: impl FnOnce(&mut FdCan<ConfigMode>) -> Result<R, Error>,
    ) -> Result<R, Error> {
        let waker = &wakers(self.instance).idle;
        let sent = poll_fn(|cx| {
            waker.register(cx.waker());
            match self.lock(|can| can.is_idle()) {
                Some(false) => Poll::Pending,
                Some(true) | None => Poll::Ready(()),
            }
        });
        // nobody acknowledges them: they are dropped
        let _ = with_timeout(self.send_timeout, sent).await;
        let put = |state| self.can.lock(|can| can.replace(state));
        let mut can = match put(State::Taken) {
            State::Running(can) => match can.into_config_mode() {
                Ok(can) => can,
                Err((e, can)) => {
                    put(State::Running(can));
                    return Err(e.into());
                }
            },
            State::Stopped(can) => can,
            State::Taken => return Err(Error::OffBus),
        };
        let result = f(&mut can);
        let back = match can.into_normal() {
            Ok(can) => {
                put(State::Running(can));
                Ok(())
            }
            Err((e, can)) => {
                put(State::Stopped(can));
                Err(Error::from(e))
            }
        };
        let wakers = wakers(self.instance);
        wakers.tx.wake();
        wakers.rx.wake();
        back.and(result)
    }

    /// How many stamps of marked frames were lost since the last call: the interrupt came too late for the TX event FIFO
    /// (counted once per interrupt, the controller doesn't tell how many), or nobody took them.
    pub fn take_lost_tx_stamps(&self) -> u32 {
        stamps::take_lost(self.instance)
    }

    /// Whether a reconfigure left the controller off the bus.
    fn is_stopped(&self) -> bool {
        self.can
            .lock(|can| matches!(&*can.borrow(), State::Stopped(_)))
    }

    fn header(&self, id: u32) -> Result<TxFrameHeader, Error> {
        let id = Id::Extended(ExtendedId::new(id).ok_or(Error::Identifier)?);
        Ok(match self.format {
            TxFormat::Classic => TxFrameHeader::classic(id),
            TxFormat::Fd { bit_rate_switching } => TxFrameHeader {
                frame_format: FrameFormat::FD,
                bit_rate_switching,
                ..TxFrameHeader::classic(id)
            },
        })
    }
}

/// The transmit half: queues frames in the TX FIFO.
pub struct McanTx<'a> {
    can: &'a McanCan,
}

impl CanTx for McanTx<'_> {
    type Error = Error;

    /// Waits for a free TX FIFO element, then queues the frame with an extended identifier. Without one within the
    /// send timeout, drops the frames in the FIFO and fails with [Error::SendTimeout].
    async fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), Error> {
        let header = TxFrameHeader {
            marker: mark.filter(|_| self.stamps_tx()),
            ..self.can.header(id)?
        };
        let waker = &wakers(self.can.instance).tx;
        let queued = poll_fn(|cx| {
            // Registered before the check, so a transmission that finishes in between still wakes this task.
            waker.register(cx.waker());
            let sent = self.can.lock(|can| {
                if can.tx_queue_is_full() {
                    return Poll::Pending;
                }
                Poll::Ready(can.transmit(header, data).map(drop).map_err(Error::from))
            });
            match sent {
                Some(poll) => poll,
                None if self.can.is_stopped() => Poll::Ready(Err(Error::OffBus)),
                None => Poll::Pending,
            }
        });
        match with_timeout(self.can.send_timeout, queued).await {
            Ok(result) => result,
            Err(_) => {
                self.can.lock(|can| can.cancel_pending());
                Err(Error::SendTimeout)
            }
        }
    }

    /// After [McanCan::with_timestamps], on the H7 with a TX event FIFO in the layout.
    fn stamps_tx(&self) -> bool {
        stamps::is_running(self.can.instance)
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        stamps::take(self.can.instance)
    }
}

/// The receive half: reads RX FIFO 0.
pub struct McanRx<'a> {
    can: &'a McanCan,
}

impl CanRx for McanRx<'_> {
    type Error = Error;

    /// Waits for a data frame and copies its data into `buf`, which must hold the longest frame of the bus (8
    /// bytes, 64 with CAN FD); a shorter one fails with [canzone::Error::BufferTooSmall] and keeps the frame.
    /// Cancel-safe: a frame is taken out of the FIFO only by the poll that returns it.
    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Error> {
        let waker = &wakers(self.can.instance).rx;
        poll_fn(|cx| {
            waker.register(cx.waker());
            let read = self.can.lock(|can| {
                loop {
                    match can.receive_fifo(RxFifo::Fifo0, buf) {
                        Ok(Some((header, _))) if header.rtr => continue,
                        Ok(Some((header, len))) => {
                            let (id, extended) = match header.id {
                                Id::Standard(id) => (u32::from(id.as_raw()), false),
                                Id::Extended(id) => (id.as_raw(), true),
                            };
                            let stamp = self.can.counter.map(|counter| {
                                let (now, counter) = counter();
                                instant_of(now, counter, header.timestamp)
                            });
                            return Poll::Ready(Ok(CanRxFrame {
                                id,
                                extended,
                                len,
                                stamp,
                            }));
                        }
                        Ok(None) => return Poll::Pending,
                        Err(e) => return Poll::Ready(Err(e.into())),
                    }
                }
            });
            // off the bus nothing comes in, `reconfigure` wakes this task when it is back
            read.unwrap_or(Poll::Pending)
        })
        .await
    }

    /// 1 when RX FIFO 0 lost a frame since the last call (IR.RF0L; the flag doesn't say how many), else 0.
    fn take_rx_overflows(&mut self) -> u32 {
        self.can
            .lock(|can| u32::from(can.take_rx_fifo_message_lost(RxFifo::Fifo0)))
            .unwrap_or_default()
    }
}
