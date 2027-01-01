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
//!   A frame has another start on each bus, so it is the leader only with bytes of its own for each ([OwnBytes]).
//! - **Voting.** With three buses a frame can wait until two copies agree: [RedundantCan::split_voting].
//! - **A stop** ([CanStop], with drivers that keep one) goes out on every bus, also from an
//!   interrupt. It is kept until one bus delivered it, and the others give it up a window later. A bus that
//!   comes back later therefore doesn't send it again.
//! - **Old values** are dropped on each bus by itself, with drivers that do so ([CanTx::DROPS_OLD]).
//! - **Another bit rate** needs another window: [RedundantCan::set_window].
//! - **Short locks.** A sender and a look at the queues lock the drivers for each bus by itself, so interrupts aren't masked for more than one
//!   frame, and so does a stop. In between, some buses have the frame and the others don't yet, as when those have no room.
//!   A slot that is prepared then has a later count than a sync that is on its way, which isn't sent on the other buses any
//!   more. Two stops go out in one order on every bus.
//! - **Slots.** With [RedundantCan::with_slots], `&RedundantCan` is the [CanHold] of a schedule: a slot goes out on every
//!   bus, and a block holds the frames on all of them. See [slots].

use core::cell::{Cell, RefCell};
use core::future::{Future, poll_fn};
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use core::time::Duration;

use embassy_futures::select::{Either, select, select_array};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex, RawMutex};
use ww_client_server::ww_si::Micros;
use ww_link::can::FD_FRAME_LEN;
use ww_link::can::redundant::{
    Arrival, CameAt, Cancel, CopyFrame, CopyMatcher, CopySender, FoundCopy, Offer, RANKS,
};
pub use ww_link::can::redundant::{
    CanBusHealth, CanTxHealth, CopyWindow, FirstCopy, GoOn, Majority, PassRule, Stop,
};

use super::hold::{Arming, CanHold, CanStop, SlotCounts, StopCount, StopState, TxFrame, is_stop};
use super::{CanQueue, CanQueueState, CanRx, CanRxFrame, CanTx, TxStamp};
use crate::time::Instant;
use crate::wakers::is_same_task;
use crate::{Clock, Priority};

pub use slots::Slots;
use slots::{MaybeSlots, StopCopy};

pub mod slots;
#[cfg(test)]
mod tests;

/// How long a frame waits for room when no bus sends, by default. The time of the blocks of a schedule doesn't count.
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

/// What differs between the copies of a frame: bytes of its own for each bus, as the time of the bus in a sync of Chorus.
/// Given to [RedundantCan::with_own_bytes]. It is for `BUSES` buses, as the [RedundantCan] is.
///
/// [started](Self::started) and [received](Self::received) are called while the buses are locked: they are short and don't
/// send. [fill](Self::fill) isn't, but a send in it would come before the frame.
pub trait OwnBytes<const BUSES: usize> {
    /// False only for `()`, which costs nothing.
    const USED: bool;

    /// Puts the bytes of `bus` into a frame sent with `mark`, before it is queued there. The length stays.
    fn fill(&self, bus: usize, mark: u8, data: &mut [u8]);

    /// A marked frame started on `bus`.
    fn started(&self, bus: usize, stamp: TxStamp);

    /// Sees every copy that `bus` brought, before the first one is passed on, but not one that a bus brought twice. True
    /// when the copies of this frame differ by design: they are not compared then.
    fn received(&self, bus: usize, frame: &CanRxFrame, data: &[u8]) -> bool;
}

impl<const BUSES: usize> OwnBytes<BUSES> for () {
    const USED: bool = false;

    fn fill(&self, _bus: usize, _mark: u8, _data: &mut [u8]) {}

    fn started(&self, _bus: usize, _stamp: TxStamp) {}

    fn received(&self, _bus: usize, _frame: &CanRxFrame, _data: &[u8]) -> bool {
        false
    }
}

impl<T: OwnBytes<BUSES>, const BUSES: usize> OwnBytes<BUSES> for &T {
    const USED: bool = T::USED;

    fn fill(&self, bus: usize, mark: u8, data: &mut [u8]) {
        T::fill(self, bus, mark, data);
    }

    fn started(&self, bus: usize, stamp: TxStamp) {
        T::started(self, bus, stamp);
    }

    fn received(&self, bus: usize, frame: &CanRxFrame, data: &[u8]) -> bool {
        T::received(self, bus, frame, data)
    }
}

/// The [OwnBytes] of a [RedundantCan], from [RedundantCan::with_own_bytes].
///
/// A type of its own, so that a frame without own bytes carries nothing at all on its way to the buses.
pub struct Own<P>(P);

impl<P: OwnBytes<BUSES>, const BUSES: usize> OwnBytes<BUSES> for Own<P> {
    const USED: bool = P::USED;

    fn fill(&self, bus: usize, mark: u8, data: &mut [u8]) {
        self.0.fill(bus, mark, data);
    }

    fn started(&self, bus: usize, stamp: TxStamp) {
        self.0.started(bus, stamp);
    }

    fn received(&self, bus: usize, frame: &CanRxFrame, data: &[u8]) -> bool {
        self.0.received(bus, frame, data)
    }
}

mod sealed {
    use super::OwnBytes;

    /// Whether a [RedundantCan](super::RedundantCan) has [OwnBytes].
    pub trait MaybeOwn<const BUSES: usize>: OwnBytes<BUSES> {
        /// What a frame carries to be queued with.
        type Carried<'a>: Carried
        where
            Self: 'a;

        fn carried(&self, mark: Option<u8>) -> Self::Carried<'_>;
    }

    pub trait Carried: Copy {
        /// Memory for a copy of the frame.
        type Copy;
        const EMPTY: Self::Copy;

        /// The data and the mark that `bus` gets, before the buses are locked: that takes too long with interrupts masked.
        fn fill<'d>(
            self,
            bus: usize,
            data: &'d [u8],
            copy: &'d mut Self::Copy,
        ) -> (&'d [u8], Option<u8>);
    }
}
use sealed::{Carried, MaybeOwn};

impl<const BUSES: usize> MaybeOwn<BUSES> for () {
    type Carried<'a> = ();

    fn carried(&self, _mark: Option<u8>) {}
}

impl Carried for () {
    type Copy = ();
    const EMPTY: () = ();

    #[inline(always)]
    fn fill<'d>(self, _bus: usize, data: &'d [u8], (): &'d mut ()) -> (&'d [u8], Option<u8>) {
        (data, None)
    }
}

impl<P: OwnBytes<BUSES>, const BUSES: usize> MaybeOwn<BUSES> for Own<P> {
    type Carried<'a>
        = Marked<'a, P, BUSES>
    where
        P: 'a;

    fn carried(&self, mark: Option<u8>) -> Marked<'_, P, BUSES> {
        Marked { own: &self.0, mark }
    }
}

/// The mark of a frame, and who knows its bytes.
pub struct Marked<'a, P, const BUSES: usize> {
    own: &'a P,
    mark: Option<u8>,
}

impl<P, const BUSES: usize> Copy for Marked<'_, P, BUSES> {}

impl<P, const BUSES: usize> Clone for Marked<'_, P, BUSES> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<P: OwnBytes<BUSES>, const BUSES: usize> Carried for Marked<'_, P, BUSES> {
    type Copy = [u8; FRAME_LEN_MAX];
    const EMPTY: Self::Copy = [0; FRAME_LEN_MAX];

    fn fill<'d>(
        self,
        bus: usize,
        data: &'d [u8],
        copy: &'d mut Self::Copy,
    ) -> (&'d [u8], Option<u8>) {
        match (self.mark, copy.get_mut(..data.len())) {
            (Some(mark), Some(copy)) => {
                copy.copy_from_slice(data);
                self.own.fill(bus, mark, copy);
                (copy, Some(mark))
            }
            _ => (data, None),
        }
    }
}

/// The longest frame, of CAN FD.
const FRAME_LEN_MAX: usize = 64;

/// The task that takes frames back, while it waits for a time to look.
struct LookWaker(Option<Waker>);

impl LookWaker {
    const fn new() -> Self {
        LookWaker(None)
    }

    /// Keeps `waker`, and wakes another task that it replaces, which can register again.
    ///
    /// The task of `waker` is not woken here: it would be polled without end.
    fn register(&mut self, waker: &Waker) {
        if self.0.as_ref().is_some_and(|kept| kept.will_wake(waker)) {
            return;
        }
        if let Some(replaced) = self.0.replace(waker.clone())
            && !is_same_task(&replaced, waker)
        {
            replaced.wake();
        }
    }

