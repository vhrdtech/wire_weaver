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
    Arming, CanHold, CanStop, Hold, Outcome, Place, ReadFirst, SlotCounts, SlotNumbers, StopCount,
    StopState, TakeBack, Taken, TxFrame,
};
#[cfg(feature = "slot-servo")]
use ww_device::can::hold::{SLOT_MARKS, SLOT_STAMPS};
use ww_device::can::{BlockingCanTx, CanQueue, CanQueueState, CanTx, TxStamp};

use crate::node;
use crate::{Crystal, Driver, ErrorState, Frame, SendError};

/// The TX FIFO of the simulated controller, as deep as that of an STM32 FDCAN.
const DEPTH: usize = 3;
/// Frames a node can keep: its FIFO, a stop, a slot and a time sync.
const FRAMES: usize = DEPTH + 3;

/// [Driver] with [CanHold] and [CanStop]. Clones are handles of one node: one for the server's sink, one for the
/// interrupt of the schedule or of a stop. [Self::run] is the node's CAN interrupt and has to run beside them.
///
/// A step of [CanHold] happens when it is called. An interrupt that runs late waits for
/// [Node::interrupt](crate::Node::interrupt) first, as [Self::run] does. With [Self::in_pieces] it leaves the frames
/// that are to be moved to [CanHold::go_on].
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

type Holding<A> = Hold<FRAMES, 64, A>;
type Numbers<'a> = Option<&'a mut SlotNumbers>;

struct State<A: Age> {
    memory: Memory,
    /// The steps leave frames for [CanHold::go_on]
    in_pieces: bool,
    /// The node has hardware that starts the frame of a slot
    arms_slots: bool,
    hold: Holding<A>,
    /// `None` when the counts of level 6 come with the frames
    numbers: Option<SlotNumbers>,
    drops_at_bus_off: bool,
    /// Bus-offs seen so far
    times_off: u32,
    /// See [CanQueueState::unsent_at_off]
    unsent_at_off: Option<usize>,
    #[cfg(feature = "slot-servo")]
    stamps: Stamps,
}

/// The stamps that were taken from the controller.
#[cfg(feature = "slot-servo")]
#[derive(Default)]
struct Stamps {
    /// Of the last frames of slots, for the schedule, the oldest first
    slots: std::collections::VecDeque<TxStamp>,
    /// For the server, the oldest first
    others: std::collections::VecDeque<TxStamp>,
}

/// What the memory of the simulated controller has beside the frames that wait.
#[derive(Default)]
struct Memory {
    /// Frames that were taken back from the mailboxes and not read yet
    taken: [Option<Frame>; DEPTH],
    /// A frame that waits for its start
    prepared: Option<(Frame, Option<u8>)>,
    /// One that the hardware starts, and when
    armed: Option<(Frame, Option<u8>, Instant)>,
    /// The mailbox of one that the hardware started, until the hold was told of it
    started: Option<Place>,
}

impl Memory {
    /// The hardware starts nothing any more.
    fn stop_hardware(&mut self) {
        if let Some((frame, mark, _)) = self.armed.take() {
            self.prepared = Some((frame, mark));
        }
    }
}

/// The mailboxes of the simulated controller, for [Hold].
struct Mailboxes<'a, const STOP_BUFFER: bool> {
    driver: &'a Driver,
    memory: &'a mut Memory,
    arms_slots: bool,
}

impl<const STOP_BUFFER: bool> Mailboxes<'_, STOP_BUFFER> {
    /// Where the next frame goes, when one that was taken back is still to be read there.
    fn in_the_way(&self) -> Option<usize> {
        let next = self.driver.node.next_mailbox()?;
        self.memory.taken.get(next)?.as_ref().map(|_| next)
    }

    /// Whether the mailboxes take a frame: beside a stop in its buffer, one at a time. None while one that was taken
    /// back is to be read from the next mailbox, and none while the hardware is to start one.
    fn is_open(&self) -> bool {
        let node = &self.driver.node;
        node.error_state() != ErrorState::BusOff
            && self.memory.armed.is_none()
            && !(node.has_stop() && node.waiting() > 1)
            && self.in_the_way().is_none()
    }

    /// A frame got a mailbox: it may be that of the prepared one.
    fn queued<T>(&mut self, queued: Result<T, SendError>) -> Option<T> {
        let queued = has_room(queued);
        if queued.is_some() {
            self.memory.prepared = None;
        }
        queued
    }
}

