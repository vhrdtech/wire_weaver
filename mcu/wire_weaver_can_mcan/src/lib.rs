//! The CAN medium of `ww_device` ([CanSink](ww_device::can::CanSink), [CanSource](ww_device::can::CanSource)) on
//! the canzone driver of Bosch M_CAN controllers (STM32 FDCAN: G0, H7).
//!
//! [McanCan] owns an [FdCan] in normal operation and lends out its two halves, [McanTx] and [McanRx], which may
//! wait at the same time from different tasks. The interrupt handlers of the instance call [on_interrupt], which
//! wakes them.
//!
//! - **Order.** Frames go through the TX FIFO only, so they leave in the order they were queued (TXBC.TFQM = 0,
//!   no dedicated TX buffers). This also keeps the frames out of ES0548 2.15.2 "Tx FIFO messages inverted under
//!   specific buffer usage and priority setting", which needs a dedicated TX buffer next to the FIFO. Only
//!   `McanCan::split_held_with_stop_buffer` uses one, on the STM32H7, and keeps to the workaround.
//! - **Nobody listens.** A controller repeats a frame no node acknowledges for ever, so on a bus without another
//!   node the TX FIFO never empties. A frame that finds no room within the send timeout ([SEND_TIMEOUT], or
//!   [McanCan::with_send_timeout]) fails with [Error::SendTimeout] and the waiting frames are dropped, so the server
//!   goes on serving its other links.
//! - **Bus-off.** A controller that made too many errors leaves the bus. The halves bring it back after a wait that
//!   grows while the fault stays ([BusOffRecovery], [McanCan::with_bus_off_recovery]), so a short or a broken wire is
//!   not met with constant attempts. Leave `automatic_bus_off_recovery` of canzone off: with it on, the interrupt
//!   handler brings the controller back at once, each time. On a single bus the waiting frames stay in the TX FIFO and
//!   go out after the wait: without them a message would lack its middle, which ends the session.
//! - **Two redundant buses.** With the feature `redundant`, `McanCan::split_redundant` gives a transmit half that is a
//!   `ww_device::can::CanQueue`. There, the interrupt drops the waiting frames at bus-off, as the other bus has them.
//! - **Several controllers.** Every FDCAN instance has its own wakers, queues and stamps, so a [McanCan] each works at
//!   the same time. On the STM32G0 the instances share their interrupt vectors, see [on_interrupt].
//! - **Receive.** [on_interrupt] moves the frames of RX FIFO 0 into the firmware's [RxQueue], so none is lost while the
//!   server sends or runs a handler. canzone's default global filter puts every frame that matches no filter there;
//!   [set_filters] keeps out the frames for other nodes. Slots and stops have room of their own in the queue. A lost
//!   frame is counted by [McanRx::take_rx_overflows]. Remote frames carry no data and are skipped.
//! - **Stops.** With a [StopReceiver], a frame of the highest priority calls a function of the firmware in an interrupt
//!   of its own, before the server gets it. Without one nothing of it is in the build.
//! - **Time.** With [McanCan::with_timestamps] received frames carry the time they started, and [on_interrupt] reads
//!   when each marked frame started from the TX event FIFO, for [CanTx::take_tx_stamp]: the node follows its bus's time
//!   and can be its leader.
//! - **Waits.** With the feature `tx-waits`, `McanCan::with_tx_waits` measures how long each frame waited before it went
//!   on the bus, by priority, for debugging a bus. Without the feature it takes no flash and no RAM.
//! - **Schedules, stops and old values.** With the feature `hold`, `McanCan::split_held` gives a transmit half whose
//!   waiting frames can be taken back: for a schedule, for a stop that passes them, and when a value is too old.
//! - **Slots.** With the feature `slot-timer`, `McanSlotTimer` is the timer of a schedule: a channel of the timer that
//!   the firmware gives it, with the interrupt priorities explained. `McanCan::with_slot_dma` has another channel of that
//!   timer and a DMA channel start the frames of slots, whatever the CPU does then. `slot-interrupt` leaves the DMA out.
//! - **Changes while running.** [McanCan::reconfigure] takes the controller off the bus for a new node id's filters
//!   or another bit rate, and back on it.
//! - **Frames.** Classic or CAN FD, chosen once by [TxFormat]; received frames of both kinds are read.
#![no_std]