    fn wake(&mut self) {
        if let Some(waker) = self.0.take() {
            waker.wake();
        }
    }
}

/// What both halves share.
struct Shared<T, const BUSES: usize, S> {
    drivers: [T; BUSES],
    sender: CopySender<BUSES>,
    /// Of the receiving half, copied here for [RedundantCan::health].
    rx: [CanBusHealth; BUSES],
    /// When to look at the queues next, None while no frame waits.
    look_at: Option<Instant>,
    /// Wakes the task that takes frames back when there is a time to look again.
    waker: LookWaker,
    /// How often the window changed, and when it last did.
    changes: u16,
    changed_at: Instant,
    /// How often the queues were looked at, or frames of them given up: a [Look] from before is too old.
    looks: u16,
    /// A frame was queued since the last look began.
    has_new: bool,
    /// A stop may wait on a bus. While none does, [RedundantCan::look] asks no driver about one, in a time without interrupts.
    may_have_stop: bool,
    /// The stop that was sent last. Whoever sends another one while buses are still to get it does that first: all of them
    /// have the stops in one order.
    stop: Option<NotedStop>,
    /// A bit for each count: a bus didn't take the last stop with it.
    refused_stops: u64,
    /// Of a schedule. The [CopySender] goes by its time without the blocks, everything else here by the clock.
    slots: S,
}

/// A stop on its way to all buses.
struct NotedStop {
    copy: StopCopy,
    mark: Option<u8>,
    /// A bit per bus that is still to get it.
    open: u8,
    /// A bus has it.
    is_taken: bool,
}

/// The state of each queue after [RedundantCan::look].
struct Look<const BUSES: usize> {
    states: [CanQueueState; BUSES],
    /// [Shared::looks] then. Another number when it was too old at once.
    number: u16,
}

impl<T: CanQueue, const BUSES: usize, S: MaybeSlots> Shared<T, BUSES, S> {
    /// Starts a look, and gives its number for [Self::end_look].
    fn start_look(&mut self) -> u16 {
        self.has_new = false;
        self.looks
    }

    /// The state of the queue of `bus`, which the [CopySender] learns in the same step: a frame queued in between would
    /// look as if it was sent.
    fn follow(&mut self, bus: usize, now: Instant) -> CanQueueState {
        let state = self.drivers[bus].state();
        self.sender.follow(bus, self.slots.free(now), state);
        state
    }

    /// Whether `bus` is stuck: its frames are taken back then, or those that another bus sent.
    fn take_back(&mut self, bus: usize, now: Instant) -> bool {
        let now = self.slots.free(now);
        let driver = &mut self.drivers[bus];
        match self.sender.take_stuck(bus, now) {
            Cancel::Nothing => return false,
            Cancel::AllBut(newest) if driver.cancel_all_but(newest) => {}
            Cancel::AllBut(_) => {
                driver.cancel_waiting();
                self.sender.refused(bus, now);
            }
            Cancel::All => driver.cancel_waiting(),
        }
        true
    }

    /// Whether all that waits on `bus` was dropped: no frame has to wait for that.
    fn has_only_dropped(&mut self, bus: usize) -> bool {
        let has_only_dropped = self.drivers[bus].has_only_dropped();
        if has_only_dropped {
            self.sender.emptied(bus);
        }
        has_only_dropped
    }

    /// Ends the look that began with `number`, and sets the time of the next one. `waits` tells whether a frame waited.
    /// Gives the number of the look.
    fn end_look(&mut self, number: u16, now: Instant, waits: bool) -> u16 {
        let waits = waits || (T::KEEPS_STOP && self.may_have_stop);
        if self.looks != number {
            // Another look came in between, and set the time by what it saw. This one is too old at once.
            if waits {
                self.look_soon(now);
            }
            return number;
        }
        let at = (waits || self.has_new).then(|| self.sender.look_after(now));
        if self.look_at.is_none() && at.is_some() {
            self.waker.wake();
        }
        self.look_at = at;
        self.expire_looks();
        self.looks
    }

    /// Whoever is between two buses with a frame has to look again.
    fn expire_looks(&mut self) {
        self.looks = self.looks.wrapping_add(1);
    }

    /// Gives up the stops on `bus` that another one delivered a window ago. Whether one still waits. `delivered` is the last
    /// stop that each bus delivered.
    fn limit_stops_on(
        &mut self,
        bus: usize,
        delivered: &[Option<StopCount>; BUSES],
        now: Instant,
    ) -> bool {
        let window = self.sender.window().sender();
        let others = delivered.iter().enumerate();
        let others = others.filter_map(|(other, last)| last.filter(|_| other != bus));
        self.drivers[bus].limit_stops(others.reduce(StopCount::latest), now, window)
    }

    /// The buses that are still to get the stop, a bit for each.
    fn open_for_stop(&self) -> u8 {
        self.stop.as_ref().map_or(0, |stop| stop.open)
    }

    /// Notes a stop for every bus, and gives its identifier. `None` while buses are still to get the one before.
    fn note_stop(&mut self, frame: TxFrame<'_>, delivered: Option<StopCount>) -> Option<u32> {
        if self.open_for_stop() != 0 {
            return None;
        }
        let id = self.slots.number_stop(frame, delivered);
        self.refused_stops &= !StopCount::of(id).bit();
        self.stop = Some(NotedStop {
            copy: StopCopy::of(id, frame.data),
            mark: frame.mark,
            open: (0..BUSES).fold(0, |open, bus| open | 1 << bus),
            is_taken: false,
        });
        Some(id)
    }

    /// Whether every bus took the stop that got `id`. Those after it may have been sent meanwhile.
    fn is_stop_sent(&mut self, id: u32) -> bool {
        let is_untaken = |stop: &NotedStop| stop.copy.id() == id && !stop.is_taken;
        if self.stop.as_ref().is_some_and(is_untaken) {
            self.slots.stop_refused(id);
        }
        self.refused_stops & StopCount::of(id).bit() == 0
    }

    /// A frame waits from now on: there is a time to look again.
    #[inline(always)]
    fn look_soon(&mut self, now: Instant) {
        self.has_new = true;
        if self.look_at.is_none() {
            self.look_at = Some(self.sender.look_after(now));
            self.waker.wake();
        }
    }

    /// One try to get the frame to `bus`. `states` may be from before the frame went to
    /// other buses: only frames before it count. `data` and `mark` are those of [Carried::fill].
    fn offer(
        &mut self,
        bus: usize,
        now: Instant,
        states: &[CanQueueState; BUSES],
        (data, mark): (&[u8], Option<u8>),
        sending: &mut Sending<'_, T::Error, impl Carried, S>,
    ) -> Tried {
        if T::DROPS_OLD && self.drivers[bus].drop_if_old() {
            self.sender.dropped(bus);
            return Tried::Decided;
        }
        if S::USED && self.slots.is_passed(&sending.given) {
            // a slot with a later count is on its way there: this one would come after it. No driver counts it as waiting, so
            // the bus is one that missed a frame.
            self.sender.skipped(bus);
            return Tried::Decided;
        }
        let free = self.slots.free(now);
        match self.sender.offer(bus, free, *states, sending.is_taken) {
            Offer::Wait => return Tried::Waits,
            Offer::Skip => self.sender.skipped(bus),
            Offer::Queue => {
                let driver = &mut self.drivers[bus];
                let queue = |id| driver.try_send(id, data, mark);
                match (self.slots).number(sending.id, &mut sending.given, queue) {
                    Ok(false) => return Tried::Refused,
                    Ok(true) => {
                        self.sender.queued(bus);
                        self.may_have_stop |= T::KEEPS_STOP && is_stop(sending.id);
                        sending.is_taken = true;
                        self.look_soon(now);
                    }
                    Err(error) => {
                        self.sender.refused(bus, free);
                        sending.failed = Some(RedundantError::Bus { bus, error });
                    }
                }
            }
        }
        Tried::Decided
    }
}

impl<T: CanQueue + CanStop, const BUSES: usize, S: MaybeSlots> Shared<T, BUSES, S> {
    /// Gives the noted stop to the driver of `bus`, unless that was done meanwhile.
    fn put_stop(&mut self, bus: usize, now: Instant) {
        let Some(stop) = &mut self.stop else {
            return;
        };
        if stop.open & 1 << bus == 0 {
            return;
        }
        stop.open &= !(1 << bus);
        let frame = stop.copy.frame(stop.mark);
        if !self.drivers[bus].send_stop(frame) {
            self.refused_stops |= StopCount::of(frame.id).bit();
        } else if !stop.is_taken {
            self.slots.stop_taken(frame.id, frame.data);
            stop.is_taken = true;
        }
        self.may_have_stop = true;
        self.look_soon(now);
    }
}

