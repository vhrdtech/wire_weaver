//! The steps of a hold on a controller that behaves as the manuals say, in each way they leave open.

extern crate std;

mod armed;
mod partly_read;

use core::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::Wake;
use std::vec::Vec;

use ww_device::Clock;

use super::*;
use ww_device::can::hold::TakeBack;

use super::places::Pending;

const FRAMES: usize = 6;
const LEN: usize = 8;

/// The TX FIFO of the STM32G0.
const ROOM: usize = 3;

/// Why the controller refuses frames.
const REFUSED: Error = Error::Driver(canzone::Error::WrongDataSize);

/// What an element holds, and how its request ended.
#[derive(Debug)]
struct Element {
    /// Of the FIFO, `None` in the buffer for the stop
    at: Option<usize>,
    id: u32,
    data: Vec<u8>,
    outcome: Cell<Option<Outcome>>,
    is_cancelled: Cell<bool>,
    /// How often its registers were read.
    reads: Cell<u32>,
    /// After its start at a slot
    is_seen: Cell<bool>,
    /// A later frame may be in its place.
    is_overwritten: Cell<bool>,
}

type Written = Rc<Element>;

impl Request for Written {
    type Prepared = Written;
    type Armed = Written;
    type Element = Option<usize>;

    fn element(&self) -> Option<usize> {
        self.at
    }

    fn look(&self) {
        self.is_seen.set(self.outcome.get().is_none());
    }
}

/// What the manuals leave open.
#[derive(Copy, Clone, Debug)]
struct Answers {
    /// A cancellation ends while the controller is off the bus, not only after that.
    ends_off_bus: bool,
}

const ANSWERS: [Answers; 2] = [
    Answers { ends_off_bus: true },
    Answers {
        ends_off_bus: false,
    },
];

/// An M_CAN with a TX FIFO, and with a buffer for the stop beside it if `has_stop_buffer`.
struct Fake {
    answers: Answers,
    has_stop_buffer: bool,
    is_off: bool,
    /// The FIFO doesn't tell that it is empty.
    is_level_late: bool,
    /// The controller can't send the frames that come.
    refuses: bool,
    fifo: Vec<Written>,
    /// The element of the next frame. A request moves it on, and a cancellation doesn't.
    put: usize,
    stop: Option<Written>,
    on_wire: Option<Written>,
    sent: Vec<u32>,
    /// In the element at the put index, not requested.
    prepared: Option<Written>,
    /// Requests the prepared frame of a slot
    hardware: armed::Hardware,
    /// Frames that left the FIFO, whose elements may still be read.
    ended: Vec<Written>,
    /// Copies of a frame, in or out.
    copies: Cell<u32>,
    /// Waits for the FIFO to tell that it is empty.
    levels: Cell<u32>,
    has_changed: bool,
    /// For each time that frames were taken back, whether they were dropped.
    taken_back: Vec<bool>,
    /// Frames were cancelled, and the FIFO wasn't seen empty since.
    may_have_holes: Cell<bool>,
    /// A change wasn't taken yet at the last look.
    is_change_open: Cell<bool>,
}

impl Fake {
    fn new(answers: Answers, has_stop_buffer: bool) -> Self {
        Fake {
            answers,
            has_stop_buffer,
            is_off: false,
            is_level_late: false,
            refuses: false,
            fifo: Vec::new(),
            put: 0,
            stop: None,
            on_wire: None,
            sent: Vec::new(),
            prepared: None,
            hardware: armed::Hardware::default(),
            ended: Vec::new(),
            copies: Cell::new(0),
            levels: Cell::new(0),
            has_changed: false,
            taken_back: Vec::new(),
            may_have_holes: Cell::new(false),
            is_change_open: Cell::new(false),
        }
    }

    fn element(at: Option<usize>, frame: TxFrame<'_>) -> Written {
        Rc::new(Element {
            at,
            id: frame.id,
            data: frame.data.to_vec(),
            outcome: Cell::new(None),
            is_cancelled: Cell::new(false),
            reads: Cell::new(0),
            is_seen: Cell::new(false),
            is_overwritten: Cell::new(false),
        })
    }

    fn finish(&mut self, element: &Written, outcome: Outcome) {
        element.outcome.set(Some(outcome));
        self.fifo.retain(|other| !Rc::ptr_eq(other, element));
        self.ended.push(element.clone());
        self.stop.take_if(|other| Rc::ptr_eq(other, element));
        self.has_changed = true;
    }

    /// Every request that hasn't ended.
    fn requests(&self) -> impl Iterator<Item = &Written> {
        let queued = self.stop.iter().chain(&self.fifo);
        queued.chain(self.hardware.unknown())
    }

    /// Writes the element at the put index, over whatever was there.
    fn write(&mut self, frame: TxFrame<'_>) -> Option<Written> {
        self.hardware.assert_unarmed();
        assert!(!self.may_have_holes.get(), "the FIFO may have holes");
        assert!(!self.is_off, "a frame for a controller off the bus");
        let room = if self.has_stop_buffer { 1 } else { ROOM };
        if self.fifo.len() >= room {
            return None;
        }
        let at = Some(self.put);
        assert!(
            self.fifo.iter().all(|other| other.at != at),
            "the element is free"
        );
        for old in self.ended.extract_if(.., |old| old.at == at) {
            old.is_overwritten.set(true);
        }
        self.copies.set(self.copies.get() + 1);
        self.prepared = None;
        Some(Fake::element(at, frame))
    }

    /// The request of the element at the put index.
    fn request(&mut self, element: &Written) {
        assert_eq!(element.at, Some(self.put), "the FIFO goes in order");
        self.put = (self.put + 1) % ROOM;
        self.fifo.push(element.clone());
    }

    /// The next frame goes on the wire: that in the buffer first, as a stop has the lowest identifier.
    fn start(&mut self) -> bool {
        assert!(self.on_wire.is_none(), "one attempt at a time");
        if self.is_off {
            return false;
        }
        let next = self.requests().find(|e| !e.is_cancelled.get()).cloned();
        self.on_wire = next;
        self.on_wire.is_some()
    }

    /// The attempt ends.
    fn end(&mut self, is_acknowledged: bool) {
        let element = self.on_wire.take().expect("a frame is on the wire");
        if is_acknowledged {
            self.sent.push(element.id);
            self.finish(&element, Outcome::Sent);
        } else if element.is_cancelled.get() {
            self.finish(&element, Outcome::NotSent);
        }
    }