mod bus_off;
#[cfg(feature = "hold")]
mod hold;
mod received;
#[cfg(feature = "redundant")]
mod redundant;
#[cfg(any(test, feature = "slot-dma"))]
mod slot_dma;
#[cfg(any(test, feature = "slot-interrupt"))]
mod slot_timer;
mod stamps;
mod stop;
#[cfg(feature = "tx-waits")]
mod waits;

use core::cell::RefCell;
use core::future::{Future, poll_fn};
use core::pin::pin;
use core::task::{Context, Poll};

use canzone::pac::message_ram::FrameFormat;
use canzone::{
    ConfigMode, ExtendedFilter, ExtendedId, FdCan, FdCanInstance, FilterAction, FilterMatch, Id,
    InterruptLine, Interrupts, NormalOperationMode, RxFifo, TxFrameHeader, config::GlobalFilter,
};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::waitqueue::AtomicWaker;
use embassy_time::{Duration, Timer, with_timeout};
use ww_device::can::{CanFilter, CanRx, CanRxFrame, CanTx, TxStamp};
use ww_device::{Instant, Priority};

use bus_off::Step;
pub use bus_off::{BusOffRecovery, GOOD_AFTER};
#[cfg(feature = "hold")]
pub use hold::{Buses, HoldAge, McanHeldTx, McanHold};
pub use received::{RxLost, RxQueue};
#[cfg(feature = "redundant")]
pub use redundant::McanRedundantTx;
#[cfg(feature = "slot-dma")]
pub use slot_dma::{McanSlotDma, SlotDmaChannel, SlotDmaWords};
#[cfg(feature = "slot-interrupt")]
pub use slot_timer::McanSlotTimer;
pub use stop::{REPEAT_WINDOW, Stop, StopReceiver, set_filters_with_stop};
#[cfg(feature = "tx-waits")]
pub use waits::TxWaits;

/// Takes the extended frames `filters` accept into RX FIFO 0 and rejects every other frame in the controller, so that
/// the node is not interrupted by the traffic of others. The filters written before are dropped.
///
/// `ww_device::can::CanFilters::of_node` makes those of a node, for itself, for all nodes and for the groups it is in.
///
/// Fails when `can` has fewer 29-bit filters (8 on the G0, those of the message RAM layout on the H7); the frames
/// that match none are not rejected then.
pub fn set_filters(can: &mut FdCan<ConfigMode>, filters: &[CanFilter]) -> Result<(), Error> {
    let all = filters.iter();
    write_filters(can, all.map(|filter| (*filter, FilterAction::StoreInFifo0)))
}