/// What became of one try to get a frame to a bus.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Tried {
    /// The bus has it, or never gets it
    Decided,
    /// Until the next change
    Waits,
    /// The driver didn't queue it, and may have work to do first, see [CanQueue::tries_again]
    Refused,
}

/// A frame on its way to all buses.
struct Sending<'f, E, O, S: MaybeSlots> {
    id: u32,
    data: &'f [u8],
    carried: O,
    /// [Shared::changes] when the first bus took it.
    changes: u16,
    /// A bit per bus that is still to decide.
    open: u8,
    /// A bus has it.
    is_taken: bool,
    failed: Option<RedundantError<E>>,
    /// Its count, when the buses get it from [Slots].
    given: S::Given,
}

/// The CAN drivers of `BUSES` buses as one, see the [module docs](self). `M` guards what its halves share:
/// `CriticalSectionRawMutex` when they are in tasks of different executors, `NoopRawMutex` when one executor runs both.
///
/// `P` is [Own] when the copies of a frame may differ, see [Self::with_own_bytes]. `S` is [Slots] when the node sends by a
/// schedule, see [Self::with_slots].
pub struct RedundantCan<M: RawMutex, T, C, const BUSES: usize, P = (), S = ()> {
    shared: Mutex<M, RefCell<Shared<T, BUSES, S>>>,
    clock: C,
    send_timeout: Duration,
    /// [Self::run] takes frames back, not the receiving half.
    has_own_task: Mutex<M, Cell<bool>>,
    own: P,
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
                look_at: None,
                waker: LookWaker::new(),
                changes: 0,
                changed_at: Instant::from_micros(0),
                looks: 0,
                has_new: false,
                may_have_stop: false,
                stop: None,
                refused_stops: 0,
                slots: (),
            })),
            clock,
            send_timeout: SEND_TIMEOUT,
            has_own_task: Mutex::new(Cell::new(false)),
            own: (),
        }
    }
}

impl<M: RawMutex, T: CanQueue, C: Clock, const BUSES: usize, S: MaybeSlots>
    RedundantCan<M, T, C, BUSES, (), S>
{
    /// With bytes in marked frames that differ from bus to bus: it stamps the frames it sends when all its drivers do
    /// ([CanTx::stamps_tx]), and `own` gets the stamps.
    #[must_use]
    pub fn with_own_bytes<P: OwnBytes<BUSES>>(
        self,
        own: P,
    ) -> RedundantCan<M, T, C, BUSES, Own<P>, S> {
        RedundantCan {
            shared: self.shared,
            clock: self.clock,
            send_timeout: self.send_timeout,
            has_own_task: self.has_own_task,
            own: Own(own),
        }
    }
}

impl<M: RawMutex, T: CanQueue, C: Clock, const BUSES: usize, P: MaybeOwn<BUSES>>
    RedundantCan<M, T, C, BUSES, P>
{
    /// For a node that sends by a schedule: `&RedundantCan` is a [CanHold] then, whose slots go out on every bus.
    ///
    /// It counts the frames of level 6 and 7 for all buses, slots, the time sync and stops, whatever their count was. The
    /// drivers must leave that count as it is. A block stops the time after which a bus is stuck or a copy too old.
    #[must_use]
    pub fn with_slots(self) -> RedundantCan<M, T, C, BUSES, P, Slots> {
        let shared = self.shared.into_inner().into_inner();
        RedundantCan {
            shared: Mutex::new(RefCell::new(Shared {
                drivers: shared.drivers,
                sender: shared.sender,
                rx: shared.rx,
                look_at: shared.look_at,
                waker: shared.waker,
                changes: shared.changes,
                changed_at: shared.changed_at,
                looks: shared.looks,
                has_new: shared.has_new,
                may_have_stop: shared.may_have_stop,
                stop: shared.stop,
                refused_stops: shared.refused_stops,
                slots: Slots::new(),
            })),
            clock: self.clock,
            send_timeout: self.send_timeout,
            has_own_task: self.has_own_task,
            own: self.own,
        }
    }
}