    /// The frames that may still go out.
    fn pending_ids(&self) -> Vec<u32> {
        let waiting = self.requests();
        let open = waiting.filter(|e| !e.is_cancelled.get());
        open.map(|e| e.id).collect()
    }

    fn cancelled(&self) -> Vec<Written> {
        let waiting = self.stop.iter().chain(&self.fifo);
        waiting.filter(|e| e.is_cancelled.get()).cloned().collect()
    }

    fn set_off(&mut self) {
        self.on_wire = None;
        self.is_off = true;
        self.has_changed = true;
        if self.answers.ends_off_bus {
            for element in self.cancelled() {
                self.finish(&element, Outcome::NotSent);
            }
        }
    }

    fn set_on(&mut self) {
        self.is_off = false;
        self.has_changed = true;
        for element in self.cancelled() {
            self.finish(&element, Outcome::NotSent);
        }
    }

    /// The configuration mode clears the queue.
    fn reset(&mut self) {
        self.hardware.assert_unarmed();
        self.on_wire = None;
        let waiting: Vec<_> = self.stop.iter().chain(&self.fifo).cloned().collect();
        for element in waiting {
            self.finish(&element, Outcome::NotSent);
        }
        self.is_level_late = false;
        self.may_have_holes.set(false);
    }
}

impl Pending<Written> for Vec<Written> {
    fn count(&self) -> usize {
        self.len()
    }

    fn contains(&self, request: &Written) -> bool {
        self.iter().any(|other| Rc::ptr_eq(other, request))
    }
}

impl Controller for &mut Fake {
    type Request = Written;
    type Pending<'p>
        = Vec<Written>
    where
        Self: 'p;

    fn is_on_bus(&self) -> bool {
        self.hardware.access();
        self.is_change_open.set(self.has_changed);
        !self.is_off
    }

    fn is_error_passive(&self) -> bool {
        false
    }

    fn is_fifo_empty(&self) -> bool {
        self.levels.set(self.levels.get() + 1);
        let is_empty = self.fifo.is_empty() && !self.is_level_late;
        if is_empty {
            self.may_have_holes.set(false);
        }
        is_empty
    }

    fn next_element(&self) -> Option<Option<usize>> {
        self.hardware.assert_unarmed();
        if self.may_have_holes.get() {
            assert!(self.fifo.is_empty(), "a look at a pending frame takes long");
        }
        // not right yet
        let late = usize::from(self.may_have_holes.get() && self.is_level_late);
        (self.fifo.len() < ROOM).then_some(Some((self.put + late) % ROOM))
    }

    fn transmit(&mut self, frame: TxFrame<'_>) -> Queued<Written> {
        if self.refuses {
            return Queued::Refused(REFUSED);
        }
        let Some(element) = self.write(frame) else {
            return Queued::Full;
        };
        assert!(
            self.stop.is_none() || self.fifo.is_empty(),
            "ES0491 2.22.2: one FIFO element beside the buffer"
        );
        self.request(&element);
        Queued::Yes(element)
    }

    fn prepare(&mut self, frame: TxFrame<'_>) -> Option<Written> {
        if self.refuses {
            return None;
        }
        self.prepared = self.write(frame);
        self.prepared.clone()
    }

    fn start(&mut self, prepared: Written) -> Option<Written> {
        self.hardware.assert_unarmed();
        let element = (self.prepared).take_if(|other| Rc::ptr_eq(other, &prepared))?;
        self.request(&element);
        Some(element)
    }

    fn arm(&mut self, prepared: Written, at: Instant) -> Result<Written, Option<Written>> {
        let Some(element) = (self.prepared).take_if(|other| Rc::ptr_eq(other, &prepared)) else {
            return Err(None);
        };
        if self.hardware.arm(&element, at) {
            return Ok(element);
        }
        self.prepared = Some(element.clone());
        Err(Some(element))
    }

    fn has_requested(&self) -> bool {
        self.hardware.access();
        self.hardware.has_requested()
    }

    fn stop_hardware(&mut self) -> bool {
        self.hardware.access();
        self.hardware.stop()
    }

    fn requested(&mut self, armed: Written) -> Option<Written> {
        self.hardware.take(&armed, true);
        self.request(&armed);
        self.fifo.retain(|other| other.outcome.get().is_none());
        Some(armed)
    }

    fn release(&mut self, armed: Written) -> Option<Written> {
        self.hardware.take(&armed, false);
        self.prepared = Some(armed.clone());
        Some(armed)
    }

    fn transmit_stop(&mut self, frame: TxFrame<'_>) -> Queued<Written> {
        assert!(self.has_stop_buffer, "a buffer for the stop");
        assert!(self.stop.is_none(), "the buffer is free");
        assert!(
            self.fifo.len() <= 1,
            "ES0491 2.22.2: one FIFO element beside the buffer"
        );
        if self.refuses {
            return Queued::Refused(REFUSED);
        }
        let element = Fake::element(None, frame);
        self.stop = Some(element.clone());
        Queued::Yes(element)
    }

    fn pending(&self) -> Vec<Written> {
        self.hardware.access();
        self.requests().cloned().collect()
    }

    fn cancel_pending(&mut self) {
        let waiting: Vec<_> = self.stop.iter().chain(&self.fifo).cloned().collect();
        self.cancel(waiting.iter());
    }

    fn cancel<'r>(&mut self, requests: impl Iterator<Item = &'r Written>) {
        for request in requests {
            if request.outcome.get().is_some() {
                continue;
            }
            request.is_cancelled.set(true);
            if !self.stop.iter().any(|stop| Rc::ptr_eq(stop, request)) {
                self.may_have_holes.set(true);
            }
            let is_on_wire = (self.on_wire.iter()).any(|other| Rc::ptr_eq(other, request));
            if !is_on_wire && (!self.is_off || self.answers.ends_off_bus) {
                self.finish(request, Outcome::NotSent);
            }
        }
    }

    fn taken_back(&mut self, is_dropped: bool) {
        self.taken_back.push(is_dropped);
    }

    fn read(&self, request: &Written, data: &mut [u8]) -> Option<usize> {
        assert!(
            !request.is_overwritten.get(),
            "a later frame took its place"
        );
        self.copies.set(self.copies.get() + 1);
        let len = request.data.len();
        data.get_mut(..len)?.copy_from_slice(&request.data);
        Some(len)
    }

    fn take_changed(&mut self) -> bool {
        core::mem::take(&mut self.has_changed)
    }

    fn outcome(request: &Written) -> Option<Outcome> {
        request.reads.set(request.reads.get() + 1);
        request.outcome.get()
    }
}

