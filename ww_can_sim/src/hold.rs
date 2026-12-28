//! [HoldDriver]: a simulated node whose waiting frames an interrupt can hold back, for a schedule on the bus, and take
//! back for a stop.

use std::sync::{Arc, Mutex, MutexGuard};
use std::task::Waker;
use std::time::Duration;

use tokio::sync::Notify;
use ww_device::Clock;
use ww_device::Instant;
use ww_device::blocking::LimitWait;
use ww_device::can::age::{Age, MaxAge, NoAge};
use ww_device::can::hold::{
    CanHold, CanStop, Hold, Outcome, Place, SlotCounts, SlotNumbers, StopCount, StopState,
    TakeBack, TxFrame,
};
use ww_device::can::{BlockingCanTx, CanQueue, CanQueueState, CanTx, TxStamp};

use crate::node;
use crate::{Crystal, Driver, ErrorState, SendError};

/// The TX FIFO of the simulated controller, as deep as that of an STM32 FDCAN.
const DEPTH: usize = 3;
/// Frames a node can keep: its FIFO, a stop, a slot and a time sync.
const FRAMES: usize = DEPTH + 3;

/// [Driver] with [CanHold] and [CanStop]. Clones are handles of one node: one for the server's sink, one for the
/// interrupt of the schedule or of a stop. [Self::run] is the node's CAN interrupt and has to run beside them.
///
/// A step of [CanHold] happens when it is called. An interrupt that runs late waits for
/// [Node::interrupt](crate::Node::interrupt) first, as [Self::run] does.
///
/// At a bus-off, frames that wait stay and go out later. With
/// [NodeConfig::cancel_at_bus_off](crate::NodeConfig::cancel_at_bus_off) they are dropped, those that are held too. A
/// stop stays in both cases.
///
/// With `STOP_BUFFER` the node has a buffer for the stop, see [Self::with_stop_buffer]. `A` limits the age of a published
/// value, see [Self::with_max_age].
pub struct HoldDriver<const STOP_BUFFER: bool = false, A: Age = NoAge> {
    driver: Driver,
    state: Arc<Mutex<State<A>>>,
    /// A value waits that the timer of [Self::run] doesn't know
    timer: Arc<Notify>,
}

impl<const STOP_BUFFER: bool, A: Age> Clone for HoldDriver<STOP_BUFFER, A> {
    fn clone(&self) -> Self {
        HoldDriver {
            driver: self.driver.clone(),
            state: self.state.clone(),
            timer: self.timer.clone(),
        }
    }
}

struct State<A: Age> {
    hold: Hold<FRAMES, 64, A>,
    /// `None` when the counts of level 6 come with the frames
    numbers: Option<SlotNumbers>,
    drops_at_bus_off: bool,
    /// Bus-offs seen so far
    times_off: u32,
}

/// The mailboxes of the simulated controller, for [Hold].
struct Mailboxes<'a, const STOP_BUFFER: bool>(&'a Driver);

impl<const STOP_BUFFER: bool> Mailboxes<'_, STOP_BUFFER> {
    /// Whether the mailboxes take a frame: beside a stop in its buffer, one at a time.
    fn is_open(&self) -> bool {
        let node = &self.0.node;
        node.error_state() != ErrorState::BusOff && !(node.has_stop() && node.waiting() > 1)
    }
}