impl<M: RawMutex, T: CanQueue, C: Clock, const BUSES: usize, P: MaybeOwn<BUSES>, S: MaybeSlots>
    RedundantCan<M, T, C, BUSES, P, S>
{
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
    ) -> Halves<'_, M, T, C, R, BUSES, FRAMES, LEN, P, FirstCopy, S> {
        self.split_by_rule(drivers)
    }

    /// [Self::split] with a vote on the bytes of every frame: `V` is `Majority<GoOn>` or `Majority<Stop>`, see
    /// [Majority]. Frames whose copies differ by design ([OwnBytes::received]) wait for a second copy too, so that they
    /// overtake none, and their bytes are not compared.
    pub fn split_voting<V: PassRule, R: CanRx, const FRAMES: usize, const LEN: usize>(
        &self,
        drivers: [R; BUSES],
    ) -> Halves<'_, M, T, C, R, BUSES, FRAMES, LEN, P, V, S> {
        self.split_by_rule(drivers)
    }

    #[inline(always)]
    fn split_by_rule<V: PassRule, R: CanRx, const FRAMES: usize, const LEN: usize>(
        &self,
        drivers: [R; BUSES],
    ) -> Halves<'_, M, T, C, R, BUSES, FRAMES, LEN, P, V, S> {
        let rx = RedundantRx {
            can: self,
            drivers,
            copies: CopyMatcher::with_rule(self.with(|shared| shared.sender.window())),
            fronts: [const { Fronts::EMPTY }; BUSES],
            turn: 0,
            tended: 0,
            empty_at: Instant::from_micros(0),
            changes: 0,
        };
        (RedundantTx { can: self }, rx)
    }

    /// Goes by another window, for both halves at once. Call it when the controllers changed to another bit rate, at the
    /// same time on all nodes.
    ///
    /// What is in flight is dropped, once: the frames that wait are taken back, and received ones from before this are
    /// not passed on. Without timestamps ([CanRxFrame::stamp]) that is all that waits in the receive queues when they
    /// are read next, unless the receiving half was waiting for a frame.
    pub fn set_window(&self, window: CopyWindow) {
        let now = self.clock.now();
        self.with(|shared| {
            for driver in &mut shared.drivers {
                driver.cancel_waiting();
            }
            shared.sender.restart(shared.slots.free(now), window);
            shared.changes = shared.changes.wrapping_add(1);
            shared.changed_at = now;
            shared.expire_looks();
        });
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

    /// `frame` was read now, and came after `empty_at` unless its stamp says when. `last` has the times of the last frames
    /// of the same bus, by [rank](CopyFrame::rank).
    fn read(&self, frame: CanRxFrame, empty_at: Instant, last: &[S::Came; RANKS]) -> Read<S> {
        let last = last[rank(frame.id, frame.extended)];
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
            free: match S::USED {
                true => self.with(|shared| shared.slots.came(at, last)),
                false => S::NEVER,
            },
        }
    }

    /// Takes the frame `read` of `bus` with its bytes in `data`: whether it is to pass on. `oldest` is the time of the oldest
    /// frame that waits.
    fn judge<const FRAMES: usize, V: PassRule>(
        &self,
        copies: &mut CopyMatcher<BUSES, FRAMES, V>,
        bus: usize,
        read: &Read<S>,
        data: &[u8],
        found: FoundCopy,
        oldest: Option<Instant>,
    ) -> bool {
        let (mut copy, at) = read.copy(bus, data);
        if P::USED
            && found.arrival() != Arrival::Repeat
            && self.own.received(bus, &read.frame(), copy.data)
        {
            copy.data = &[];
        }
        let oldest = oldest.unwrap_or(at.earliest);
        let arrival = copies.take_beside(&copy, at, found, oldest);
        self.with(|shared| {
            if !S::USED {
                copies.update_health(&mut shared.rx);
                return;
            }
            // the copies go by the time without the blocks, the health by the clock
            let mut last_frames = shared.rx.map(|health| health.last_frame);
            last_frames[bus] = Some(read.at.latest);
            copies.update_health(&mut shared.rx);
            for (health, last_frame) in shared.rx.iter_mut().zip(last_frames) {
                health.last_frame = last_frame;
            }
        });
        match arrival {
            Arrival::First { .. } => true,
            Arrival::Copy | Arrival::Repeat | Arrival::Late | Arrival::Waits => false,
        }
    }

    /// Calls `step` for the driver of each bus, with the lock taken for each by itself.
    fn on_each(&self, mut step: impl FnMut(&mut T)) {
        for bus in 0..BUSES {
            self.with(|shared| step(&mut shared.drivers[bus]));
        }
    }

    /// [CanHold::go_on_to_slot] of one bus, with the lock taken for each step by itself.
    fn go_on_to_slot_on(&self, bus: usize)
    where
        T: CanHold,
    {
        let step = |driver: &mut T| driver.slot_waits() && driver.go_on();
        while self.with(|shared| step(&mut shared.drivers[bus])) {}
    }

    fn with<Y>(&self, f: impl FnOnce(&mut Shared<T, BUSES, S>) -> Y) -> Y {
        self.shared.lock(|shared| f(&mut shared.borrow_mut()))
    }

    /// The time `at` without the blocks of a schedule.
    #[inline(always)]
    fn free(&self, at: Instant) -> Instant {
        match S::USED {
            true => self.with(|shared| shared.slots.free(at)),
            false => at,
        }
    }

    /// [Self::tend], or nothing when [Self::run] does it.
    async fn tend_unless_run(&self) -> ! {
        if self.has_own_task.lock(Cell::get) {
            core::future::pending::<()>().await;
        }
        self.tend().await
    }

    async fn tend(&self) -> ! {
        loop {
            let Some(at) = self.with(|shared| shared.look_at) else {
                poll_fn(|cx| self.poll_queued(cx)).await;
                continue;
            };
            let now = self.clock.now();
            if now < at {
                self.clock.wait_until(at).await;
            } else {
                self.look(now);
            }
        }
    }

    /// Takes back what has to be, with the lock taken for each step of a bus by itself. Gives the state of each queue after
    /// that, without frames that were dropped where nothing else waits.
    fn look(&self, now: Instant) -> Look<BUSES> {
        let number = self.with(Shared::start_look);
        let mut states: [_; BUSES] =
            core::array::from_fn(|bus| self.with(|shared| shared.follow(bus, now)));
        let waits = states.iter().any(|state| state.waiting > 0);
        for (bus, state) in states.iter_mut().enumerate() {
            if state.waiting > 0 && self.with(|shared| shared.take_back(bus, now)) {
                *state = self.with(|shared| shared.drivers[bus].state());
            }
            if (T::DROPS_OLD || S::USED)
                && state.waiting > 0
                && self.with(|shared| shared.has_only_dropped(bus))
            {
                state.waiting = 0;
            }
        }
        self.limit_stops(now);
        let number = self.with(|shared| shared.end_look(number, now, waits));
        Look { states, number }
    }

    /// Gives up the stops that another bus delivered a window ago, with the lock taken for each step of a bus by itself.
    fn limit_stops(&self, now: Instant) {
        if !T::KEEPS_STOP || !self.with(|shared| core::mem::take(&mut shared.may_have_stop)) {
            return;
        }
        // a stop that comes in between sets it again
        let delivered = self.delivered_stops();
        for bus in 0..BUSES {
            self.with(|shared| {
                let waits = shared.limit_stops_on(bus, &delivered, now);
                shared.may_have_stop |= waits;
            });
        }
    }

    /// The last stop that each bus delivered.
    fn delivered_stops(&self) -> [Option<StopCount>; BUSES] {
        core::array::from_fn(|bus| self.with(|shared| shared.drivers[bus].delivered_stop()))
    }

    /// Ready once a frame waits.
    fn poll_queued(&self, cx: &mut Context<'_>) -> Poll<()> {
        self.with(|shared| {
            shared.waker.register(cx.waker());
            if shared.look_at.is_some() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
    }

    /// Another try to get the frame to the buses that are still open. Ready when none is.
    fn poll_send(
        &self,
        cx: &mut Context<'_>,
        sending: &mut Sending<'_, T::Error, impl Carried, S>,
    ) -> Poll<()> {
        let now = self.clock.now();
        // before the look, so that a change in between still wakes this task
        self.on_each(|driver| driver.wake_on_change(cx.waker()));
        let look = self.look(now);
        self.offer_all(now, look, sending);
        if sending.open == 0 {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }

    /// One try to get the frame to the buses that are still open, with the lock taken for each bus by itself.
    fn offer_all<O: Carried>(
        &self,
        mut now: Instant,
        mut look: Look<BUSES>,
        sending: &mut Sending<'_, T::Error, O, S>,
    ) {
        // twice: a bus is skipped only once another one took the frame
        for _ in 0..2 {
            for bus in 0..BUSES {
                if sending.open & 1 << bus == 0 {
                    continue;
                }
                let mut copy = O::EMPTY;
                let filled = sending.carried.fill(bus, sending.data, &mut copy);
                let is_decided = loop {
                    let tried = self.with(|shared| {
                        if sending.changes != shared.changes {
                            if sending.is_taken {
                                // it was in flight when the window changed
                                sending.open = 0;
                                return Some(Tried::Decided);
                            }
                            sending.changes = shared.changes;
                        }
                        let is_new = look.number == shared.looks;
                        is_new.then(|| shared.offer(bus, now, &look.states, filled, sending))
                    });
                    match tried {
                        Some(Tried::Decided) => break true,
                        Some(Tried::Waits) => break false,
                        Some(Tried::Refused)
                            if self.with(|shared| shared.drivers[bus].tries_again()) =>
                        {
                            continue;
                        }
                        Some(Tried::Refused) => break false,
                        None => {}
                    }
                    now = self.clock.now();
                    look = self.look(now);
                };
                if is_decided {
                    sending.open &= !(1 << bus);
                }
            }
            if sending.open == 0 {
                return;
            }
        }
    }

    async fn send(
        &self,
        id: u32,
        data: &[u8],
        mark: Option<u8>,
    ) -> Result<(), RedundantError<T::Error>> {
        let mut sending = Sending {
            id,
            data,
            carried: self.own.carried(mark),
            changes: 0,
            open: (1u16 << BUSES).wrapping_sub(1) as u8,
            is_taken: false,
            failed: None,
            given: S::Given::default(),
        };
        let now = self.clock.now();
        let look = self.look(now);
        self.with(|shared| {
            shared.sender.begin(shared.slots.free(now));
            sending.changes = shared.changes;
        });
        self.offer_all(now, look, &mut sending);
        // mostly every queue has room, and nothing has to wait
        if sending.open != 0 {
            self.send_later(now, &mut sending).await;
        }
        if sending.is_taken {
            return Ok(());
        }
        if let Some(e) = sending.failed {
            return Err(e);
        }
        if T::DROPS_OLD && sending.open == 0 {
            // a value that got too old on every bus
            return Ok(());
        }
        self.with(|shared| {
            let now = shared.slots.free(self.clock.now());
            shared.sender.abandon(now);
        });
        self.on_each(T::cancel_waiting);
        self.with(Shared::expire_looks);
        Err(RedundantError::SendTimeout)
    }

    /// Tries until no bus is open, and at most for the send timeout from `start`.
    async fn send_later(
        &self,
        start: Instant,
        sending: &mut Sending<'_, T::Error, impl Carried, S>,
    ) {
        let deadline = self.free(start) + self.send_timeout;
        loop {
            let look_at = self.with(|shared| {
                // not before the free time gets there
                let deadline = shared.slots.earliest(deadline, || self.clock.now());
                shared.look_at.unwrap_or(deadline).min(deadline)
            });
            let tried = poll_fn(|cx| self.poll_send(cx, sending));
            match select(tried, self.clock.wait_until(look_at)).await {
                Either::First(()) => return,
                Either::Second(()) => {}
            }
            if self.free(self.clock.now()) >= deadline {
                return;
            }
        }
    }
}

/// A mutex that an interrupt may lock, for the [CanStop] of a [RedundantCan].
///
/// `CriticalSectionRawMutex` is one. `NoopRawMutex` is one too: it isn't `Sync`, so no other interrupt gets at what it
/// guards. `ThreadModeRawMutex` is none, it panics in an interrupt. Implement this for a mutex of your own whose `lock`
/// neither panics nor waits there:
///
/// ```
/// use ww_device::can::redundant::InterruptMutex;
/// use ww_device::can::mutex::{CriticalSectionRawMutex, RawMutex};
///
/// struct Own(CriticalSectionRawMutex);
///
/// // SAFETY: the mutex inside guards it
/// unsafe impl RawMutex for Own {
///     const INIT: Self = Own(CriticalSectionRawMutex::INIT);
///
///     fn lock<R>(&self, f: impl FnOnce() -> R) -> R {
///         self.0.lock(f)
///     }
/// }
///
/// impl InterruptMutex for Own {}
/// ```
#[diagnostic::on_unimplemented(
    message = "an interrupt may not lock `{Self}`, so it can't send a stop",
    note = "take `CriticalSectionRawMutex`, or implement `InterruptMutex` for a mutex of your own"
)]
pub trait InterruptMutex: RawMutex {}