/// A clock that the test sets.
#[derive(Clone, Default)]
struct TestClock(Rc<Cell<u64>>);

impl Clock for TestClock {
    fn now(&self) -> Instant {
        Instant::from_micros(self.0.get())
    }

    async fn wait_until(&self, _at: Instant) {
        unreachable!("a hold only reads the clock")
    }
}

/// A controller with its hold.
struct Node<A: Age = NoAge, const STOP_BUFFER: bool = false> {
    held: Held<Written, FRAMES, LEN, A, STOP_BUFFER>,
    can: Fake,
}

impl<A: Age, const STOP_BUFFER: bool> Node<A, STOP_BUFFER> {
    fn new(answers: Answers, hold: Hold<FRAMES, LEN, A>) -> Self {
        Node {
            held: Held::new(hold),
            can: Fake::new(answers, STOP_BUFFER),
        }
    }

    fn offer(&mut self, id: u32) -> Result<bool, Error> {
        // the data tells which frame it was
        let data = id.to_le_bytes();
        let frame = frame(id, &data);
        self.go_on();
        loop {
            // `None` after a look at the frames that ended, or with old values
            let (tried, _) = self.held.try_send(Some(&mut self.can), frame);
            if let Some(is_queued) = tried? {
                return Ok(is_queued);
            }
            if !self.held.tries_again(Some(&mut self.can)).0 {
                return Ok(false);
            }
        }
    }

    fn try_send(&mut self, id: u32) -> bool {
        self.offer(id).expect("the controller can send it")
    }

    fn change<T>(
        &mut self,
        change: impl FnOnce(
            &mut Hold<FRAMES, LEN, A>,
            &mut Fifo<'_, &mut Fake, FRAMES, STOP_BUFFER>,
        ) -> T,
    ) -> T {
        let can = Some(&mut self.can);
        self.held.step(can, |hold, _, fifo| change(hold, fifo)).0
    }

    /// One move, as one critical section has it.
    fn move_one(&mut self) -> bool {
        let (copies, levels) = (self.can.copies.get(), self.can.levels.get());
        let (is_moved, _) = self.held.go_on(Some(&mut self.can));
        let copies = self.can.copies.get() - copies;
        assert!(copies <= 1, "one frame in a section");
        let waits = self.can.levels.get() - levels;
        assert!(copies + waits <= 1, "no wait in the section of a copy");
        is_moved
    }

    fn go_on(&mut self) {
        let moves = (0..4 * FRAMES).take_while(|_| self.move_one()).count();
        assert!(moves < 4 * FRAMES, "it comes to an end");
    }

    fn hold(&mut self) {
        self.change(|hold, fifo| hold.hold(fifo));
        self.go_on();
    }

    fn release(&mut self) {
        self.change(|hold, fifo| hold.release(fifo));
        self.go_on();
    }

    fn prepare_slot(&mut self) {
        let id = id(6, 0);
        self.held
            .prepare_slot(Some(&mut self.can), frame(id, &id.to_le_bytes()));
        self.go_on();
    }

    /// Whether a frame was prepared.
    fn start_slot(&mut self) -> bool {
        self.held.start_slot(Some(&mut self.can)).0
    }

    fn send_slot(&mut self) {
        let id = id(6, 0);
        self.held
            .send_slot(Some(&mut self.can), frame(id, &id.to_le_bytes()));
        self.go_on();
    }

    fn send_stop(&mut self) -> bool {
        let id = id(7, 0);
        let data = id.to_le_bytes();
        let frame = frame(id, &data);
        let refused = self.held.places.refusals.stops();
        let (is_kept, _) = self.held.send_stop(Some(&mut self.can), frame);
        self.go_on();
        is_kept && self.held.places.refusals.stops() == refused
    }

    /// The interrupt of the controller.
    fn on_change(&mut self) {
        self.held.on_change(Some(&mut self.can));
        self.go_on();
    }

    /// The frame on the wire is acknowledged, and the interrupt comes.
    fn end(&mut self) {
        self.can.end(true);
        self.on_change();
    }

    fn send_all(&mut self) {
        while self.can.start() {
            self.end();
        }
    }

    fn state(&mut self) -> CanQueueState {
        self.held.state(Some(&mut self.can)).0
    }

    /// Through the configuration mode, as the driver does it.
    fn reset(&mut self) {
        self.held.stop_hardware(&mut self.can);
        self.held.on_change(None::<&mut Fake>);
        while self.held.save(&mut self.can).0 {}
        self.can.reset();
        self.held.forget(None::<&mut Fake>);
        self.on_change();
    }
}

const fn frame(id: u32, data: &[u8]) -> TxFrame<'_> {
    TxFrame {
        id,
        data,
        mark: None,
    }
}

const fn id(level: u32, count: u32) -> u32 {
    (7 - level) << 26 | count
}

/// Ordinary frames.
const A: u32 = id(2, 1);
const B: u32 = id(2, 2);
const C: u32 = id(2, 3);

fn node(answers: Answers) -> Node {
    Node::new(answers, Hold::new())
}

#[test]
fn frames_that_wait_come_back_after_the_slots() {
    for answers in ANSWERS {
        let mut node = node(answers);
        assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
        node.can.start();
        node.hold();
        node.send_slot();
        assert!(!node.can.sent.contains(&id(6, 0)), "A is on the wire");
        assert!(!node.try_send(id(2, 4)), "the bus belongs to the slots");
        node.end();
        node.send_all();
        assert_eq!(node.can.sent, [A, id(6, 0)], "no other frame in the block");
        node.release();
        node.send_all();
        assert_eq!(node.can.sent, [A, id(6, 0), B, C], "in their old order");
        assert_eq!(node.state().waiting, 0, "all were sent");
    }
}

#[test]
fn nothing_goes_into_a_fifo_that_is_not_empty_yet() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B].iter().all(|id| node.try_send(*id)), "room");
    node.can.start();
    node.hold();
    node.can.is_level_late = true;
    node.send_slot();
    node.end();
    assert!(node.can.fifo.is_empty(), "the level is late");
    node.can.is_level_late = false;
    node.on_change();
    node.send_all();
    node.release();
    node.send_all();
    assert_eq!(node.can.sent, [A, id(6, 0), B]);
}