impl<const STOP_BUFFER: bool> TakeBack for Mailboxes<'_, STOP_BUFFER> {
    const DEPTH: usize = DEPTH;
    const HAS_STOP_BUFFER: bool = STOP_BUFFER;

    fn waiting(&mut self) -> usize {
        self.0.node.waiting()
    }

    fn queue(&mut self, frame: TxFrame<'_>) -> bool {
        if !self.is_open() {
            return false;
        }
        let queued = match frame.mark {
            Some(mark) => (self.0.node).try_send_marked(self.0.frame(frame.id, frame.data), mark),
            None => self.0.node.try_send(self.0.frame(frame.id, frame.data)),
        };
        has_room(queued).is_some()
    }

    fn queue_watched(&mut self, frame: TxFrame<'_>) -> Option<Place> {
        if !self.is_open() {
            return None;
        }
        let data = self.0.frame(frame.id, frame.data);
        has_room(self.0.node.try_send_watched(data, frame.mark)).map(place)
    }

    fn queue_stop(&mut self, frame: TxFrame<'_>) -> Option<Place> {
        if !STOP_BUFFER {
            return self.queue_watched(frame);
        }
        let node = &self.0.node;
        if node.error_state() == ErrorState::BusOff || node.waiting() > 1 {
            return None;
        }
        let data = self.0.frame(frame.id, frame.data);
        has_room(node.try_send_stop(data, frame.mark)).map(place)
    }

    fn cancel_stop(&mut self) {
        self.0.node.cancel_stop();
    }

    fn take_back(&mut self, mut taken: impl FnMut(Place, TxFrame<'_>)) {
        for back in self.0.node.take_back() {
            let frame = TxFrame {
                id: back.frame.id().raw(),
                data: back.frame.data(),
                mark: back.mark,
            };
            taken(place(back.place), frame);
        }
    }

    fn outcome(&mut self, place: Place) -> Option<Outcome> {
        let outcome = self.0.node.outcome(usize::from(place.0))?;
        Some(match outcome {
            node::Outcome::Sent => Outcome::Sent,
            node::Outcome::NotSent => Outcome::NotSent,
        })
    }
}

fn place(mailbox: usize) -> Place {
    Place(u8::try_from(mailbox).expect("three mailboxes and the buffer for a stop"))
}

fn has_room<T>(queued: Result<T, SendError>) -> Option<T> {
    match queued {
        Ok(queued) => Some(queued),
        Err(SendError::Full) => None,
        Err(e) => panic!("the driver sends frames of the bus's form: {e}"),
    }
}

impl HoldDriver {
    /// Holds the frames of `driver`'s node, which nothing else sends from. It gives the frames of level 6 and 7 their
    /// counts, those of slots and stops and those a sink sends.
    ///
    /// # Panics
    ///
    /// The node has other than 3 TX mailboxes, or a [buffer for the stop](crate::NodeConfig::stop_buffer).
    pub fn new(driver: Driver) -> Self {
        Self::with_numbers(driver, Some(SlotNumbers::new()))
    }

    /// One of several buses of a node: the frames of level 6 and 7 come with their counts, which are the same on each bus.
    ///
    /// # Panics
    ///
    /// As [Self::new].
    pub fn one_of(driver: Driver) -> Self {
        Self::with_numbers(driver, None)
    }
}

impl HoldDriver<true> {
    /// [HoldDriver::new] on a node with a buffer for the stop, as an STM32H72x and H73x can have.
    ///
    /// # Panics
    ///
    /// The node has other than 3 TX mailboxes, or no [buffer for the stop](crate::NodeConfig::stop_buffer).
    pub fn with_stop_buffer(driver: Driver) -> Self {
        Self::with_numbers(driver, Some(SlotNumbers::new()))
    }
}

impl HoldDriver {
    /// It keeps a stop until it delivered it, also when another bus of the node did
    /// ([Hold::with_stops_on_every_bus]). Call it before anything else.
    #[must_use]
    pub fn with_stops_on_every_bus(self) -> Self {
        self.with_hold(Hold::new().with_stops_on_every_bus())
    }
}

impl<const STOP_BUFFER: bool> HoldDriver<STOP_BUFFER> {
    /// Drops a published value that waited for `limit` ([MaxAge]), by the driver's [Crystal]. Call it before anything else.
    ///
    /// # Panics
    ///
    /// The driver has [no crystal](Driver::with_crystal).
    #[must_use]
    pub fn with_max_age(self, limit: Duration) -> HoldDriver<STOP_BUFFER, MaxAge<Crystal>> {
        let clock = self.clock().clone();
        self.with_hold(Hold::with_max_age(MaxAge::new(clock, limit)))
    }