impl InterruptMutex for CriticalSectionRawMutex {}
impl InterruptMutex for NoopRawMutex {}

/// Sends a stop on every bus, from a task or an interrupt, with one transfer count. The frame has it already: one
/// [SlotNumbers](super::hold::SlotNumbers) counts for the node. [With slots](RedundantCan::with_slots) it gets it here.
///
/// A bus that doesn't deliver it gives it up a copy window after another one did, as long as one half is polled or
/// [RedundantCan::run] runs. A firmware whose buses have different nodes keeps it on each
/// ([Hold::with_stops_on_every_bus](super::hold::Hold::with_stops_on_every_bus)).
///
/// An interrupt has to be able to lock `M` ([InterruptMutex]). A `ThreadModeRawMutex` panics there, so it is refused:
///
/// ```compile_fail,E0277
/// use ww_device::Clock;
/// use ww_device::can::CanQueue;
/// use ww_device::can::hold::CanStop;
/// use ww_device::can::mutex::RawMutex;
/// use ww_device::can::redundant::RedundantCan;
///
/// // true of `ThreadModeRawMutex` too
/// fn any<M: RawMutex, T: CanQueue + CanStop, C: Clock>(can: &RedundantCan<M, T, C, 2>) -> impl CanStop {
///     can
/// }
/// ```
///
/// ```
/// # use ww_device::Clock;
/// # use ww_device::can::CanQueue;
/// # use ww_device::can::hold::CanStop;
/// # use ww_device::can::redundant::RedundantCan;
/// use ww_device::can::redundant::InterruptMutex;
///
/// fn safe<M: InterruptMutex, T: CanQueue + CanStop, C: Clock>(can: &RedundantCan<M, T, C, 2>) -> impl CanStop {
///     can
/// }
/// ```
impl<
    M: InterruptMutex,
    T: CanQueue + CanStop,
    C: Clock,
    const BUSES: usize,
    P: MaybeOwn<BUSES>,
    S: MaybeSlots,
> CanStop for &RedundantCan<M, T, C, BUSES, P, S>
{
    /// True when each bus has it. After a false one, the same call again leaves out those that do.
    ///
    /// Each step locks the drivers for one bus. A stop that an interrupt sends in between goes out after this one on every
    /// bus, and a [drop_stop](CanStop::drop_stop) there gives this one up too.
    fn send_stop(&mut self, frame: TxFrame<'_>) -> bool {
        if frame.data.len() > FD_FRAME_LEN {
            return false;
        }
        let delivered = self.delivered_stops();
        let last = delivered.iter().flatten().copied();
        let last = last.reduce(StopCount::latest);
        let id = loop {
            // of the code that this call interrupted
            self.put_stop(&delivered);
            if let Some(id) = self.with(|shared| shared.note_stop(frame, last)) {
                break id;
            }
        };
        self.put_stop(&delivered);
        let is_sent = self.with(|shared| shared.is_stop_sent(id));
        self.move_all();
        is_sent
    }

    fn stop(&mut self) -> StopState {
        let (states, open) = self.with(|shared| {
            let states = shared.drivers.each_mut().map(|bus| bus.stop());
            (states, shared.open_for_stop())
        });
        // a bus that is still to get it has not sent it
        let mut waits = (states.iter().enumerate())
            .map(|(bus, state)| *state != StopState::Idle || open & 1 << bus != 0);
        if waits.clone().all(|waits| waits) {
            StopState::Waiting
        } else if waits.any(|waits| waits) {
            StopState::SomeBuses
        } else {
            StopState::Idle
        }
    }

    fn drop_stop(&mut self) {
        self.with(|shared| {
            // in one step for all buses, or a stop that comes in between would be dropped on some of them
            shared.stop = None;
            shared.drivers.iter_mut().for_each(T::drop_stop);
            shared.slots.drop_stop();
        });
        self.move_all();
    }
}

impl<
    M: InterruptMutex,
    T: CanQueue + CanStop,
    C: Clock,
    const BUSES: usize,
    P: MaybeOwn<BUSES>,
    S: MaybeSlots,
> RedundantCan<M, T, C, BUSES, P, S>
{
    /// Gives the noted stop to the buses that are still to get it, with the lock taken for each step of a bus by itself.
    /// `delivered` is the last stop that each bus delivered.
    fn put_stop(&self, delivered: &[Option<StopCount>; BUSES]) {
        for bus in 0..BUSES {
            let is_open = |shared: &mut Shared<T, BUSES, S>| shared.open_for_stop() & 1 << bus != 0;
            if !self.with(is_open) {
                continue;
            }
            // an interrupt before it may have taken long
            let now = self.clock.now();
            self.with(|shared| {
                if is_open(shared) {
                    // what the others delivered: the same stop after that is a new one
                    shared.limit_stops_on(bus, delivered, now);
                }
            });
            self.with(|shared| shared.put_stop(bus, now));
        }
    }

    /// Lets every driver do what a stop left to do, one frame for each bus in turn: none waits until another one is
    /// done.
    fn move_all(&self) {
        let mut is_more = true;
        while is_more {
            is_more = false;
            self.on_each(|driver| is_more |= driver.move_one());
        }
    }
}