#[test]
fn a_failed_attempt_is_sent_again_once() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B].iter().all(|id| node.try_send(*id)), "room");
    node.can.start();
    node.hold();
    node.can.end(false);
    node.on_change();
    node.release();
    node.send_all();
    assert_eq!(node.can.sent, [A, B]);
}

#[test]
fn a_fifo_that_stays_full_restarts_the_controller() {
    let start = embassy_time::Instant::from_millis(5);
    let mut node = node(ANSWERS[0]);
    assert!(node.try_send(A), "room");
    node.hold();
    node.can.is_level_late = true;
    node.release();
    let look = |node: &mut Node, at| {
        let (stuck, _) = node.held.stuck(Some(&mut node.can), at);
        node.go_on();
        stuck
    };
    let end = start + STUCK_MAX;
    assert_eq!(look(&mut node, start), Stuck::LookAt(end));
    assert_eq!(look(&mut node, start), Stuck::LookAt(end));
    assert_eq!(look(&mut node, end), Stuck::Restart);
    assert_eq!(node.held.restarts, 1);
    node.reset();
    node.send_all();
    assert_eq!(node.can.sent, [A], "it was kept");
}

#[test]
fn a_look_queues_what_waited_for_an_empty_fifo() {
    let start = embassy_time::Instant::from_millis(5);
    let mut node = node(ANSWERS[0]);
    assert!(node.try_send(A), "room");
    node.hold();
    node.can.is_level_late = true;
    node.release();
    node.held.stuck(Some(&mut node.can), start);
    node.can.is_level_late = false;
    let (stuck, _) = node.held.stuck(Some(&mut node.can), start + STUCK_MAX);
    assert_eq!(stuck, Stuck::No);
    node.go_on();
    assert_eq!(node.held.restarts, 0);
    node.send_all();
    assert_eq!(node.can.sent, [A]);
}

#[test]
fn a_hold_during_a_bus_off_loses_and_repeats_nothing() {
    for answers in ANSWERS {
        let mut node = node(answers);
        assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
        node.can.start();
        node.can.set_off();
        node.on_change();
        node.hold();
        node.release();
        assert_eq!(node.state().waiting, 3, "{answers:?}");
        assert!(!node.state().on_bus, "off the bus");
        node.can.set_on();
        node.on_change();
        node.send_all();
        assert_eq!(node.can.sent, [A, B, C], "{answers:?}");
        assert_eq!(node.state().times_off, 1);
    }
}

#[test]
fn a_stop_passes_the_frames_that_wait() {
    for answers in ANSWERS {
        let mut node = node(answers);
        assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
        node.can.start();
        assert!(node.send_stop(), "kept");
        node.end();
        node.send_all();
        assert_eq!(node.can.sent, [A, id(7, 0), B, C]);
        let stop = node.change(|hold, fifo| hold.stop(fifo));
        assert_eq!(stop, StopState::Idle, "acknowledged");
    }
}

#[test]
fn a_stop_with_a_buffer_leaves_the_frame_in_the_fifo() {
    let mut node = Node::<NoAge, true>::new(ANSWERS[0], Hold::new());
    assert!(node.try_send(A), "room");
    assert!(!node.try_send(B), "one at a time beside the buffer");
    assert!(node.send_stop(), "kept");
    assert_eq!(node.can.fifo.len(), 1, "A stays");
    assert!(node.can.stop.is_some(), "in its buffer");
    node.can.start();
    node.end();
    assert_eq!(node.can.sent, [id(7, 0)], "before A");
    node.send_all();
    assert!(node.try_send(B), "room again");
    node.send_all();
    assert_eq!(node.can.sent, [id(7, 0), A, B]);
}

#[test]
fn the_fifo_waits_for_the_stop_in_the_buffer() {
    let mut node = Node::<NoAge, true>::new(ANSWERS[0], Hold::new());
    assert!(node.try_send(A), "room");
    node.can.start();
    assert!(node.send_stop(), "kept");
    node.end();
    assert!(node.try_send(B), "the FIFO is empty");
    assert!(!node.try_send(C), "one FIFO frame beside the stop");
    node.send_all();
    assert_eq!(node.can.sent, [A, id(7, 0), B]);
}

#[test]
fn a_dropped_stop_leaves_its_buffer() {
    let mut node = Node::<NoAge, true>::new(ANSWERS[0], Hold::new());
    assert!(node.try_send(A), "room");
    assert!(node.send_stop(), "kept");
    node.change(|hold, fifo| hold.drop_stop(fifo));
    node.on_change();
    node.send_all();
    assert_eq!(node.can.sent, [A], "only the stop was dropped");
    assert!(node.send_stop(), "the buffer is free");
    node.send_all();
    assert_eq!(node.can.sent, [A, id(7, 1)]);
}

#[test]
fn one_of_several_buses_drops_all_but_the_stop_at_bus_off() {
    for answers in ANSWERS {
        let mut node = node(answers);
        node.held.numbers = None;
        node.held.drops_at_bus_off = true;
        assert!([A, B].iter().all(|id| node.try_send(*id)), "room");
        node.can.set_off();
        node.on_change();
        assert!(!node.try_send(C), "off the bus");
        assert!(node.send_stop(), "kept");
        node.can.set_on();
        node.on_change();
        node.send_all();
        assert_eq!(node.can.sent, [id(7, 0)], "{answers:?}");
        assert_eq!(node.state().waiting, 0, "{answers:?}");
    }
}

/// A goes out right before that, and the interrupt comes after both.
#[test]
fn the_frames_that_a_bus_off_drops_are_counted() {
    for answers in ANSWERS {
        let mut node = node(answers);
        node.held.numbers = None;
        node.held.drops_at_bus_off = true;
        assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
        assert_eq!(node.state().unsent_at_off, None);
        node.can.start();
        node.can.end(true);
        node.can.start();
        node.can.set_off();
        node.on_change();
        assert_eq!(node.state().unsent_at_off, Some(2), "{answers:?}");
        node.can.set_on();
        node.on_change();
        assert_eq!(node.state().unsent_at_off, Some(2), "{answers:?}");
        assert!(node.try_send(A), "room");
        assert_eq!(node.state().unsent_at_off, None, "without this frame");
    }
}