    /// The same node with another hold.
    fn with_hold<A: Age>(self, hold: Hold<FRAMES, 64, A>) -> HoldDriver<STOP_BUFFER, A> {
        let state = self.lock();
        let state = State {
            hold,
            numbers: state.numbers.clone(),
            drops_at_bus_off: state.drops_at_bus_off,
            times_off: state.times_off,
        };
        HoldDriver {
            driver: self.driver.clone(),
            state: Arc::new(Mutex::new(state)),
            timer: Arc::default(),
        }
    }

    fn with_numbers(driver: Driver, numbers: Option<SlotNumbers>) -> Self {
        let config = driver.node.config();
        assert_eq!(config.mailboxes, DEPTH, "the TX FIFO of an STM32 FDCAN");
        assert_eq!(config.stop_buffer, STOP_BUFFER, "the buffer for the stop");
        let state = State {
            hold: Hold::new(),
            numbers,
            drops_at_bus_off: config.cancel_at_bus_off,
            times_off: driver.node.bus_offs(),
        };
        HoldDriver {
            driver,
            state: Arc::new(Mutex::new(state)),
            timer: Arc::default(),
        }
    }
}

impl<const STOP_BUFFER: bool> HoldDriver<STOP_BUFFER, MaxAge<Crystal>> {
    /// Values dropped so far because they were too old.
    pub fn values_dropped(&self) -> u32 {
        self.lock().hold.values_dropped().get()
    }
}

impl<const STOP_BUFFER: bool, A: Age> HoldDriver<STOP_BUFFER, A> {
    /// The node's CAN interrupt: it looks at every change of the controller, late by the node's interrupt delay. It is also
    /// the timer interrupt for the next value that gets too old. It never returns and keeps the node on the bus.
    pub async fn run(self) {
        let node = self.driver.node.clone();
        let mut seen = node.changes();
        let mut old_at = self.drop_old();
        loop {
            let changed = node.wait(|node| Some(node.changes()).filter(|now| *now != seen));
            seen = tokio::select! {
                changes = changed => changes,
                () = self.until(old_at) => seen,
                () = self.timer.notified() => {
                    old_at = self.drop_old();
                    continue;
                }
            };
            node.interrupt().await;
            old_at = self.drop_old();
        }
    }

    fn drop_old(&self) -> Option<Instant> {
        self.step(|state, can| state.hold.drop_old(can))
    }

    async fn until(&self, at: Option<Instant>) {
        match at {
            Some(at) => self.clock().wait_until(at).await,
            None => std::future::pending().await,
        }
    }

    fn clock(&self) -> &Crystal {
        let crystal = self.driver.crystal.as_ref();
        crystal.expect("a driver with a crystal, for the age of a value")
    }

    /// What became of the slots' frames so far.
    pub fn slots(&self) -> SlotCounts {
        self.lock().hold.slots()
    }

    /// Takes the controller through its configuration mode ([Node::reset](crate::Node::reset)), at once: frames that
    /// wait in it are lost, those that are held aren't, nor is a stop.
    pub fn reset(&self) {
        self.reset_as(|id| id);
    }

    /// [Self::reset] for another node id: `id` gives a stop that waits its identifier from now on.
    pub fn reset_as(&self, id: impl FnMut(u32) -> u32) {
        self.step(|state, can| {
            can.0.node.reset();
            state.hold.reset();
            state.hold.readdress_stops(id);
            state.hold.on_change(can);
        });
    }

    /// Changes the state, and wakes those who wait for room when nothing is held any more.
    fn step<T>(
        &self,
        change: impl FnOnce(&mut State<A>, &mut Mailboxes<'_, STOP_BUFFER>) -> T,
    ) -> T {
        let mut state = self.lock();
        let was_free = state.hold.is_free();
        let can = &mut Mailboxes(&self.driver);
        let times_off = self.driver.node.bus_offs();
        if state.times_off != times_off {
            state.times_off = times_off;
            if state.drops_at_bus_off {
                state.hold.drop_waiting(can);
            }
        }
        let result = change(&mut state, can);
        let is_free = state.hold.is_free();
        drop(state);
        if is_free && !was_free {
            self.driver.node.wake();
        }
        result
    }

    fn lock(&self) -> MutexGuard<'_, State<A>> {
        self.state.lock().expect("a step of the hold panicked")
    }