/// The interrupt of a schedule: each step is done on every bus, with the lock taken for each bus by itself, so that a
/// stop may come in between. A slot is requested on every bus before anything else is done about it. Its frame has one
/// identifier on all of them. See [slots].
///
/// It needs [RedundantCan::with_slots], drivers that hold their frames, and a mutex that an interrupt may lock.
///
/// ```
/// # use ww_device::Clock;
/// # use ww_device::can::CanQueue;
/// # use ww_device::can::hold::CanHold;
/// use ww_device::can::redundant::{InterruptMutex, RedundantCan, Slots};
///
/// fn hold<M: InterruptMutex, T: CanQueue + CanHold, C: Clock>(
///     can: &RedundantCan<M, T, C, 3, (), Slots>,
/// ) -> impl CanHold {
///     can
/// }
/// ```
///
/// ```compile_fail,E0277
/// # use ww_device::Clock;
/// # use ww_device::can::CanQueue;
/// # use ww_device::can::hold::CanHold;
/// use ww_device::can::redundant::{InterruptMutex, RedundantCan};
///
/// // without `with_slots`
/// fn hold<M: InterruptMutex, T: CanQueue + CanHold, C: Clock>(
///     can: &RedundantCan<M, T, C, 3>,
/// ) -> impl CanHold {
///     can
/// }
/// ```
impl<M: InterruptMutex, T: CanQueue + CanHold, C: Clock, const BUSES: usize, P: MaybeOwn<BUSES>>
    CanHold for &RedundantCan<M, T, C, BUSES, P, Slots>
{
    const BUSES: usize = BUSES;
    #[cfg(feature = "slot-servo")]
    const STAMPS_SLOTS: bool = T::STAMPS_SLOTS;
    const ARMS_SLOTS: bool = T::ARMS_SLOTS;
    const ARMED_AHEAD: Micros<u32> = T::ARMED_AHEAD;
    const READS_RECEIVED: bool = T::READS_RECEIVED;

    fn read_received(&mut self) -> bool {
        let mut has_read = false;
        self.on_each(|can| has_read |= can.read_received());
        has_read
    }

    #[cfg(feature = "slot-servo")]
    fn take_slot_start(&mut self, bus: usize) -> Option<TxStamp> {
        self.with(|shared| shared.drivers.get_mut(bus)?.take_slot_start(0))
    }

    fn go_on(&mut self) -> bool {
        (0..BUSES).any(|bus| self.with(|shared| shared.drivers[bus].go_on()))
    }

    /// Each frame in a critical section of its own.
    fn go_on_all(&mut self) {
        for bus in 0..BUSES {
            while self.with(|shared| shared.drivers[bus].go_on()) {}
        }
    }

    fn slot_waits(&mut self) -> bool {
        self.with(|shared| shared.drivers.iter_mut().any(T::slot_waits))
    }

    /// As [go_on_all](CanHold::go_on_all).
    fn go_on_to_slot(&mut self) {
        for bus in 0..BUSES {
            self.go_on_to_slot_on(bus);
        }
    }

    /// One frame, of the first bus that has one. A stop or a sync that waits on any bus comes before it.
    fn clear_way(&mut self) -> bool {
        !self.slot_waits()
            && (0..BUSES).any(|bus| self.with(|shared| shared.drivers[bus].clear_way()))
    }

    /// Each step in a critical section of its own, as in [go_on_all](CanHold::go_on_all).
    fn go_on_and_arm(&mut self, at: Instant) -> Arming {
        let mut arming = Arming::Armed;
        for bus in 0..BUSES {
            self.go_on_to_slot_on(bus);
            arming = arming.max(self.with(|shared| shared.drivers[bus].arm_slot(at)));
        }
        arming
    }

    fn hold(&mut self) {
        let now = self.clock.now();
        self.with(|shared| shared.slots.stop_time(now));
        self.on_each(T::hold);
    }

    fn block_starts(&mut self) {
        let now = self.clock.now();
        self.with(|shared| shared.slots.stop_time(now));
    }

    fn block_ends(&mut self) {
        let now = self.clock.now();
        self.with(|shared| shared.slots.start_time(now));
    }

    fn drop_held(&mut self, mut is: impl FnMut(TxFrame<'_>) -> bool) -> bool {
        (0..BUSES).any(|bus| {
            self.with(|shared| {
                let driver = &mut shared.drivers[bus];
                let was_one = driver.drop_held(&mut is);
                if driver.has_only_dropped() {
                    shared.sender.given_up(bus);
                    shared.expire_looks();
                }
                was_one
            })
        })
    }

    /// On every bus. No sync gets a transfer count from here to the start.
    fn prepare_slot(&mut self, frame: TxFrame<'_>) {
        let id = self.with(|shared| shared.slots.prepare_slot(frame.id));
        self.on_each(|driver| driver.prepare_slot(TxFrame { id, ..frame }));
    }

    /// On each bus that can, also when another one can't.
    fn arm_slot(&mut self, at: Instant) -> Arming {
        let mut arming = Arming::Armed;
        for bus in 0..BUSES {
            arming = arming.max(self.with(|shared| shared.drivers[bus].arm_slot(at)));
        }
        arming
    }

    fn is_slot_started(&mut self) -> bool {
        let mut is_started = false;
        for bus in 0..BUSES {
            is_started |= self.with(|shared| shared.drivers[bus].is_slot_started());
        }
        is_started
    }

    fn start_slot(&mut self, frame: TxFrame<'_>) {
        self.start_slot_on_each(frame, |_| {});
    }

    /// The buses that have the frame prepared come first, one right after the other. No sync gets a transfer count until
    /// every bus has the frame.
    fn start_slot_on_each(&mut self, frame: TxFrame<'_>, mut started: impl FnMut(usize)) {
        let mut is_requested = [false; BUSES];
        for (bus, is_requested) in is_requested.iter_mut().enumerate() {
            let is_started;
            (is_started, *is_requested) = self.with(|shared| {
                let driver = &mut shared.drivers[bus];
                (driver.is_slot_started(), driver.request_slot())
            });
            // one that the hardware started was in time
            if *is_requested && !is_started {
                started(bus);
            }
        }
        self.with(|shared| {
            let drivers = &mut shared.drivers;
            shared.slots.start_slot(frame.id, |id| {
                for (bus, driver) in drivers.iter_mut().enumerate() {
                    if !is_requested[bus] {
                        driver.start_slot(TxFrame { id, ..frame });
                        started(bus);
                    }
                }
            });
        });
    }

    /// On every bus, whatever is known of it: a slot waits for none.
    fn send_slot(&mut self, frame: TxFrame<'_>) {
        self.with(|shared| {
            let drivers = &mut shared.drivers;
            shared.slots.number_slot(frame.id, |id| {
                for driver in drivers {
                    driver.send_slot(TxFrame { id, ..frame });
                }
            });
        });
    }

    fn close(&mut self) {
        self.with(|shared| shared.slots.drop_prepared());
        self.on_each(T::close);
    }

    fn release(&mut self) {
        let now = self.clock.now();
        self.with(|shared| shared.slots.drop_prepared());
        self.on_each(T::release);
        self.with(|shared| shared.slots.start_time(now));
    }

    fn is_held(&mut self) -> bool {
        self.with(|shared| shared.drivers.iter_mut().any(T::is_held))
    }

    fn slots(&mut self, bus: usize) -> SlotCounts {
        self.with(|shared| {
            let driver = shared.drivers.get_mut(bus);
            driver.map(|driver| driver.slots(0)).unwrap_or_default()
        })
    }
}

/// What [RedundantCan::split] gives.
pub type Halves<
    'a,
    M,
    T,
    C,
    R,
    const BUSES: usize,
    const FRAMES: usize,
    const LEN: usize,
    P = (),
    V = FirstCopy,
    S = (),
> = (
    RedundantTx<'a, M, T, C, BUSES, P, S>,
    RedundantRx<'a, M, T, C, R, BUSES, FRAMES, LEN, P, V, S>,
);

/// The transmit half: sends every frame on all buses, see [RedundantCan].
pub struct RedundantTx<'a, M: RawMutex, T, C, const BUSES: usize, P = (), S = ()> {
    can: &'a RedundantCan<M, T, C, BUSES, P, S>,
}

impl<M: RawMutex, T: CanQueue, C: Clock, const BUSES: usize, P: MaybeOwn<BUSES>, S: MaybeSlots>
    CanTx for RedundantTx<'_, M, T, C, BUSES, P, S>
{
    type Error = RedundantError<T::Error>;
    const IS_SCHEDULED: bool = T::IS_SCHEDULED;
    const DROPS_OLD: bool = T::DROPS_OLD;

    /// Waits for room on each bus that works, and at most until the send timeout. Fine when one bus took the frame. The
    /// mark is dropped without [OwnBytes].
    fn send(
        &mut self,
        id: u32,
        data: &[u8],
        mark: Option<u8>,
    ) -> impl Future<Output = Result<(), Self::Error>> {
        self.send_frame(id, data, mark, false)
    }

    fn set_age(&mut self, age: Duration) {
        if T::DROPS_OLD {
            self.can.with(|shared| {
                shared
                    .drivers
                    .iter_mut()
                    .for_each(|driver| driver.set_age(age))
            });
        }
    }

    /// A value that is too old on every bus is fine too.
    fn send_frame(
        &mut self,
        id: u32,
        data: &[u8],
        mark: Option<u8>,
        is_value: bool,
    ) -> impl Future<Output = Result<(), Self::Error>> {
        if T::DROPS_OLD {
            self.can.with(|shared| {
                for driver in &mut shared.drivers {
                    driver.next_is_value(is_value);
                }
            });
        }
        self.can.send(id, data, mark)
    }

    /// With [OwnBytes], and when the drivers of all buses do.
    fn stamps_tx(&self) -> bool {
        P::USED
            && self
                .can
                .with(|shared| shared.drivers.iter().all(CanTx::stamps_tx))
    }

    /// Gives the stamps to [OwnBytes::started]. None: a frame has one on each bus.
    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        if P::USED {
            self.can.with(|shared| {
                for (bus, driver) in shared.drivers.iter_mut().enumerate() {
                    while let Some(stamp) = driver.take_tx_stamp() {
                        self.can.own.started(bus, stamp);
                    }
                }
            });
        }
        None
    }
}

/// A frame that was read, without its bytes: a [CanRxFrame] in half of its room.
struct Read<S: MaybeSlots> {
    at: CameAt,
    id: u32,
    len: u8,
    extended: bool,
    /// `at` is its stamp.
    is_stamped: bool,
    /// `at` without the blocks of a schedule: the copies are told apart by it.
    free: S::Came,
}

impl<S: MaybeSlots> Read<S> {
    /// The frame, of `bus`, with its bytes at the start of `data`.
    #[inline(always)]
    fn copy<'d>(&self, bus: usize, data: &'d [u8]) -> (CopyFrame<'d>, CameAt) {
        let copy = CopyFrame {
            bus,
            id: self.id,
            extended: self.extended,
            data: &data[..usize::from(self.len)],
        };
        (copy, self.on_schedule())
    }

    /// `at` without the blocks of a schedule.
    fn on_schedule(&self) -> CameAt {
        S::came_at(self.free, self.at)
    }

    fn frame(&self) -> CanRxFrame {
        CanRxFrame {
            id: self.id,
            extended: self.extended,
            len: usize::from(self.len),
            stamp: self.is_stamped.then_some(self.at.latest),
        }
    }
}

/// The [rank](CopyFrame::rank) of a 29-bit identifier with `priority`.
fn rank_of(priority: Priority) -> usize {
    usize::from(Priority::HIGHEST.level() - priority.level()).min(RANKS - 1)
}

/// The earlier of two times, of those that are known.
fn earlier(one: Option<Instant>, other: Option<Instant>) -> Option<Instant> {
    match (one, other) {
        (Some(one), Some(other)) => Some(one.min(other)),
        (one, other) => one.or(other),
    }
}