/// The oldest one is on the wire or not, and its attempt fails or not.
#[test]
fn the_newest_frames_stay_when_the_others_are_dropped() {
    for answers in ANSWERS {
        for attempt in [None, Some(false), Some(true)] {
            let mut node = node(answers);
            assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
            if attempt.is_some() {
                node.can.start();
            }
            node.change(|hold, fifo| hold.drop_all_but(fifo, 3));
            assert!(node.can.taken_back.is_empty(), "all of them stay");
            node.change(|hold, fifo| hold.drop_all_but(fifo, 1));
            node.go_on();
            let on_wire = usize::from(attempt.is_some());
            assert_eq!(node.state().waiting, 1 + on_wire, "{attempt:?}");
            // again, before the attempt ended
            node.change(|hold, fifo| hold.drop_all_but(fifo, 1));
            if let Some(is_acknowledged) = attempt {
                node.can.end(is_acknowledged);
            }
            node.on_change();
            assert_eq!(node.state().waiting, 1, "{attempt:?}");
            assert!(node.try_send(id(2, 4)), "room");
            node.send_all();
            let sent: &[u32] = match attempt {
                Some(true) => &[A, C, id(2, 4)],
                _ => &[C, id(2, 4)],
            };
            assert_eq!(node.can.sent, sent, "{answers:?} {attempt:?}");
            assert_eq!(node.state().waiting, 0);
        }
    }
}

#[test]
fn the_newest_held_frames_stay_beside_a_slot_and_a_stop() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
    node.hold();
    node.send_slot();
    assert!(node.send_stop(), "kept");
    node.change(|hold, fifo| hold.drop_all_but(fifo, 2));
    node.go_on();
    assert_eq!(node.state().waiting, 2);
    node.send_all();
    node.release();
    node.send_all();
    assert!(node.can.sent.contains(&id(7, 0)), "the stop went out");
    assert!(node.can.sent.contains(&id(6, 0)), "and the slot");
    let ordinary = node.can.sent.iter().filter(|id| **id >= A);
    assert_eq!(ordinary.copied().collect::<Vec<_>>(), [B, C]);
}

/// Which of the frames it was is not known any more, so it is taken for the newest one.
#[test]
fn a_frame_dropped_before_counts_among_the_newest() {
    for (newest, sent) in [(1, &[][..]), (2, &[C][..])] {
        let mut node = node(ANSWERS[0]);
        assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
        node.hold();
        while node.change(|hold, fifo| hold.drop_held(fifo, |frame| frame.id == B)) {}
        assert_eq!(node.state().waiting, 3, "it wasn't sent");
        node.change(|hold, fifo| hold.drop_all_but(fifo, newest));
        assert_eq!(node.state().waiting, newest);
        let is_empty = sent.is_empty();
        assert_eq!(
            node.change(|hold, fifo| hold.has_only_dropped(fifo)),
            is_empty
        );
        node.release();
        node.send_all();
        assert_eq!(node.can.sent, sent);
        assert_eq!(node.state().waiting, usize::from(is_empty));
    }
}

#[test]
fn the_configuration_mode_repeats_no_sent_frame_and_keeps_the_stop() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B].iter().all(|id| node.try_send(*id)), "room");
    node.can.start();
    assert!(node.send_stop(), "kept");
    // its interrupt comes too late
    node.can.end(true);
    node.reset();
    node.send_all();
    assert_eq!(node.can.sent, [A, id(7, 0), B]);
}

#[test]
fn slots_and_syncs_have_one_count() {
    let mut node = node(ANSWERS[0]);
    node.hold();
    node.send_slot();
    node.send_all();
    node.send_slot();
    node.send_all();
    node.release();
    assert!(node.try_send(id(6, 0)), "a sync");
    node.send_all();
    assert_eq!(node.can.sent, [id(6, 0), id(6, 1), id(6, 2)]);
    let slots = node.change(|hold, fifo| hold.count_slots(fifo));
    assert_eq!(slots.sent.get(), 2, "the sync is no slot");
    assert_eq!(slots.dropped.get(), 0);
}

#[test]
fn a_refused_frame_takes_no_room() {
    let mut node = node(ANSWERS[0]);
    node.can.refuses = true;
    for _ in 0..2 * FRAMES {
        assert_eq!(node.offer(A), Err(REFUSED));
    }
    assert_eq!(node.state().waiting, 0);
    assert_eq!(node.held.places.refusals.count(), 2 * FRAMES as u32);
    node.can.refuses = false;
    assert!(node.try_send(B), "room");
    node.send_all();
    assert_eq!(node.can.sent, [B]);
}

/// Who sent it is gone when the hold ends, so it is counted.
#[test]
fn a_held_frame_that_is_refused_is_counted() {
    let mut node = node(ANSWERS[0]);
    assert!(node.try_send(A), "room");
    node.hold();
    node.can.refuses = true;
    node.release();
    assert_eq!(node.held.places.refusals.count(), 1);
    assert_eq!(node.state().waiting, 0);
    node.can.refuses = false;
    assert!(node.try_send(B), "room");
    node.send_all();
    assert_eq!(node.can.sent, [B]);
}

fn refuses_a_stop<const STOP_BUFFER: bool>() {
    let mut node = Node::<NoAge, STOP_BUFFER>::new(ANSWERS[0], Hold::new());
    node.can.refuses = true;
    assert!(!node.send_stop(), "nobody will get it");
    assert_eq!(node.held.places.refusals.count(), 1);
    node.can.refuses = false;
    node.on_change();
    node.send_all();
    assert!(node.can.sent.is_empty(), "it isn't offered again");
    assert!(node.send_stop(), "the next one goes out");
    node.send_all();
    assert_eq!(node.can.sent.len(), 1);
}

#[test]
fn a_refused_stop_is_told() {
    refuses_a_stop::<false>();
    refuses_a_stop::<true>();
}

/// It waited for the end of the frame on the wire, so the call can't tell.
#[test]
fn a_stop_that_is_refused_later_is_offered_once() {
    let mut node = node(ANSWERS[0]);
    assert!(node.try_send(A), "room");
    assert!(node.can.start(), "a frame waits");
    assert!(node.send_stop(), "kept");
    node.can.refuses = true;
    node.end();
    node.on_change();
    assert_eq!(node.held.places.refusals.count(), 1);
    node.can.refuses = false;
    assert!(node.try_send(B), "the bus goes on");
    node.send_all();
    assert_eq!(node.can.sent, [A, B]);
}

