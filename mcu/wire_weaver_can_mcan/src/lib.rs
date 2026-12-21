//! The CAN medium of `ww_device` ([CanSink](ww_device::can::CanSink), [CanSource](ww_device::can::CanSource)) on
//! the mcan driver of Bosch M_CAN controllers (STM32 FDCAN: G0, H7).
//!
//! [McanCan] owns an [FdCan] in normal operation and lends out its two halves, [McanTx] and [McanRx], which may
//! wait at the same time from different tasks. The interrupt handlers of the instance call [on_interrupt], which
//! wakes them.
//!
//! - **Order.** Frames go through the TX FIFO only, so they leave in the order they were queued (TXBC.TFQM = 0,
//!   no dedicated TX buffers). This also keeps the frames out of ES0548 2.15.2 "Tx FIFO messages inverted under
//!   specific buffer usage and priority setting", which needs a dedicated TX buffer next to the FIFO.
//! - **Receive.** Frames are read from RX FIFO 0, where mcan's default global filter puts every frame that matches
//!   no filter; on the H7, [set_filters] keeps out the frames for other nodes. A lost frame (IR.RF0L) is counted by [McanRx::take_rx_overflows]. Remote frames carry no data and
//!   are skipped.
//! - **Frames.** Classic or CAN FD, chosen once by [TxFormat]; received frames of both kinds are read.
#![no_std]

use core::cell::RefCell;
use core::future::poll_fn;
use core::task::Poll;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::waitqueue::AtomicWaker;
use mcan::pac::message_ram::FrameFormat;
#[cfg(feature = "h7")]
use mcan::{ConfigMode, ExtendedFilter, FilterAction, FilterMatch, config::GlobalFilter};
use mcan::{
    ExtendedId, FdCan, FdCanInstance, Id, InterruptLine, Interrupts, NormalOperationMode, RxFifo,
    TxFrameHeader,
};
#[cfg(feature = "h7")]
use ww_device::can::CanFilter;
use ww_device::can::{CanRx, CanRxFrame, CanTx};

/// Takes the extended frames `filters` accept into RX FIFO 0 and rejects every other frame in the controller, so that
/// the node is not interrupted by the traffic of others. The filters written before are dropped.
///
/// A node takes `CanFilter::to_node(own)` and `CanFilter::ALL`, a Chorus node `CanFilter::to_node(own)` and
/// `CanFilter::MULTICAST`.
///
/// Fails when the message RAM layout of `can` has fewer 29-bit filters; the frames that match none are not rejected
/// then. The G0 controllers are not supported: mcan has no filter elements for them.
#[cfg(feature = "h7")]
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
        return Err(Error::Driver(mcan::Error::FilterIndexOutOfRange));
    }
    can.set_global_filter(GlobalFilter::reject_all());
    Ok(())
}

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
    Driver(mcan::Error),
    /// The identifier is wider than 29 bits.
    Identifier,
}

impl From<mcan::Error> for Error {
    fn from(e: mcan::Error) -> Self {
        Error::Driver(e)
    }
}

/// Wakers of the two halves of one instance.
struct Wakers {
    tx: AtomicWaker,
    rx: AtomicWaker,
}

impl Wakers {
    const fn new() -> Self {
        Self {
            tx: AtomicWaker::new(),
            rx: AtomicWaker::new(),
        }
    }
}

/// One per FDCAN instance (H7 has three). A static because the interrupt handler has nothing else to reach them
/// through: it only knows its instance.
static WAKERS: [Wakers; 3] = [Wakers::new(), Wakers::new(), Wakers::new()];

fn wakers(instance: FdCanInstance) -> &'static Wakers {
    &WAKERS[instance as usize]
}

/// Interrupt handler. Call it from both interrupt vectors of the instance instead of [mcan::on_interrupt]: it
/// runs that, then wakes the instance's [McanTx] and [McanRx].
pub fn on_interrupt(instance: FdCanInstance, line: InterruptLine) {
    mcan::on_interrupt(instance, line);
    let wakers = wakers(instance);
    wakers.tx.wake();
    wakers.rx.wake();
}