    /// Queues a frame, `false` when it has to wait.
    fn queue(&self, frame: TxFrame<'_>) -> bool {
        let is_queued = self.step(|state, can| {
            let State { hold, numbers, .. } = state;
            let mut queue = |id| hold.try_send(can, TxFrame { id, ..frame });
            match numbers {
                Some(numbers) => numbers.number(frame.id, queue),
                None => queue(frame.id),
            }
        });
        if is_queued {
            self.set_timer();
        }
        is_queued
    }

    /// Lets [Self::run] ask when the next value is too old: queueing one is no change of the controller.
    fn set_timer(&self) {
        if A::USED {
            self.timer.notify_one();
        }
    }
}

/// The interrupt of a schedule.
impl<const STOP_BUFFER: bool, A: Age> CanHold for HoldDriver<STOP_BUFFER, A> {
    fn hold(&mut self) {
        self.step(|state, can| state.hold.hold(can));
    }

    fn drop_held(&mut self, is: impl FnMut(TxFrame<'_>) -> bool) {
        self.step(|state, can| state.hold.drop_held(can, is));
    }

    /// # Panics
    ///
    /// As [CanTx::send] does.
    fn send_slot(&mut self, frame: TxFrame<'_>) {
        self.step(|state, can| {
            let State { hold, numbers, .. } = state;
            let mut send = |id| {
                hold.send_slot(can, TxFrame { id, ..frame });
                true
            };
            match numbers {
                Some(numbers) => numbers.number(frame.id, send),
                None => send(frame.id),
            }
        });
    }

    fn close(&mut self) {
        self.step(|state, can| state.hold.close(can));
    }

    fn release(&mut self) {
        self.step(|state, can| state.hold.release(can));
        self.set_timer();
    }

    fn is_held(&mut self) -> bool {
        !self.lock().hold.is_free()
    }

    fn slots(&mut self, _bus: usize) -> SlotCounts {
        self.step(|state, can| state.hold.count_slots(can))
    }
}

/// The interrupt that sends a stop.
impl<const STOP_BUFFER: bool, A: Age> CanStop for HoldDriver<STOP_BUFFER, A> {
    fn send_stop(&mut self, frame: TxFrame<'_>) -> bool {
        self.step(|state, can| {
            let State { hold, numbers, .. } = state;
            hold.send_stop(can, frame, numbers.as_mut())
        })
    }

    fn stop(&mut self) -> StopState {
        self.step(|state, can| state.hold.stop(can))
    }

    fn drop_stop(&mut self) {
        self.step(|state, can| state.hold.drop_stop(can));
    }
}

impl<const STOP_BUFFER: bool, A: Age> CanTx for HoldDriver<STOP_BUFFER, A> {
    type Error = SendError;
    const IS_SCHEDULED: bool = true;
    const DROPS_OLD: bool = A::USED;

    /// Sends a frame with the 29-bit `id`, waiting for room and for the end of a hold. Cancel-safe.
    ///
    /// # Panics
    ///
    /// `id` is wider than 29 bits, or `data` is longer than the bus's form allows or not a DLC length.
    async fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), SendError> {
        CanTx::send_frame(self, id, data, mark, false).await
    }

    /// [Self::send]. A value that is too old before there is room is dropped.
    async fn send_frame(
        &mut self,
        id: u32,
        data: &[u8],
        mark: Option<u8>,
        is_value: bool,
    ) -> Result<(), SendError> {
        let frame = TxFrame { id, data, mark };
        self.next_is_value(is_value);
        loop {
            let old_at = self.lock().hold.old_at();
            let done = |_: &node::Node| {
                if self.queue(frame) || self.lock().hold.drop_if_old() {
                    return Some(true);
                }
                // a hold began or ended
                (self.lock().hold.old_at() != old_at).then_some(false)
            };
            let is_done = tokio::select! {
                is_done = self.driver.node.wait(done) => is_done,
                () = self.until(old_at) => self.lock().hold.drop_if_old(),
            };
            if is_done {
                return Ok(());
            }
        }
    }