#[test]
fn an_element_holds_the_longest_frame() {
    let fd = TxFormat::Fd {
        bit_rate_switching: true,
    };
    assert_element_len(8, TxFormat::Classic, 64);
    assert_element_len(12, fd, 12);
    assert_element_len(64, fd, 64);
}

#[test]
#[should_panic(expected = "shorter than the frames of the hold")]
fn a_short_element_is_refused_at_the_start() {
    let fd = TxFormat::Fd {
        bit_rate_switching: true,
    };
    assert_element_len(8, fd, 64);
}

#[test]
fn a_value_that_is_too_old_is_dropped() {
    let clock = TestClock::default();
    let max_age = MaxAge::new(clock.clone(), Duration::from_micros(100));
    let mut node = Node::<_, false>::new(ANSWERS[0], Hold::with_max_age(max_age));
    node.held.hold.next_is_value(true);
    assert!(node.try_send(A), "room");
    node.held.hold.next_is_value(false);
    assert!(node.try_send(B), "room");
    let (next, is_earlier) = node.held.next_old();
    assert_eq!(next, Some(Instant::from_micros(100)));
    assert!(is_earlier, "nobody looks yet");
    node.held.looks_at = next;
    assert!(!node.held.next_old().1, "the receive half knows");
    clock.0.set(100);
    node.go_on();
    assert_eq!(node.held.next_old().0, None, "no value is left");
    node.send_all();
    assert_eq!(node.can.sent, [B], "a request has no age");
    assert_eq!(node.held.hold.values_dropped().get(), 1);
}

/// Two values that are too old, and a request between them.
fn with_old_values() -> Node<MaxAge<TestClock>> {
    let clock = TestClock::default();
    let max_age = MaxAge::new(clock.clone(), Duration::from_micros(100));
    let mut node = Node::<_, false>::new(ANSWERS[0], Hold::with_max_age(max_age));
    for (frame, is_value) in [(A, true), (B, false), (C, true)] {
        node.held.hold.next_is_value(is_value);
        assert!(node.try_send(frame), "room");
    }
    node.held.hold.next_is_value(false);
    clock.0.set(100);
    node
}

fn dropped(node: &Node<MaxAge<TestClock>>) -> u32 {
    node.held.hold.values_dropped().get()
}

/// Taking the frames back and dropping the values takes too long for one of them.
#[test]
fn a_critical_section_drops_one_old_value() {
    let mut node = with_old_values();
    assert!(node.move_one(), "all are taken back");
    assert!(node.can.pending_ids().is_empty(), "none goes out");
    assert_eq!(dropped(&node), 0);
    assert!(node.move_one(), "their outcomes are read");
    for count in 1..=2 {
        assert_eq!(dropped(&node), count - 1);
        assert!(node.move_one(), "a value is left");
        assert_eq!(dropped(&node), count);
        assert_eq!(node.can.copies.get(), 3, "no copy beside it");
    }
    node.go_on();
    node.send_all();
    assert_eq!(node.can.sent, [B]);
}

/// Nothing is held then, and no other interrupt comes for the values that stay behind it.
#[test]
fn a_frame_that_ends_with_old_values_behind_it_asks_for_another_step() {
    let mut node = with_old_values();
    node.can.start();
    node.can.end(true);
    let (is_more, _) = node.held.on_interrupt(Some(&mut node.can));
    assert_eq!(is_more, Some(true));
    node.go_on();
    assert_eq!(dropped(&node), 1, "the other one was sent");
}

/// The frame that finds old values isn't copied in the section that takes them back.
#[test]
fn a_frame_waits_for_old_values_to_be_dropped() {
    let mut node = with_old_values();
    let last = id(2, 4);
    let data = last.to_le_bytes();
    let (tried, _) = (node.held).try_send(Some(&mut node.can), frame(last, &data));
    assert_eq!(tried, Ok(None));
    assert_eq!(node.can.pending_ids().len(), 3, "only a look");
    assert!(node.held.tries_again(Some(&mut node.can)).0);
    assert!(node.can.pending_ids().is_empty(), "taken back");
    assert!(node.try_send(last), "room after that");
    node.send_all();
    assert_eq!(node.can.sent, [B, last]);
    assert_eq!(dropped(&node), 2);
}

/// Else the task would try forever.
#[test]
fn a_stopped_controller_is_not_tried_again_for_old_values() {
    let mut node = with_old_values();
    let data = A.to_le_bytes();
    let (tried, _) = node.held.try_send(None::<&mut Fake>, frame(A, &data));
    assert_eq!(tried, Ok(None));
    assert!(!node.held.tries_again(None::<&mut Fake>).0);
}

/// Values that were too old when the hold began are dropped during it. Those that weren't wait for its end.
#[test]
fn a_hold_drops_the_values_that_were_too_old() {
    let mut node = with_old_values();
    node.change(|hold, fifo| hold.hold(fifo));
    assert_eq!(dropped(&node), 0, "not in the section of the hold");
    node.go_on();
    assert_eq!(dropped(&node), 2);
    node.release();
    node.send_all();
    assert_eq!(node.can.sent, [B]);
}

/// The section that keeps a stop is long enough without the frames that it passes.
#[test]
fn a_stop_takes_the_frames_back_in_the_next_step() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
    let stop = id(7, 0);
    let data = stop.to_le_bytes();
    let (is_kept, _) = (node.held).send_stop(Some(&mut node.can), frame(stop, &data));
    assert!(is_kept, "memory for it");
    assert_eq!(node.can.pending_ids().len(), 3);
    assert!(node.move_one(), "they are taken back");
    assert!(node.can.pending_ids().is_empty(), "none goes before it");
    node.go_on();
    node.send_all();
    assert_eq!(node.can.sent, [stop, A, B, C]);
}

/// The waits count only the frames that nobody sends any more.
#[test]
fn the_controller_learns_which_frames_come_back() {
    let mut node = node(ANSWERS[0]);
    assert!(node.try_send(A), "room");
    node.hold();
    node.release();
    assert_eq!(node.can.taken_back, [false]);
    #[expect(
        clippy::redundant_closure,
        reason = "the function alone fixes the lifetimes, and doesn't compile"
    )]
    node.change(|hold, fifo| drop_waiting(hold, fifo));
    assert_eq!(node.can.taken_back, [false, true]);
}