/// An FDCAN instance in normal operation, shared by its [McanTx] and [McanRx].
pub struct McanCan {
    can: Mutex<CriticalSectionRawMutex, RefCell<FdCan<NormalOperationMode>>>,
    instance: FdCanInstance,
    format: TxFormat,
}

impl McanCan {
    /// Takes `can`, which must be `instance` (mcan doesn't say which one an [FdCan] is), and enables the
    /// interrupts the halves wait on: a new frame in RX FIFO 0 and a finished transmission. Both interrupt vectors
    /// of the instance must call [on_interrupt] and be unmasked in the NVIC.
    pub fn new(
        mut can: FdCan<NormalOperationMode>,
        instance: FdCanInstance,
        format: TxFormat,
    ) -> Self {
        can.enable_interrupts(
            Interrupts::rx_fifo_new_message(RxFifo::Fifo0).union(Interrupts::TX_COMPLETED),
        );
        Self {
            can: Mutex::new(RefCell::new(can)),
            instance,
            format,
        }
    }

    /// The transmit and receive halves, for [CanSink](ww_device::can::CanSink) and
    /// [CanSource](ww_device::can::CanSource).
    pub fn split(&self) -> (McanTx<'_>, McanRx<'_>) {
        (McanTx { can: self }, McanRx { can: self })
    }

    /// Runs `f` on the driver, e.g. to read the error counters or the protocol status. Interrupts are masked
    /// meanwhile.
    pub fn lock<R>(&self, f: impl FnOnce(&mut FdCan<NormalOperationMode>) -> R) -> R {
        self.can.lock(|can| f(&mut can.borrow_mut()))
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

    /// Waits for a free TX FIFO element, then queues the frame with an extended identifier.
    async fn send(&mut self, id: u32, data: &[u8]) -> Result<(), Error> {
        let header = self.can.header(id)?;
        let waker = &wakers(self.can.instance).tx;
        poll_fn(|cx| {
            // Registered before the check, so a transmission that finishes in between still wakes this task.
            waker.register(cx.waker());
            self.can.lock(|can| {
                if can.tx_queue_is_full() {
                    return Poll::Pending;
                }
                Poll::Ready(can.transmit(header, data).map(drop).map_err(Error::from))
            })
        })
        .await
    }
}

/// The receive half: reads RX FIFO 0.
pub struct McanRx<'a> {
    can: &'a McanCan,
}

impl CanRx for McanRx<'_> {
    type Error = Error;

    /// Waits for a data frame and copies its data into `buf`, which must hold the longest frame of the bus (8
    /// bytes, 64 with CAN FD); a shorter one fails with [mcan::Error::BufferTooSmall] and keeps the frame.
    /// Cancel-safe: a frame is taken out of the FIFO only by the poll that returns it.
    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Error> {
        let waker = &wakers(self.can.instance).rx;
        poll_fn(|cx| {
            waker.register(cx.waker());
            self.can.lock(|can| {
                loop {
                    match can.receive_fifo(RxFifo::Fifo0, buf) {
                        Ok(Some((header, _))) if header.rtr => continue,
                        Ok(Some((header, len))) => {
                            let (id, extended) = match header.id {
                                Id::Standard(id) => (u32::from(id.as_raw()), false),
                                Id::Extended(id) => (id.as_raw(), true),
                            };
                            return Poll::Ready(Ok(CanRxFrame { id, extended, len }));
                        }
                        Ok(None) => return Poll::Pending,
                        Err(e) => return Poll::Ready(Err(e.into())),
                    }
                }
            })
        })
        .await
    }

    /// 1 when RX FIFO 0 lost a frame since the last call (IR.RF0L; the flag doesn't say how many), else 0.
    fn take_rx_overflows(&mut self) -> u32 {
        self.can
            .lock(|can| u32::from(can.take_rx_fifo_message_lost(RxFifo::Fifo0)))
    }
}