    fn set_age(&mut self, age: Duration) {
        self.lock().hold.set_age(age);
    }

    fn stamps_tx(&self) -> bool {
        CanTx::stamps_tx(&self.driver)
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        CanTx::take_tx_stamp(&mut self.driver)
    }
}

/// For a blocking server, as [Driver]'s: the simulated time stands still while it runs, so a node without room fails the
/// write at once.
impl<const STOP_BUFFER: bool, A: Age> BlockingCanTx for HoldDriver<STOP_BUFFER, A> {
    type Error = SendError;
    const IS_SCHEDULED: bool = true;
    const DROPS_OLD: bool = A::USED;

    /// Sends a frame with the 29-bit `id`, or fails with [SendError::Full]. During a hold it is kept.
    ///
    /// # Panics
    ///
    /// As [CanTx::send] does.
    fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), SendError> {
        BlockingCanTx::send_frame(self, id, data, mark, false)
    }

    /// Fine too for a value that is too old and finds no room: it is dropped.
    fn send_frame(
        &mut self,
        id: u32,
        data: &[u8],
        mark: Option<u8>,
        is_value: bool,
    ) -> Result<(), SendError> {
        self.next_is_value(is_value);
        if self.queue(TxFrame { id, data, mark }) || self.drop_if_old() {
            Ok(())
        } else {
            Err(SendError::Full)
        }
    }

    fn set_age(&mut self, age: Duration) {
        CanTx::set_age(self, age);
    }

    fn stamps_tx(&self) -> bool {
        CanTx::stamps_tx(self)
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        CanTx::take_tx_stamp(self)
    }
}

impl<const STOP_BUFFER: bool, A: Age> LimitWait for HoldDriver<STOP_BUFFER, A> {
    /// Nothing to limit: a node without room fails the write at once.
    fn limit_wait(&mut self, _until: Option<Instant>) {}

    fn now(&self) -> Option<Instant> {
        None
    }
}

impl<const STOP_BUFFER: bool, A: Age> CanQueue for HoldDriver<STOP_BUFFER, A> {
    /// # Panics
    ///
    /// As [CanTx::send] does.
    fn try_send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<bool, SendError> {
        Ok(self.queue(TxFrame { id, data, mark }))
    }

    /// The frames that are held wait too. A stop isn't counted.
    fn state(&mut self) -> CanQueueState {
        CanQueueState {
            waiting: self.step(|state, can| state.hold.waiting(can)),
            on_bus: self.driver.node.error_state() != ErrorState::BusOff,
            times_off: self.driver.node.bus_offs(),
        }
    }

    fn cancel_waiting(&mut self) {
        self.step(|state, can| state.hold.drop_waiting(can));
    }

    fn wake_on_change(&mut self, waker: &Waker) {
        self.driver.node.wake_on_change(waker);
    }

    fn next_is_value(&mut self, is_value: bool) {
        self.lock().hold.next_is_value(is_value);
    }

    fn drop_if_old(&mut self) -> bool {
        self.lock().hold.drop_if_old()
    }

    fn has_only_dropped(&mut self) -> bool {
        self.step(|state, can| state.hold.has_only_dropped(can))
    }

    const KEEPS_STOP: bool = true;

    fn delivered_stop(&mut self) -> Option<StopCount> {
        self.step(|state, can| state.hold.delivered_stop(can))
    }

    fn limit_stops(
        &mut self,
        delivered: Option<StopCount>,
        now: Instant,
        window: Duration,
    ) -> bool {
        self.step(|state, can| state.hold.limit_stops(can, delivered, now, window))
    }
}