#[test]
fn a_late_level_is_counted_once_in_a_step() {
    let mut node = node(ANSWERS[0]);
    assert!(node.try_send(A), "room");
    node.hold();
    node.can.is_level_late = true;
    assert_eq!(node.held.places.late_levels(), 0);
    node.release();
    assert_eq!(node.held.places.late_levels(), 1);
    node.on_change();
    assert_eq!(node.held.places.late_levels(), 2);
    node.can.is_level_late = false;
    node.on_change();
    node.send_all();
    assert_eq!(node.can.sent, [A], "late, but not lost");
    assert_eq!(node.held.places.late_levels(), 2);
}

/// Whether something that gets true at `at` µs is waited for, and how long that took, with a clock of 1 µs per look.
fn waits_for(at: u64) -> (bool, u64) {
    let time = Cell::new(0);
    let now = || {
        time.set(time.get() + 1);
        embassy_time::Instant::from_micros(time.get())
    };
    let is_there = is_soon(LEVEL_WAIT_MAX, now, || time.get() >= at);
    (is_there, time.get())
}

#[test]
fn the_wait_for_the_level_is_a_time() {
    assert_eq!(waits_for(0), (true, 0), "no look at the clock");
    assert_eq!(waits_for(4), (true, 4));
    let (is_there, took) = waits_for(1000);
    assert!(!is_there, "given up");
    assert!((10..=14).contains(&took), "after {took} µs");
}

/// [McanCan::reconfigure] waits until the hold is empty.
#[test]
fn a_frame_dropped_for_the_slots_keeps_nobody_waiting() {
    let mut node = node(ANSWERS[0]);
    assert!(node.try_send(A), "room");
    assert!(!node.held.is_empty(Some(&mut node.can)).0, "it waits");
    node.hold();
    while node.change(|hold, fifo| hold.drop_held(fifo, |frame| frame.id == A)) {}
    node.release();
    assert_eq!(node.state().waiting, 1, "it wasn't sent");
    assert!(node.held.is_empty(Some(&mut node.can)).0, "nothing is left");
}

#[derive(Default)]
struct Woken(AtomicU32);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn the_end_of_a_hold_wakes_who_waits_for_room() {
    let woken = Arc::new(Woken::default());
    let mut node = node(ANSWERS[0]);
    node.hold();
    node.held.waker = Some(Waker::from(woken.clone()));
    assert!(!node.try_send(A), "held");
    assert_eq!(woken.0.load(Ordering::Relaxed), 0);
    node.release();
    assert_eq!(woken.0.load(Ordering::Relaxed), 1);
    assert!(node.held.waker.is_none(), "woken once");
    assert!(node.try_send(A), "room");
}

#[test]
fn only_lengths_of_a_frame_are_taken() {
    let fd = TxFormat::Fd {
        bit_rate_switching: true,
    };
    assert!(is_frame_len(TxFormat::Classic, 8));
    assert!(!is_frame_len(TxFormat::Classic, 12));
    assert!(is_frame_len(fd, 12));
    assert!(!is_frame_len(fd, 13));
    assert!(is_frame_len(fd, 64));
}

/// Each outcome takes 5 registers, which made up most of a critical section.
#[test]
fn a_frame_that_waits_costs_no_look_at_its_outcome() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
    node.can.start();
    let waiting = node.can.fifo.clone();
    for _ in 0..5 {
        assert_eq!(node.state().waiting, 3);
        node.on_change();
    }
    assert!(waiting.iter().all(|frame| frame.reads.get() == 0));
    node.end();
    assert_eq!(node.state().waiting, 2, "one was sent");
    let reads: Vec<_> = waiting.iter().map(|frame| frame.reads.get()).collect();
    assert_eq!(reads, [1, 0, 0], "only the one that ended, once");
}

/// Most steps come from the tasks and the slots while nothing has ended.
#[test]
fn only_a_frame_that_ended_has_an_outcome_to_ask_for() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B].iter().all(|id| node.try_send(*id)), "room");
    node.can.start();
    node.change(|_, fifo| assert!(!fifo.has_outcomes(), "both wait"));
    node.can.end(true);
    node.can.start();
    // the hold asks in the same step, so the change sees that all is told
    node.change(|_, fifo| assert!(!fifo.has_outcomes(), "A was told"));
    assert_eq!(node.state().waiting, 1);
    node.hold();
    node.change(|_, fifo| assert!(fifo.has_outcomes(), "B is cancelled on the wire"));
    node.can.end(false);
    node.go_on();
    node.release();
    node.send_all();
    assert_eq!(node.can.sent, [A, B], "neither was lost");
}

/// Each received frame raises the interrupt too.
#[test]
fn a_received_frame_costs_the_hold_nothing() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B].iter().all(|id| node.try_send(*id)), "room");
    node.can.start();
    node.on_change();
    let (seen, _) = node.held.on_interrupt(Some(&mut node.can));
    assert_eq!(seen, None, "nothing changed since");
    node.can.end(true);
    let (seen, _) = node.held.on_interrupt(Some(&mut node.can));
    assert_eq!(seen, Some(false), "A was sent, and nothing is held");
    assert_eq!(node.state().waiting, 1);
}

/// The interrupt of the schedule takes the frames back, and gives way to the tasks in between.
#[test]
fn the_controllers_interrupt_leaves_the_frames_of_a_hold() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
    node.can.copies.set(0);
    node.change(|hold, fifo| hold.hold(fifo));
    node.held.on_interrupt(Some(&mut node.can));
    while node.held.go_on_in_interrupt(Some(&mut node.can)).0 {}
    assert_eq!(node.can.copies.get(), 0, "they can wait");
    // a slot's frame that needs their room can't
    let slot = id(6, 0);
    let data = slot.to_le_bytes();
    (node.held).prepare_slot(Some(&mut node.can), frame(slot, &data));
    while node.held.go_on_in_interrupt(Some(&mut node.can)).0 {}
    assert_eq!(
        node.can.copies.get(),
        2,
        "the one in its place, and the slot's"
    );
    assert!(node.start_slot(), "it was prepared");
    node.send_all();
    node.release();
    node.send_all();
    assert_eq!(node.can.sent, [slot, A, B, C]);
}

/// The outcomes and the copy of a frame take too long for one of them.
#[test]
fn a_critical_section_reads_outcomes_or_queues_a_frame() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
    node.can.start();
    node.can.end(true);
    let last = id(2, 4);
    let data = last.to_le_bytes();
    let mut offer = || {
        let (tried, _) = (node.held).try_send(Some(&mut node.can), frame(last, &data));
        tried.expect("the controller can send it")
    };
    assert_eq!(offer(), None, "only a look");
    assert_eq!(offer(), Some(true));
    node.send_all();
    assert_eq!(node.can.sent, [A, B, C, last]);
}