impl<const STOP_BUFFER: bool> TakeBack for Mailboxes<'_, STOP_BUFFER> {
    const DEPTH: usize = DEPTH;
    const HAS_STOP_BUFFER: bool = STOP_BUFFER;

    fn waiting(&mut self) -> usize {
        self.driver.node.waiting()
    }

    fn queue(&mut self, frame: TxFrame<'_>) -> bool {
        if !self.is_open() {
            return false;
        }
        let data = self.driver.frame(frame.id, frame.data);
        let queued = match frame.mark {
            Some(mark) => self.driver.node.try_send_marked(data, mark),
            None => self.driver.node.try_send(data),
        };
        self.queued(queued).is_some()
    }

    fn queue_watched(&mut self, frame: TxFrame<'_>) -> Option<Place> {
        if !self.is_open() {
            return None;
        }
        let data = self.driver.frame(frame.id, frame.data);
        let queued = self.driver.node.try_send_watched(data, frame.mark);
        self.queued(queued).map(place)
    }

    fn queue_stop(&mut self, frame: TxFrame<'_>) -> Option<Place> {
        if !STOP_BUFFER {
            return self.queue_watched(frame);
        }
        let node = &self.driver.node;
        if node.error_state() == ErrorState::BusOff || node.waiting() > 1 {
            return None;
        }
        let data = self.driver.frame(frame.id, frame.data);
        has_room(node.try_send_stop(data, frame.mark)).map(place)
    }

    fn cancel_stop(&mut self) {
        self.driver.node.cancel_stop();
    }

    fn take_back(&mut self, mut taken: impl FnMut(Place, Taken)) {
        let is_stopped = self.memory.armed.is_none() && self.memory.started.is_none();
        assert!(is_stopped, "the hardware is stopped before a cancellation");
        for back in self.driver.node.take_back() {
            let before = self.memory.taken[back.place].replace(back.frame);
            assert!(before.is_none(), "a frame was neither read nor forgotten");
            let (id, mark) = (back.frame.id().raw(), back.mark);
            taken(place(back.place), Taken { id, mark });
        }
    }

    fn read(&mut self, place: Place, data: &mut [u8]) -> Option<usize> {
        let unread = self.memory.taken[usize::from(place.0)].take();
        let frame = unread.expect("a frame is read once");
        let from = frame.data();
        data[..from.len()].copy_from_slice(from);
        Some(from.len())
    }

    fn read_first(&mut self) -> ReadFirst {
        match self.in_the_way() {
            Some(at) => ReadFirst::At(place(at)),
            None => ReadFirst::Any,
        }
    }

    fn forget(&mut self, place: Place) {
        let unread = self.memory.taken[usize::from(place.0)].take();
        assert!(unread.is_some(), "a frame is forgotten once");
    }

    fn outcome(&mut self, place: Place) -> Option<Outcome> {
        let at = usize::from(place.0);
        let outcome = self.driver.node.outcome(at)?;
        // the buffer for the stop is not among them
        let taken = self.memory.taken.get_mut(at);
        Some(match outcome {
            node::Outcome::Sent => {
                if let Some(taken) = taken {
                    *taken = None;
                }
                Outcome::Sent
            }
            node::Outcome::NotSent => Outcome::NotSent,
        })
    }

    fn prepare(&mut self, frame: TxFrame<'_>) -> bool {
        let has_room = self.is_open() && self.driver.node.has_room();
        self.memory.prepared =
            has_room.then(|| (self.driver.frame(frame.id, frame.data), frame.mark));
        has_room
    }

    fn is_prepared(&self) -> bool {
        self.memory.prepared.is_some()
    }

    fn start(&mut self) -> Option<Place> {
        let (frame, mark) = self.memory.prepared.take()?;
        if !self.is_open() {
            return None;
        }
        has_room(self.driver.node.try_send_watched(frame, mark)).map(place)
    }

    fn arm(&mut self, at: Instant) -> Arming {
        if !self.arms_slots {
            return Arming::Never;
        }
        if !self.is_open() {
            return Arming::Later;
        }
        let Some((frame, mark)) = self.memory.prepared.take() else {
            return Arming::Never;
        };
        self.memory.armed = Some((frame, mark, at));
        Arming::Armed
    }

    fn armed_started(&mut self) -> Option<Place> {
        self.memory.started.take()
    }

    fn call_off(&mut self) -> Option<Place> {
        self.memory.stop_hardware();
        self.memory.started.take()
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
            memory: Memory::default(),
            in_pieces: state.in_pieces,
            arms_slots: state.arms_slots,
            hold,
            numbers: state.numbers.clone(),
            drops_at_bus_off: state.drops_at_bus_off,
            times_off: state.times_off,
            unsent_at_off: state.unsent_at_off,
            #[cfg(feature = "slot-servo")]
            stamps: Stamps::default(),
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
            memory: Memory::default(),
            in_pieces: false,
            arms_slots: false,
            hold: Hold::new(),
            numbers,
            drops_at_bus_off: config.cancel_at_bus_off,
            times_off: driver.node.bus_offs(),
            unsent_at_off: None,
            #[cfg(feature = "slot-servo")]
            stamps: Stamps::default(),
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
    /// The steps of [CanHold] and [CanStop] move no frame, as those of a driver whose critical sections are to be
    /// short: the caller has to do it with [CanHold::go_on] or [CanStop::move_one], one after the other. Without this,
    /// a step does everything itself. For all clones.
    #[must_use]
    pub fn in_pieces(self) -> Self {
        self.lock().in_pieces = true;
        self
    }

    /// The node has hardware that starts the frame of a slot ([CanHold::arm_slot]). [Self::start_armed] is that hardware.
    /// Without this, the interrupt of the schedule starts every frame. For all clones.
    #[must_use]
    pub fn with_slot_hardware(self) -> Self {
        self.lock().arms_slots = true;
        self
    }

    /// When the hardware is to start a frame, `None` while there is none.
    pub fn armed(&self) -> Option<Instant> {
        self.lock().memory.armed.map(|(_, _, at)| at)
    }

    /// The time of [CanHold::arm_slot] has come: the hardware requests the frame, whatever the driver does. Whether there
    /// was one. A node that is off the bus sends none, as its driver stops the hardware there.
    pub fn start_armed(&self) -> bool {
        let mut state = self.lock();
        let node = &self.driver.node;
        if node.error_state() == ErrorState::BusOff {
            state.memory.stop_hardware();
        }
        let Some((frame, mark, _)) = state.memory.armed.take() else {
            return false;
        };
        let started = has_room(node.try_send_watched(frame, mark)).map(place);
        assert!(started.is_some(), "no other frame took the mailbox");
        state.memory.started = started;
        true
    }

    /// The node's CAN interrupt: it looks at every change of the controller, late by the node's interrupt delay. It is also
    /// the timer interrupt for the next value that gets too old. It never returns and keeps the node on the bus.
    pub async fn run(self) {
        let node = self.driver.node.clone();
        let mut seen = node.changes();
        let mut old_at = self.look();
        loop {
            let changed = node.wait(|node| Some(node.changes()).filter(|now| *now != seen));
            seen = tokio::select! {
                changes = changed => changes,
                () = self.until(old_at) => seen,
                () = self.timer.notified() => {
                    old_at = self.look();
                    continue;
                }
            };
            node.interrupt().await;
            old_at = self.look();
        }
    }

    /// Does what can be done now, and says when the next value is too old.
    fn look(&self) -> Option<Instant> {
        self.finish();
        self.lock().hold.next_old()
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

    /// The state with the stamps of the controller in it, each with those it is for.
    #[cfg(feature = "slot-servo")]
    fn sorted(&self) -> MutexGuard<'_, State<A>> {
        let mut state = self.lock();
        let stamps = std::iter::from_fn(|| CanTx::take_tx_stamp(&mut self.driver.clone()));
        for stamp in stamps {
            match stamp.mark >= SLOT_MARKS {
                true => {
                    let slots = &mut state.stamps.slots;
                    if slots.len() == SLOT_STAMPS {
                        slots.pop_front();
                    }
                    slots.push_back(stamp);
                }
                false => state.stamps.others.push_back(stamp),
            }
        }
        state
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
        self.step(|hold, can, _| {
            while hold.save(can) {}
            assert!(
                can.memory.armed.is_none(),
                "no frame is started from here on"
            );
            can.driver.node.reset();
            *can.memory = Memory::default();
            hold.reset();
            hold.readdress_stops(id);
        });
    }

    /// Changes the state, and moves every frame that can be moved before and after that.
    fn step<T>(
        &self,
        change: impl FnOnce(&mut Holding<A>, &mut Mailboxes<'_, STOP_BUFFER>, Numbers<'_>) -> T,
    ) -> T {
        self.finish();
        let result = self.piece(change);
        self.finish();
        result
    }

    /// A step of [CanHold] or [CanStop], which leaves the frames with [Self::in_pieces].
    fn step_of_hold<T>(
        &self,
        change: impl FnOnce(&mut Holding<A>, &mut Mailboxes<'_, STOP_BUFFER>, Numbers<'_>) -> T,
    ) -> T {
        if self.lock().in_pieces {
            self.piece(change)
        } else {
            self.step(change)
        }
    }

    /// Moves every frame that can be moved, each with the lock taken for itself.
    fn finish(&self) {
        while self.piece(|hold, can, _| hold.go_on(can)) {}
    }

    /// One critical section of a driver: changes the state, and wakes those who wait for room when nothing is held any
    /// more.
    fn piece<T>(
        &self,
        change: impl FnOnce(&mut Holding<A>, &mut Mailboxes<'_, STOP_BUFFER>, Numbers<'_>) -> T,
    ) -> T {
        let mut state = self.lock();
        let State {
            memory,
            arms_slots,
            hold,
            numbers,
            drops_at_bus_off,
            times_off,
            unsent_at_off,
            ..
        } = &mut *state;
        let was_free = hold.is_free();
        if self.driver.node.error_state() == ErrorState::BusOff {
            memory.stop_hardware();
        }
        let can = &mut Mailboxes {
            driver: &self.driver,
            memory,
            arms_slots: *arms_slots,
        };
        let now_off = self.driver.node.bus_offs();
        if *times_off != now_off {
            let is_next = now_off == times_off.wrapping_add(1);
            *times_off = now_off;
            *unsent_at_off = None;
            if *drops_at_bus_off {
                // the controller dropped its own at once, and those that are held are still here
                let in_controller = self.driver.node.unsent_at_off().filter(|_| is_next);
                *unsent_at_off = in_controller.map(|unsent| unsent + hold.waiting(can));
                hold.drop_waiting(can);
            }
        }
        let result = change(hold, can, numbers.as_mut());
        let is_free = hold.is_free();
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
        let is_queued = self.step(|hold, can, numbers| {
            let mut queue = |id| hold.try_send(can, TxFrame { id, ..frame });
            match numbers {
                Some(numbers) => numbers.number(frame.id, queue),
                None => queue(frame.id),
            }
        });
        if is_queued {
            // the count was without this frame
            self.lock().unsent_at_off = None;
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

/// Sends the frame of a slot that wasn't prepared.
fn send_slot<A: Age>(
    hold: &mut Holding<A>,
    can: &mut impl TakeBack,
    numbers: Numbers<'_>,
    frame: TxFrame<'_>,
) {
    let mut send = |id| {
        hold.send_slot(can, TxFrame { id, ..frame });
        true
    };
    match numbers {
        Some(numbers) => numbers.number(frame.id, send),
        None => send(frame.id),
    };
}

/// The interrupt of a schedule.
impl<const STOP_BUFFER: bool, A: Age> CanHold for HoldDriver<STOP_BUFFER, A> {
    #[cfg(feature = "slot-servo")]
    const STAMPS_SLOTS: bool = true;
    /// It says [Arming::Never] in each call without [HoldDriver::with_slot_hardware].
    const ARMS_SLOTS: bool = true;

    #[cfg(feature = "slot-servo")]
    fn take_slot_start(&mut self, _bus: usize) -> Option<TxStamp> {
        self.sorted().stamps.slots.pop_front()
    }

    fn slot_waits(&mut self) -> bool {
        self.lock().hold.slot_waits()
    }

    fn clear_way(&mut self) -> bool {
        self.piece(|hold, can, _| hold.clear_way(can))
    }

    fn go_on(&mut self) -> bool {
        let is_moved = self.piece(|hold, can, _| hold.go_on(can));
        if !is_moved {
            // values may be back in the controller
            self.set_timer();
        }
        is_moved
    }

    fn hold(&mut self) {
        self.step_of_hold(|hold, can, _| hold.hold(can));
    }

    fn drop_held(&mut self, is: impl FnMut(TxFrame<'_>) -> bool) -> bool {
        self.step_of_hold(|hold, can, _| hold.drop_held(can, is))
    }

    /// # Panics
    ///
    /// As [CanTx::send] does.
    fn prepare_slot(&mut self, frame: TxFrame<'_>) {
        self.step_of_hold(|hold, can, numbers| {
            let mut prepare = |id| hold.prepare_slot(can, TxFrame { id, ..frame });
            match numbers {
                Some(numbers) => numbers.number(frame.id, prepare),
                None => prepare(frame.id),
            }
        });
    }

    fn arm_slot(&mut self, at: Instant) -> Arming {
        self.piece(|hold, can, _| hold.arm_slot(can, at))
    }

    fn is_slot_started(&mut self) -> bool {
        self.piece(|hold, can, _| hold.is_slot_started(can))
    }

    /// Nothing is moved before or after it, as in a driver's interrupt.
    fn request_slot(&mut self) -> bool {
        self.piece(|hold, can, _| hold.request_slot(can))
    }

    /// # Panics
    ///
    /// As [CanTx::send] does.
    fn start_slot(&mut self, frame: TxFrame<'_>) {
        self.step_of_hold(|hold, can, numbers| {
            if !hold.start_slot(can) {
                send_slot(hold, can, numbers, frame);
            }
        });
    }

    /// # Panics
    ///
    /// As [CanTx::send] does.
    fn send_slot(&mut self, frame: TxFrame<'_>) {
        self.step_of_hold(|hold, can, numbers| send_slot(hold, can, numbers, frame));
    }

    fn close(&mut self) {
        self.step_of_hold(|hold, can, _| hold.close(can));
    }

    fn release(&mut self) {
        self.step_of_hold(|hold, can, _| hold.release(can));
        self.set_timer();
    }

    fn is_held(&mut self) -> bool {
        !self.lock().hold.is_free()
    }

    fn slots(&mut self, _bus: usize) -> SlotCounts {
        self.step_of_hold(|hold, can, _| hold.count_slots(can))
    }
}

/// The interrupt that sends a stop.
impl<const STOP_BUFFER: bool, A: Age> CanStop for HoldDriver<STOP_BUFFER, A> {
    fn send_stop(&mut self, frame: TxFrame<'_>) -> bool {
        self.step_of_hold(|hold, can, numbers| hold.send_stop(can, frame, numbers))
    }

    fn move_one(&mut self) -> bool {
        CanHold::go_on(self)
    }

    fn stop(&mut self) -> StopState {
        self.step(|hold, can, _| hold.stop(can))
    }

    fn drop_stop(&mut self) {
        self.step_of_hold(|hold, can, _| hold.drop_stop(can));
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

    #[cfg(feature = "slot-servo")]
    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        self.sorted().stamps.others.pop_front()
    }

    #[cfg(not(feature = "slot-servo"))]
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
        // the step looks for a bus-off
        let waiting = self.step(|hold, can, _| hold.waiting(can));
        CanQueueState {
            waiting,
            on_bus: self.driver.node.error_state() != ErrorState::BusOff,
            is_error_passive: Some(self.driver.node.error_state() != ErrorState::Active),
            times_off: self.driver.node.bus_offs(),
            unsent_at_off: self.lock().unsent_at_off,
        }
    }

    fn cancel_waiting(&mut self) {
        self.step(|hold, can, _| hold.drop_waiting(can));
    }

    fn cancel_all_but(&mut self, newest: usize) -> bool {
        self.step(|hold, can, _| hold.drop_all_but(can, newest));
        true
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
        self.step(|hold, can, _| hold.has_only_dropped(can))
    }

    const KEEPS_STOP: bool = true;

    fn delivered_stop(&mut self) -> Option<StopCount> {
        self.step(|hold, can, _| hold.delivered_stop(can))
    }

    fn limit_stops(
        &mut self,
        delivered: Option<StopCount>,
        now: Instant,
        window: Duration,
    ) -> bool {
        self.step(|hold, can, _| hold.limit_stops(can, delivered, now, window))
    }
}
