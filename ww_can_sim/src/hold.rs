//! [HoldDriver]: a simulated node whose waiting frames an interrupt can hold back, for a schedule on the bus, and take
//! back for a stop.

use std::sync::{Arc, Mutex, MutexGuard};
use std::task::Waker;

use ww_device::can::hold::{
    CanHold, CanStop, Hold, Outcome, Place, SlotCounts, SlotNumbers, StopState, TakeBack, TxFrame,
};
use ww_device::can::{CanQueue, CanQueueState, CanTx, TxStamp};

use crate::node;
use crate::{Driver, ErrorState, SendError};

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
/// With `STOP_BUFFER` the node has a buffer for the stop, see [Self::with_stop_buffer].
#[derive(Clone)]
pub struct HoldDriver<const STOP_BUFFER: bool = false> {
    driver: Driver,
    state: Arc<Mutex<State>>,
}

struct State {
    hold: Hold<FRAMES, 64>,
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

impl<const STOP_BUFFER: bool> HoldDriver<STOP_BUFFER> {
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
        }
    }

    /// The node's CAN interrupt: it looks at every change of the controller, late by the node's interrupt delay. It never
    /// returns and keeps the node on the bus.
    pub async fn run(self) {
        let node = self.driver.node.clone();
        let mut seen = node.changes();
        self.on_change();
        loop {
            seen = node
                .wait(|node| Some(node.changes()).filter(|changes| *changes != seen))
                .await;
            node.interrupt().await;
            self.on_change();
        }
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

    fn on_change(&self) {
        self.step(|state, can| state.hold.on_change(can));
    }

    /// Changes the state, and wakes those who wait for room when nothing is held any more.
    fn step<T>(&self, change: impl FnOnce(&mut State, &mut Mailboxes<'_, STOP_BUFFER>) -> T) -> T {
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

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("a step of the hold panicked")
    }

    /// Queues a frame, `false` when it has to wait.
    fn queue(&self, frame: TxFrame<'_>) -> bool {
        self.step(|state, can| {
            let State { hold, numbers, .. } = state;
            let mut queue = |id| hold.try_send(can, TxFrame { id, ..frame });
            match numbers {
                Some(numbers) => numbers.number(frame.id, queue),
                None => queue(frame.id),
            }
        })
    }
}

/// The interrupt of a schedule.
impl<const STOP_BUFFER: bool> CanHold for HoldDriver<STOP_BUFFER> {
    fn hold(&mut self) {
        self.step(|state, can| state.hold.hold(can));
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
    }

    fn is_held(&mut self) -> bool {
        !self.lock().hold.is_free()
    }
}

/// The interrupt that sends a stop.
impl<const STOP_BUFFER: bool> CanStop for HoldDriver<STOP_BUFFER> {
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

impl<const STOP_BUFFER: bool> CanTx for HoldDriver<STOP_BUFFER> {
    type Error = SendError;
    const IS_SCHEDULED: bool = true;

    /// Sends a frame with the 29-bit `id`, waiting for room and for the end of a hold. Cancel-safe.
    ///
    /// # Panics
    ///
    /// `id` is wider than 29 bits, or `data` is longer than the bus's form allows or not a DLC length.
    async fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), SendError> {
        let frame = TxFrame { id, data, mark };
        let sent = |_: &node::Node| self.queue(frame).then_some(());
        self.driver.node.wait(sent).await;
        Ok(())
    }

    fn stamps_tx(&self) -> bool {
        CanTx::stamps_tx(&self.driver)
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        CanTx::take_tx_stamp(&mut self.driver)
    }
}

impl<const STOP_BUFFER: bool> CanQueue for HoldDriver<STOP_BUFFER> {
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
}