/// Else a change between the look and the flag would be seen by nobody.
#[test]
fn the_flag_of_a_change_is_taken_before_the_look() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B].iter().all(|id| node.try_send(*id)), "room");
    node.can.start();
    node.can.end(true);
    assert_eq!(node.state().waiting, 1, "seen without the interrupt");
    assert!(node.can.is_change_open.get(), "the interrupt is to come");
    node.on_change();
    assert!(!node.can.is_change_open.get(), "taken before the look");
}

/// A stop that comes in between waits for one of them.
#[test]
fn a_critical_section_copies_one_frame() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
    node.can.copies.set(0);
    node.change(|hold, fifo| hold.hold(fifo));
    assert_eq!(node.can.copies.get(), 0, "they are cancelled, not read");
    assert!(
        node.can.pending_ids().is_empty(),
        "none goes out from here on"
    );
    assert!(node.move_one(), "their outcomes are read");
    assert_eq!(node.can.copies.get(), 0, "and nothing else");
    for copies in 1..=3 {
        assert!(node.move_one(), "a frame is left");
        assert_eq!(node.can.copies.get(), copies);
    }
    assert!(!node.move_one(), "all are kept");
    node.change(|hold, fifo| hold.release(fifo));
    assert_eq!(node.can.copies.get(), 3, "the release copies none");
    node.go_on();
    assert_eq!(node.can.copies.get(), 6);
    node.send_all();
    assert_eq!(node.can.sent, [A, B, C]);
}

/// The interrupt of a stop between two moves of another one.
#[test]
fn a_stop_between_two_moves_loses_no_frame() {
    for moves in 0..=3 {
        let mut node = node(ANSWERS[0]);
        assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
        node.change(|hold, fifo| hold.hold(fifo));
        for _ in 0..moves {
            assert!(node.move_one(), "a frame is left");
        }
        assert!(node.send_stop(), "kept");
        node.release();
        node.send_all();
        assert_eq!(node.can.sent, [id(7, 0), A, B, C], "after {moves} moves");
    }
}

/// One that is on the wire then has no outcome yet, and is read all the same.
#[test]
fn the_configuration_mode_loses_no_frame_that_was_taken_back() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B].iter().all(|id| node.try_send(*id)), "room");
    node.can.start();
    node.change(|hold, fifo| hold.hold(fifo));
    node.reset();
    node.release();
    node.send_all();
    assert_eq!(node.can.sent, [A, B]);
}

#[test]
fn a_prepared_slot_starts_without_a_copy() {
    let mut node = node(ANSWERS[0]);
    assert!(node.try_send(A), "room");
    node.hold();
    node.prepare_slot();
    assert!(!node.can.start(), "nothing goes out before its slot");
    let copies = node.can.copies.get();
    assert!(node.start_slot(), "it was prepared");
    assert_eq!(node.can.copies.get(), copies, "it is there already");
    node.can.start();
    node.end();
    node.release();
    node.send_all();
    assert_eq!(node.can.sent, [id(6, 0), A]);
    let slots = node.change(|hold, fifo| hold.count_slots(fifo));
    assert_eq!(slots.sent.get(), 1);
}

/// A request alone is the start. Whatever comes next, a stop too, finds the frame among those of the controller.
#[test]
fn a_requested_slot_is_known_to_the_next_step() {
    for has_stop in [false, true] {
        let mut node = node(ANSWERS[0]);
        node.hold();
        assert!(
            !node.held.request_slot(Some(&mut node.can)).0,
            "none is prepared"
        );
        node.prepare_slot();
        assert!(
            node.held.request_slot(Some(&mut node.can)).0,
            "it was prepared"
        );
        assert_eq!(node.can.fifo.len(), 1);
        assert!(!node.held.request_slot(Some(&mut node.can)).0, "once");
        if has_stop {
            assert!(node.send_stop(), "kept");
        }
        node.go_on();
        if !has_stop {
            assert!(node.can.fifo[0].is_seen.get(), "while it is on the wire");
        }
        node.send_all();
        let expected = if has_stop {
            &[id(7, 0), id(6, 0)][..]
        } else {
            &[id(6, 0)]
        };
        assert_eq!(node.can.sent, expected);
        node.release();
        let slots = node.change(|hold, fifo| hold.count_slots(fifo));
        assert_eq!((slots.sent.get(), slots.dropped.get()), (1, 0));
    }
}

/// The configuration mode comes right after the request.
#[test]
fn a_requested_slot_that_the_controller_forgets_is_counted() {
    let mut node = node(ANSWERS[0]);
    node.hold();
    node.prepare_slot();
    assert!(
        node.held.request_slot(Some(&mut node.can)).0,
        "it was prepared"
    );
    node.held.hold.reset();
    let slots = node.held.hold.slots();
    assert_eq!((slots.sent.get(), slots.dropped.get()), (0, 1));
}

/// The stop takes the element of the prepared frame, which is written again.
#[test]
fn a_stop_between_prepare_and_start_loses_neither() {
    for is_sent_before in [false, true] {
        let mut node = node(ANSWERS[0]);
        node.hold();
        node.prepare_slot();
        assert!(node.send_stop(), "kept");
        if is_sent_before {
            node.send_all();
            assert_eq!(node.can.sent, [id(7, 0)], "the slot waits for its time");
        }
        assert!(node.start_slot(), "it was prepared again, or is sent now");
        node.go_on();
        node.send_all();
        assert_eq!(node.can.sent, [id(7, 0), id(6, 0)]);
        node.release();
        let slots = node.change(|hold, fifo| hold.count_slots(fifo));
        assert_eq!((slots.sent.get(), slots.dropped.get()), (1, 0));
    }
}

#[test]
fn a_prepared_frame_doesnt_outlive_the_configuration_mode() {
    let mut node = node(ANSWERS[0]);
    node.hold();
    node.prepare_slot();
    node.held.on_change(None::<&mut Fake>);
    node.can.reset();
    node.can.prepared = None;
    node.held.forget(None::<&mut Fake>);
    let mut fifo =
        Fifo::<_, FRAMES, false>::at_once(Some(&mut node.can), &mut node.held.places, true);
    assert!(!fifo.is_prepared());
    assert_eq!(fifo.start(), None);
    assert!(node.can.fifo.is_empty(), "nothing was started");
}