/// The bus after `bus`, in turn.
fn after<const BUSES: usize>(bus: usize) -> usize {
    if bus + 1 == BUSES { 0 } else { bus + 1 }
}

/// See [CopyFrame::rank].
fn rank(id: u32, extended: bool) -> usize {
    let frame = CopyFrame {
        bus: 0,
        id,
        extended,
        data: &[],
    };
    frame.rank()
}

/// Of two frames of one [rank](CopyFrame::rank) that are to pass on, whether `this` goes before `first`. Another bus may still
/// have the frames that are missing before the one, behind the other. The count tells it for one sender and priority, and
/// otherwise the older frame goes first. Times that aren't known decide nothing.
///
/// The times are those of the clock. Without the blocks of a schedule all frames in one have the same time, and a node that
/// doesn't know the schedule yet sends there too.
fn goes_before(
    (this, this_at): &(CopyFrame<'_>, CameAt),
    (first, first_at): &(CopyFrame<'_>, CameAt),
) -> bool {
    this.precedes(first) || (!first.precedes(this) && this_at.latest < first_at.earliest)
}

/// What [RedundantRx] takes next.
#[derive(Copy, Clone)]
struct Next {
    bus: usize,
    /// In [Fronts::places] of the bus.
    place: usize,
    found: FoundCopy,
}

impl Next {
    /// It is to pass on, but frames before it may still wait on another bus.
    fn is_to_pass(&self) -> bool {
        matches!(self.found.arrival(), Arrival::First { .. })
    }
}

/// A frame of a bus that was not passed on yet.
struct Slot<const LEN: usize, S: MaybeSlots> {
    read: Option<Read<S>>,
    /// Its [rank], while there is a frame.
    rank: u8,
    /// [Fronts::reads] at that time.
    order: u8,
    data: [u8; LEN],
}

impl<const LEN: usize, S: MaybeSlots> Slot<LEN, S> {
    const EMPTY: Self = Slot {
        read: None,
        rank: 0,
        order: 0,
        data: [0; LEN],
    };
}

/// The first frame of each [rank](CopyFrame::rank) that a bus received and that was not passed on yet. A driver hands out
/// stops and slots before older frames, so one frame alone would hide older ones of another rank.
///
/// Any place holds any rank: an interrupt may bring a stop after the driver told that an ordinary frame is next. Then the bus
/// has two stops here for a while.
struct Fronts<const LEN: usize, S: MaybeSlots> {
    places: [Slot<LEN, S>; RANKS],
    /// By rank: the place of the frame that was read first, [Self::NO_PLACE] without one. Kept, because each look at the
    /// frames asks for it several times.
    first: [u8; RANKS],
    /// Frames read so far, wrapping.
    reads: u8,
    /// [Read::free] of the last frame of each rank, also after that was passed on. A slot passes older frames in the queue,
    /// so its time isn't one that they came after.
    last: [S::Came; RANKS],
}

impl<const LEN: usize, S: MaybeSlots> Fronts<LEN, S> {
    const NO_PLACE: u8 = u8::MAX;

    const EMPTY: Self = Fronts {
        places: [const { Slot::EMPTY }; RANKS],
        first: [Self::NO_PLACE; RANKS],
        reads: 0,
        last: [S::NEVER; RANKS],
    };

    fn is_empty(&self) -> bool {
        self.first == [Self::NO_PLACE; RANKS]
    }

    /// The place of the frame of `rank` that was read first.
    #[inline(always)]
    fn first(&self, rank: usize) -> Option<usize> {
        let place = self.first[rank];
        (place != Self::NO_PLACE).then_some(usize::from(place))
    }

    /// [Self::first] by a search. A loop: `max_by_key` divides by the size of a slot, which a Cortex-M0+ does in software.
    fn find_first(&self, rank: u8) -> u8 {
        let mut first = Self::NO_PLACE;
        let mut age = 0;
        for (place, slot) in self.places.iter().enumerate() {
            let this = self.reads.wrapping_sub(slot.order);
            if slot.read.is_some() && slot.rank == rank && this >= age {
                first = place as u8;
                age = this;
            }
        }
        first
    }

    fn take(&mut self, place: usize) -> Option<Read<S>> {
        let slot = self.places.get_mut(place)?;
        let (read, rank) = (slot.read.take()?, slot.rank);
        self.first[usize::from(rank)] = self.find_first(rank);
        Some(read)
    }

    /// Where the next frame of the driver goes: a frame of the rank `next`, `None` when the driver doesn't tell it. None
    /// without room, and while a frame of that rank is here.
    fn room_for(&self, next: impl FnOnce() -> Option<usize>) -> Option<usize> {
        if self.is_empty() {
            return Some(0);
        }
        let free = self.places.iter().position(|slot| slot.read.is_none())?;
        let next = next()?;
        self.first(next).is_none().then_some(free)
    }

    #[inline(always)]
    fn keep(&mut self, place: usize, read: Read<S>) {
        let rank = rank(read.id, read.extended);
        self.last[rank] = read.free;
        self.reads = self.reads.wrapping_add(1);
        let slot = &mut self.places[place];
        slot.order = self.reads;
        slot.rank = rank as u8;
        slot.read = Some(read);
        if self.first[rank] == Self::NO_PLACE {
            self.first[rank] = place as u8;
        }
    }

    /// The frame at `place`, of `bus`.
    #[inline(always)]
    fn copy(&self, bus: usize, place: usize) -> Option<(CopyFrame<'_>, CameAt)> {
        let slot = self.places.get(place)?;
        Some(slot.read.as_ref()?.copy(bus, &slot.data))
    }

    /// [Self::copy] with the time by the clock.
    #[inline(always)]
    fn on_clock(&self, bus: usize, place: usize) -> Option<(CopyFrame<'_>, CameAt)> {
        let slot = self.places.get(place)?;
        let read = slot.read.as_ref()?;
        Some((read.copy(bus, &slot.data).0, read.at))
    }

    /// When the oldest frame of `rank` came that may still wait on this bus. A driver that doesn't tell what is next may have
    /// one behind the frame that is here.
    fn oldest(&self, rank: usize) -> Option<Instant> {
        let earliest = |slot: &Slot<LEN, S>| Some(slot.read.as_ref()?.on_schedule().earliest);
        match self.first(rank) {
            Some(place) => earliest(&self.places[place]),
            None => {
                let mut oldest = None;
                for slot in &self.places {
                    oldest = earlier(oldest, earliest(slot));
                }
                oldest
            }
        }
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
    P = (),
    V: PassRule = FirstCopy,
    S: MaybeSlots = (),
> {
    can: &'a RedundantCan<M, T, C, BUSES, P, S>,
    drivers: [R; BUSES],
    copies: CopyMatcher<BUSES, FRAMES, V>,
    fronts: [Fronts<LEN, S>; BUSES],
    /// The bus to look at first, so that all queues are read in turn.
    turn: usize,
    /// A bit per bus whose driver did its upkeep in this poll of the task, see [CanRx::has_frame].
    tended: u8,
    /// When every queue was last seen empty. What is found waiting came after this.
    empty_at: Instant,
    /// [Shared::changes] as `copies` knows it.
    changes: u16,
}

impl<M, T, C, R, const BUSES: usize, const FRAMES: usize, const LEN: usize, P, V, S>
    RedundantRx<'_, M, T, C, R, BUSES, FRAMES, LEN, P, V, S>
where
    M: RawMutex,
    T: CanQueue,
    C: Clock,
    R: CanRx,
    P: MaybeOwn<BUSES>,
    V: PassRule,
    S: MaybeSlots,
{
    /// [Self::next_received], and the upkeep of the drivers unless [Self::wait] follows, which does it: a bus that is off
    /// comes back also while another one brings frames without a pause.
    fn poll_received(
        &mut self,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Result<Option<CanRxFrame>, RedundantError<R::Error>> {
        let received = self.next_received(cx, buf);
        if !matches!(received, Ok(None)) {
            for (bus, driver) in self.drivers.iter_mut().enumerate() {
                if self.tended & 1 << bus == 0 {
                    // a frame that came meanwhile is for the next call, which looks again
                    let _ = driver.has_frame(Some(cx));
                }
            }
        }
        received
    }

    /// The next frame to pass on of those the buses already received, without waiting. None when there is none, and then
    /// all slots are empty.
    ///
    /// The drivers are polled with the waker of the task: one that recovers from bus-off starts a timer with it.
    fn next_received(
        &mut self,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Result<Option<CanRxFrame>, RedundantError<R::Error>> {
        while let Some(next) = self.next(cx)? {
            self.turn = after::<BUSES>(next.bus);
            if let Some(frame) = self.take(next, buf) {
                return Ok(Some(frame));
            }
        }
        self.empty_at = self.can.clock.now();
        self.copies.all_read();
        Ok(None)
    }

    /// Goes by the new window. True while there may be frames from before it: this dropped some.
    #[cold]
    #[inline(never)]
    fn restart(&mut self) -> bool {
        let (changes, changed_at, window) =
            (self.can).with(|shared| (shared.changes, shared.changed_at, shared.sender.window()));
        let mut is_old = self.copies.restart(window);
        for front in &mut self.fronts {
            for place in 0..RANKS {
                let read = front.places[place].read.as_ref();
                if read.is_some_and(|read| read.at.earliest < changed_at) {
                    front.take(place);
                    is_old = true;
                }
            }
        }
        if !is_old {
            self.changes = changes;
        }
        is_old
    }

    /// Reads on until every bus shows its first frame of each rank, as far as its driver tells what is next. True when it read
    /// one.
    ///
    /// A driver that tells that it has nothing is not polled, so no waker is registered here. No wake-up is lost by that:
    /// before the task waits, [Self::wait] polls every driver, which registers the waker first and looks at its queue after
    /// that. A frame that came since the look here is found then, and a later one wakes the task.
    fn fill(&mut self, cx: &mut Context<'_>) -> Result<bool, RedundantError<R::Error>> {
        let mut has_read = false;
        for (bus, (front, driver)) in self.fronts.iter_mut().zip(&mut self.drivers).enumerate() {
            // each round fills a place
            while let Some(place) = front.room_for(|| driver.next_priority().map(rank_of)) {
                // with a frame here, `room_for` has asked the driver already
                if front.is_empty() && driver.has_frame(None) == Some(false) {
                    break;
                }
                self.tended |= 1 << bus;
                let read = pin!(driver.receive(&mut front.places[place].data)).poll(cx);
                let Poll::Ready(read) = read else {
                    break;
                };
                let frame = read.map_err(|error| RedundantError::Bus { bus, error })?;
                let read = self.can.read(frame, self.empty_at, &front.last);
                front.keep(place, read);
                has_read = true;
            }
        }
        Ok(has_read)
    }

    /// The frame that goes next, see [Self::choose].
    fn next(&mut self, cx: &mut Context<'_>) -> Result<Option<Next>, RedundantError<R::Error>> {
        loop {
            self.fill(cx)?;
            if self.can.with(|shared| shared.changes) == self.changes || !self.restart() {
                break;
            }
        }
        loop {
            let Some(rank) = self.first_rank() else {
                return Ok(None);
            };
            let next = self.choose(rank);
            let is_to_pass = next.as_ref().is_some_and(Next::is_to_pass);
            let is_shown = |front: &Fronts<LEN, S>| front.first(rank).is_some();
            if !is_to_pass || self.fronts.iter().all(is_shown) {
                return Ok(next);
            }
            // an interrupt may have brought frames before it to a bus after `fill` found nothing there
            if !self.fill(cx)? {
                return Ok(next);
            }
        }
    }

    /// The lowest rank of all frames that were read. None without a frame.
    fn first_rank(&self) -> Option<usize> {
        (0..RANKS).find(|rank| self.fronts.iter().any(|front| front.first(*rank).is_some()))
    }

    /// The frame of `rank` that goes next: that of the first bus from `turn` on whose frame is none to pass on. Else the one
    /// that no other bus has a frame before ([goes_before]). Where that tells nothing, one that follows what was passed on
    /// goes before one after a gap. Buses that brought nothing have nothing that could go before it.
    ///
    /// The counts tell the order of one priority only, so the older frame goes first: a frame of another priority in the
    /// middle of a split message would end it for a receiver that has one class for both.
    ///
    /// Stops go before slots and slots before the others, and only frames of one rank are compared: nothing tells whether a
    /// slot is older than an ordinary frame that it passed in one queue and not in the other.
    ///
    /// A bus whose frame is far ahead of another one's waits until that got there, or the frames of the bus behind would
    /// come too late.
    fn choose(&self, rank: usize) -> Option<Next> {
        let first = |bus: usize| {
            let front = self.fronts.get(bus)?;
            let place = front.first(rank)?;
            front.copy(bus, place).map(|(copy, at)| (place, copy, at))
        };
        let mut oldest = None;
        for bus in 0..BUSES {
            oldest = earlier(oldest, first(bus).map(|(_, _, at)| at.latest));
        }
        let oldest = oldest?;
        let mut next: Option<Next> = None;
        let mut after_gap: Option<Next> = None;
        let mut bus = self.turn;
        for _ in 0..BUSES {
            if let Some((place, copy, at)) = first(bus)
                && !self.copies.is_ahead(at, oldest)
            {
                let found = self.copies.find_copy(&copy, at);
                let this = Next { bus, place, found };
                let Arrival::First { gap } = found.arrival() else {
                    return Some(this);
                };
                let first = if gap { &mut after_gap } else { &mut next };
                if first.is_none_or(|first| self.is_before(&this, &first)) {
                    *first = Some(this);
                }
            }
            bus = after::<BUSES>(bus);
        }
        // a gap is one of its own priority: the frame may still be older than one that follows
        if let (Some(follows), Some(gap)) = (&next, &after_gap)
            && self.is_before(gap, follows)
        {
            return after_gap;
        }
        next.or(after_gap)
    }

    /// See [goes_before].
    fn is_before(&self, this: &Next, first: &Next) -> bool {
        let on_clock = |next: &Next| self.fronts[next.bus].on_clock(next.bus, next.place);
        on_clock(this)
            .zip(on_clock(first))
            .is_some_and(|(this, first)| goes_before(&this, &first))
    }

    /// Takes the frame out of its place, and into `buf` when it is to pass on.
    fn take(&mut self, next: Next, buf: &mut [u8]) -> Option<CanRxFrame> {
        let Next { bus, place, found } = next;
        let rank = usize::from(self.fronts[bus].places[place].rank);
        let mut oldest = None;
        for front in &self.fronts {
            oldest = earlier(oldest, front.oldest(rank));
        }
        let front = &mut self.fronts[bus];
        let read = front.take(place)?;
        let slot = &front.places[place];
        let is_first = (self.can).judge(&mut self.copies, bus, &read, &slot.data, found, oldest);
        if !is_first {
            return None;
        }
        let frame = read.frame();
        buf[..frame.len].copy_from_slice(&slot.data[..frame.len]);
        Some(frame)
    }

    /// Waits for a frame of any bus, with all slots empty. Takes frames back meanwhile.
    async fn wait(&mut self) -> Result<(), RedundantError<R::Error>> {
        let can = self.can;
        let (read, bus) = {
            let mut each = self.drivers.iter_mut().zip(&mut self.fronts);
            let mut reads = pin!(select_array(core::array::from_fn::<_, BUSES, _>(|_| {
                let (driver, front) = each.next().expect("a driver and its frames for each bus");
                driver.receive(&mut front.places[0].data)
            })));
            let mut tend = pin!(can.tend_unless_run());
            poll_fn(|cx| match reads.as_mut().poll(cx) {
                Poll::Ready(read) => Poll::Ready(read),
                Poll::Pending => tend.as_mut().poll(cx).map(|never| match never {}),
            })
            .await
        };
        // the last poll went from the first bus to this one, and is the one that goes on now
        self.tended = (0..=bus).fold(0, |tended, bus| tended | 1 << bus);
        self.empty_at = can.clock.now();
        let frame = read.map_err(|error| RedundantError::Bus { bus, error })?;
        let front = &mut self.fronts[bus];
        front.keep(0, can.read(frame, self.empty_at, &front.last));
        Ok(())
    }
}

impl<M, T, C, R, const BUSES: usize, const FRAMES: usize, const LEN: usize, P, V, S> CanRx
    for RedundantRx<'_, M, T, C, R, BUSES, FRAMES, LEN, P, V, S>
where
    M: RawMutex,
    T: CanQueue,
    C: Clock,
    R: CanRx,
    P: MaybeOwn<BUSES>,
    V: PassRule,
    S: MaybeSlots,
{
    type Error = RedundantError<R::Error>;

    /// Waits for a frame that is not a copy. Cancel-safe.
    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Self::Error> {
        self.tended = 0;
        loop {
            if let Some(frame) = poll_fn(|cx| Poll::Ready(self.poll_received(cx, buf))).await? {
                return Ok(frame);
            }
            self.wait().await?;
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