/// Writes `filters` in their order, disables the elements after them and rejects what matches none.
fn write_filters(
    can: &mut FdCan<ConfigMode>,
    mut filters: impl Iterator<Item = (CanFilter, FilterAction)>,
) -> Result<(), Error> {
    let (_, elements) = can.filter_counts();
    for index in 0..elements {
        let element = match filters.next() {
            Some((filter, action)) => Some(ExtendedFilter {
                matching: FilterMatch::Mask {
                    id: ExtendedId::new(filter.id).ok_or(Error::Identifier)?,
                    mask: ExtendedId::new(filter.mask).ok_or(Error::Identifier)?,
                },
                action,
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
/// runs that, takes the received frames and the stamps of the marked frames that went out, and wakes the instance's
/// [McanTx] and [McanRx] when there is something for them to do.
///
/// On the STM32G0 FDCAN1 and FDCAN2 share both vectors (`TIM16_FDCAN_IT0`, `TIM17_FDCAN_IT1`): with both in use, each
/// handler calls this once per instance. On the STM32H7 every instance has vectors of its own.
///
/// With a [StopReceiver], line 1 belongs to [StopReceiver::on_interrupt], and only line 0 calls this.
pub fn on_interrupt(instance: FdCanInstance, line: InterruptLine) {
    // What wakes the receive half, which is the server's task. A reason that is missing here hangs the server:
    //
    // - A frame was put into the queue. Whoever reads it out of the controller wakes for it, in `received::read_frames` and
    //   `read_frame`: this interrupt, that of the other controller on an STM32G0, or that of a schedule. A stop does so in
    //   `StopReceiver::on_interrupt`.
    // - The controller is off the bus or came back. `McanCan::keep_on_bus` then waits with a timer of the task, and only a
    //   poll starts that. An error passive controller needs nothing: it stays on the bus.
    // - `hold::tend` has something to do that no interrupt does, see `Held::is_due`. A value that is queued with an
    //   earlier end than the timer has wakes by itself, in `McanHeldTx::set_timer`.
    // - The controller was reconfigured or restarted, in `McanCan::through_config`.
    //
    // A frame that went out or was cancelled is none: the transmit half waits for that with wakers of its own. Nor is a
    // stamp: the time of the bus asks for it at a time of its own (`TimeLeader::poll_at`).
    canzone::on_interrupt(instance, line);
    // first: a stop and the frames that are held go back at once, and no waiting frame outlives a bus-off
    #[cfg(feature = "hold")]
    let has_changed = hold::on_interrupt(instance);
    #[cfg(not(feature = "hold"))]
    let has_changed = true;
    #[cfg(feature = "redundant")]
    redundant::on_change(instance);
    read_all_frames(instance);
    stamps::read_events(instance);
    let wakers = wakers(instance);
    // a received frame makes no room, and a sender that is woken tries again, which takes long on an STM32G0
    if has_changed {
        wakers.tx.wake();
        wakers.idle.wake();
    }
    // the last look: a change after it comes with an interrupt of its own
    if received::is_bus_off_due(instance) {
        wakers.rx.wake();
    }
}

/// Takes the received frames out of `instance`. On the STM32G0 also out of the other controller, whose interrupt waits
/// for this one: its FIFO holds 3 frames, and the work for one controller can take longer than those need to come.
fn read_all_frames(instance: FdCanInstance) {
    received::read_frames(instance);
    #[cfg(feature = "g0")]
    match instance {
        FdCanInstance::FdCan1 => received::read_frames(FdCanInstance::FdCan2),
        FdCanInstance::FdCan2 => received::read_frames(FdCanInstance::FdCan1),
    }
}

/// Where the controller is.
enum State {
    Running(FdCan<NormalOperationMode>),
    /// A reconfigure could not bring it back on the bus.
    Stopped(FdCan<ConfigMode>),
    /// A reconfigure has it.
    Taken,
}

impl State {
    fn running(&mut self) -> Option<&mut FdCan<NormalOperationMode>> {
        match self {
            State::Running(can) => Some(can),
            State::Stopped(_) | State::Taken => None,
        }
    }
}

/// An FDCAN instance in normal operation, shared by its [McanTx] and [McanRx].
pub struct McanCan {
    can: Mutex<CriticalSectionRawMutex, RefCell<State>>,
    instance: FdCanInstance,
    format: TxFormat,
    send_timeout: Duration,
    bus_off: Mutex<CriticalSectionRawMutex, RefCell<bus_off::Tracker>>,
    #[cfg(feature = "redundant")]
    watch: Mutex<CriticalSectionRawMutex, RefCell<redundant::Watch>>,
    #[cfg(feature = "slot-dma")]
    slot_dma: Mutex<CriticalSectionRawMutex, RefCell<Option<McanSlotDma>>>,
}

/// See [McanCan::with_timestamps].
type Counter = fn() -> (Instant, u16);

impl McanCan {
    /// Takes `can` and enables the interrupts the halves wait on: a new frame in RX FIFO 0, a finished transmission,
    /// and bus-off. Both interrupt vectors of its instance must call [on_interrupt] and be unmasked in the NVIC.
    ///
    /// `rx_queue` is a `static` of the firmware, where received frames wait for the server.
    pub fn new<const FRAMES: usize, const LEN: usize, const STOPS: usize, const URGENT: usize>(
        mut can: FdCan<NormalOperationMode>,
        format: TxFormat,
        rx_queue: &'static mut RxQueue<FRAMES, LEN, STOPS, URGENT>,
    ) -> Self {
        stamps::stop(can.instance());
        // enables the interrupt of a new frame
        let fifo = can.rx_fifo_receiver(RxFifo::Fifo0);
        received::start(can.instance(), fifo, can.status_reader(), rx_queue);
        can.enable_interrupts(Interrupts::TX_COMPLETED.union(Interrupts::BUS_OFF));
        #[cfg(feature = "redundant")]
        can.enable_interrupts(Interrupts::TX_CANCELLATION_FINISHED);
        Self {
            instance: can.instance(),
            can: Mutex::new(RefCell::new(State::Running(can))),
            format,
            send_timeout: SEND_TIMEOUT,
            bus_off: Mutex::new(RefCell::new(bus_off::Tracker::new(BusOffRecovery::DEFAULT))),
            #[cfg(feature = "redundant")]
            watch: Mutex::new(RefCell::new(redundant::Watch::new())),
            #[cfg(feature = "slot-dma")]
            slot_dma: Mutex::new(RefCell::new(None)),
        }
    }

    /// [McanCan::new] with a function of the firmware for stops, see [StopReceiver] for what else it takes. `rx_queue`
    /// keeps room for `STOPS` of them, at least one.
    ///
    /// The frames of the highest priority reach the server as without `stop`, after the function ran. A stop passes the
    /// frames of lower priorities that wait.
    pub fn new_with_stop<
        const FRAMES: usize,
        const LEN: usize,
        const STOPS: usize,
        const URGENT: usize,
    >(
        can: FdCan<NormalOperationMode>,
        format: TxFormat,
        rx_queue: &'static mut RxQueue<FRAMES, LEN, STOPS, URGENT>,
        stop: &'static StopReceiver,
    ) -> Self {
        const { assert!(STOPS > 0, "a full queue would lose the stop") };
        let this = Self::new(can, format, rx_queue);
        // after the queue is there: the first stop may wait already
        this.lock(|can| stop.start(can));
        this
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

    /// How long the controller waits before it comes back from bus-off instead of [BusOffRecovery::DEFAULT].
    #[must_use]
    pub fn with_bus_off_recovery(self, recovery: BusOffRecovery) -> Self {
        Self {
            bus_off: Mutex::new(RefCell::new(bus_off::Tracker::new(recovery))),
            ..self
        }
    }

    /// Received frames carry the time they started ([CanRxFrame::stamp]), so the node can follow its bus's time
    /// (CBUS-5). Marked frames are stamped too ([CanTx::take_tx_stamp]), so the node can be its leader. On the H7 that
    /// takes a TX event FIFO in the message RAM layout (4 elements are plenty), without one the node only follows.
    ///
    /// `counter` reads the server's clock and the controller's timestamp counter together, in one critical
    /// section: a free running 16-bit timer at 1 MHz (TIM3 on STM32), which the firmware selects as the controller's
    /// timestamp source (`TSCC.TSS = 10`). The controller's own counter ticks in bit times, which CAN FD changes in the
    /// middle of a frame. The interrupt must be served within 65 ms of a frame.
    ///
    /// A stamp is as fine as the server's clock: give embassy-time its feature `tick-hz-1_000_000`. At 32 768 Hz the stamps
    /// are up to 30.5 µs off, and with them the bus's time and every slot.
    #[must_use]
    pub fn with_timestamps(self, counter: fn() -> (Instant, u16)) -> Self {
        received::set_counter(self.instance, counter);
        self.lock(|can| {
            if can.tx_event_capacity() > 0 {
                stamps::start(can.instance(), can.tx_event_reader(), counter);
                can.enable_interrupts(
                    Interrupts::TX_EVENT_FIFO_NEW_ENTRY
                        .union(Interrupts::TX_EVENT_FIFO_ELEMENT_LOST),
                );
            }
        });
        self
    }

    /// The frames of slots are started by `dma`, one for each controller, from `McanSlotTimer::slot_dma`. It takes a
    /// [McanCan::split_held], whose [McanHeldTx] then has `CanHold::arm_slot`: the interrupt of a slot comes after the
    /// frame started, and only counts it.
    ///
    /// Without this call the interrupt starts the frames, as with the feature `slot-interrupt` alone. So it does for one
    /// slot when a stop or a bus-off came in between, or when the preparation took too long. With
    /// [McanCan::with_tx_waits] no frame is prepared, so it always does.
    #[cfg(feature = "slot-dma")]
    #[must_use]
    pub fn with_slot_dma(self, dma: McanSlotDma) -> Self {
        Self {
            slot_dma: Mutex::new(RefCell::new(Some(dma))),
            ..self
        }
    }

    /// Runs `f` on what starts the frames of slots, `None` without [McanCan::with_slot_dma].
    #[cfg(feature = "slot-dma")]
    fn slot_dma<T>(&self, f: impl FnOnce(&mut McanSlotDma) -> T) -> Option<T> {
        self.slot_dma.lock(|dma| dma.borrow_mut().as_mut().map(f))
    }

    /// The transmit and receive halves, for [CanSink](ww_device::can::CanSink) and
    /// [CanSource](ww_device::can::CanSource).
    pub fn split(&self) -> (McanTx<'_>, McanRx<'_>) {
        (McanTx { can: self }, McanRx { can: self })
    }

    /// Runs `f` on the driver, e.g. to read the error counters or the protocol status. Interrupts are masked
    /// meanwhile. `None` while [McanCan::reconfigure] has the controller, or after it failed to come back.
    pub fn lock<R>(&self, f: impl FnOnce(&mut FdCan<NormalOperationMode>) -> R) -> Option<R> {
        self.can.lock(|can| can.borrow_mut().running().map(f))
    }

    /// Runs `f` on what follows the queue and on the driver, `None` when that is stopped, in one critical section.
    #[cfg(feature = "redundant")]
    fn watched<R>(
        &self,
        f: impl FnOnce(&mut redundant::Watch, Option<&mut FdCan<NormalOperationMode>>) -> R,
    ) -> R {
        self.can.lock(|can| {
            self.watch
                .lock(|watch| f(&mut watch.borrow_mut(), can.borrow_mut().running()))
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
            let is_idle = self.lock(|can| can.is_idle());
            #[cfg(feature = "hold")]
            let is_idle = is_idle.map(|is_idle| is_idle && hold::is_empty(self.instance));
            match is_idle {
                Some(false) => Poll::Pending,
                Some(true) | None => Poll::Ready(()),
            }
        });
        // nobody acknowledges them: they are dropped
        let _ = with_timeout(self.send_timeout, sent).await;
        self.through_config(|can| {
            let result = f(can);
            received::clear(self.instance);
            result
        })
    }

    /// Restarts the controller as it is, because its TX FIFO doesn't get empty. Received frames stay in the [RxQueue].
    #[cfg(feature = "hold")]
    fn restart(&self) {
        received::read_frames(self.instance);
        // on an error it is still running and is looked at again, or it is stopped and the next `send` tells
        let _ = self.through_config(|_| Ok(()));
    }

    /// Runs `f` in the configuration mode, which clears the queue of the controller.
    fn through_config<R>(
        &self,
        f: impl FnOnce(&mut FdCan<ConfigMode>) -> Result<R, Error>,
    ) -> Result<R, Error> {
        let put = |state| self.can.lock(|can| can.replace(state));
        let taken = self.can.lock(|can| {
            let mut can = can.borrow_mut();
            // here, or the DMA could write between this and the configuration mode
            #[cfg(feature = "slot-dma")]
            if let Some(can) = can.running() {
                hold::stop_hardware(self.instance, can);
            }
            core::mem::replace(&mut *can, State::Taken)
        });
        self.tell_change();
        // config mode empties the TX event FIFO
        #[cfg(feature = "tx-waits")]
        stamps::read_events(self.instance);
        let mut can = match taken {
            State::Running(can) => {
                #[cfg(feature = "hold")]
                let can = {
                    let mut can = can;
                    hold::save(self.instance, &mut can);
                    can
                };
                match can.into_config_mode() {
                    Ok(can) => can,
                    Err((e, can)) => {
                        put(State::Running(can));
                        self.tell_change();
                        // a bus-off meanwhile found no controller to look at
                        wakers(self.instance).rx.wake();
                        return Err(e.into());
                    }
                }
            }
            State::Stopped(can) => can,
            State::Taken => return Err(Error::OffBus),
        };
        #[cfg(feature = "tx-waits")]
        waits::dropped(self.instance);
        #[cfg(feature = "hold")]
        hold::forget(self.instance);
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
        self.tell_change();
        let wakers = wakers(self.instance);
        wakers.tx.wake();
        wakers.rx.wake();
        back.and(result)
    }

    /// The driver stopped or started the controller.
    fn tell_change(&self) {
        #[cfg(feature = "hold")]
        hold::on_change(self.instance);
        #[cfg(feature = "redundant")]
        redundant::on_change(self.instance);
    }

    /// The most frames that waited in the [RxQueue] at once since the last call, without stops and frames of priority 6.
    /// At `FRAMES` - `STOPS` frames were probably lost: make it larger.
    pub fn take_rx_queue_peak(&self) -> usize {
        received::take_peak(self.instance)
    }

    /// The received frames that were lost since the start, those with room of their own in the [RxQueue] apart.
    /// [McanRx::take_rx_overflows] has them all in one count.
    pub fn rx_lost(&self) -> RxLost {
        received::lost(self.instance)
    }

    /// How often the controller went bus-off since the last call. More than a few in a row: a short, a broken wire, or
    /// a node with another bit rate.
    pub fn take_bus_offs(&self) -> u32 {
        self.bus_off.lock(|t| t.borrow_mut().take_count())
    }

    /// Brings the controller back from bus-off when its wait is over. Both halves call it with each poll, the bus-off
    /// interrupt wakes them. The task of `cx` is woken again when the wait ends.
    fn keep_on_bus(&self, cx: &mut Context<'_>) {
        let Some(seen) = self.lock(|can| can.bus_off_state()) else {
            return;
        };
        if self.bus_off.lock(|t| t.borrow().is_settled(seen)) {
            // mostly, and the time takes long to read on an STM32G0
            return;
        }
        let now = embassy_time::Instant::now();
        match self.bus_off.lock(|t| t.borrow_mut().step(seen, now)) {
            Step::Nothing => {}
            Step::WaitUntil(at) => {
                // Only registers the waker with the timer queue: the next poll looks at the time itself.
                let _ = pin!(Timer::at(at)).poll(cx);
            }
            Step::Recover => {
                // On an error it reads as stopped with the next look, and waits again.
                let _ = self.lock(|can| {
                    #[cfg(feature = "slot-dma")]
                    hold::stop_hardware(self.instance, can);
                    can.recover_from_bus_off()
                });
                // Drops a frame whose request the controller took up only now.
                self.tell_change();
            }
        }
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

    /// The mark is left out while sent frames get no stamps.
    fn header(&self, id: u32, mark: Option<u8>) -> Result<TxFrameHeader, Error> {
        let id = Id::Extended(ExtendedId::new(id).ok_or(Error::Identifier)?);
        let classic = TxFrameHeader {
            marker: mark.filter(|_| stamps::is_running(self.instance)),
            ..TxFrameHeader::classic(id)
        };
        Ok(match self.format {
            TxFormat::Classic => classic,
            TxFormat::Fd { bit_rate_switching } => TxFrameHeader {
                frame_format: FrameFormat::FD,
                bit_rate_switching,
                ..classic
            },
        })
    }

    /// Repeats `attempt` until it has queued the frame. When that takes longer than the send timeout, drops the frames
    /// in the FIFO and fails with [Error::SendTimeout].
    async fn send_with(
        &self,
        mut attempt: impl FnMut() -> Result<bool, Error>,
    ) -> Result<(), Error> {
        let waker = &wakers(self.instance).tx;
        let queued = poll_fn(|cx| {
            // Registered before the check, so a transmission that finishes in between still wakes this task.
            waker.register(cx.waker());
            self.keep_on_bus(cx);
            match attempt() {
                Ok(true) => Poll::Ready(Ok(())),
                Ok(false) if self.is_stopped() => Poll::Ready(Err(Error::OffBus)),
                Ok(false) => Poll::Pending,
                Err(e) => Poll::Ready(Err(e)),
            }
        });
        match with_timeout(self.send_timeout, queued).await {
            Ok(result) => result,
            Err(_) => {
                self.lock(|can| can.cancel_pending());
                #[cfg(feature = "tx-waits")]
                waits::cancelled(self.instance);
                Err(Error::SendTimeout)
            }
        }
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
        let header = self.can.header(id, mark)?;
        #[cfg(feature = "tx-waits")]
        let mut call = waits::Call::new(self.can.instance, id, mark);
        self.can
            .send_with(|| {
                let sent = self.can.lock(|can| -> Result<bool, Error> {
                    if can.tx_queue_is_full() {
                        return Ok(false);
                    }
                    #[cfg(not(feature = "tx-waits"))]
                    can.transmit(header, data)?;
                    #[cfg(feature = "tx-waits")]
                    call.transmit(can, header, data)?;
                    Ok(true)
                });
                // a stopped controller takes no frame
                sent.unwrap_or(Ok(false))
            })
            .await
    }

    /// After [McanCan::with_timestamps], on the H7 with a TX event FIFO in the layout.
    fn stamps_tx(&self) -> bool {
        stamps::is_running(self.can.instance)
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        stamps::take(self.can.instance)
    }
}

/// The receive half: takes the frames out of the [RxQueue].
pub struct McanRx<'a> {
    can: &'a McanCan,
}

impl McanRx<'_> {
    /// What each poll does before it looks for a frame.
    fn tend(&self, cx: &mut Context<'_>) {
        wakers(self.can.instance).rx.register(cx.waker());
        self.can.keep_on_bus(cx);
        #[cfg(feature = "hold")]
        hold::tend(self.can.instance, cx);
    }
}

impl CanRx for McanRx<'_> {
    type Error = Error;

    /// Waits for a data frame and copies its data into `buf`, which must hold the longest frame of the bus (8
    /// bytes, 64 with CAN FD); a shorter one fails with [canzone::Error::BufferTooSmall] and keeps the frame.
    /// Cancel-safe: a frame is taken out of the queue only by the poll that returns it.
    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Error> {
        let instance = self.can.instance;
        poll_fn(|cx| {
            // before the look, so that a frame that comes in between still wakes this task
            self.tend(cx);
            match received::take(instance, buf) {
                Ok(Some(frame)) => Poll::Ready(Ok(frame)),
                Ok(None) => Poll::Pending,
                Err(e) => Poll::Ready(Err(e.into())),
            }
        })
        .await
    }

    fn next_priority(&mut self) -> Option<Priority> {
        received::next_priority(self.can.instance)
    }

    fn has_frame(&mut self, upkeep: Option<&mut Context<'_>>) -> Option<bool> {
        if let Some(cx) = upkeep {
            // before the look, as in `receive`
            self.tend(cx);
        }
        Some(received::has_frame(self.can.instance))
    }

    /// The frames lost since the last call, with a full queue ([McanCan::rx_lost] tells which). A full RX FIFO counts as
    /// one, since the flags (IR.RF0L and IR.RF1L, which only stops can set) don't say how many it lost.
    fn take_rx_overflows(&mut self) -> u32 {
        let lost = Interrupts::rx_fifo_message_lost(RxFifo::Fifo0)
            .union(Interrupts::rx_fifo_message_lost(RxFifo::Fifo1));
        let is_fifo_lost = self
            .can
            .lock(|can| !can.take_interrupt_flags(lost).is_empty())
            .unwrap_or_default();
        received::take_lost(self.can.instance).saturating_add(is_fifo_lost.into())
    }
}
