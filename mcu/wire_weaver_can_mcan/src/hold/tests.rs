//! The steps of a hold on a controller that behaves as the manuals say, in each way they leave open.

extern crate std;

use core::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::Wake;
use std::vec::Vec;

use ww_device::Clock;

use super::*;

const FRAMES: usize = 6;
const LEN: usize = 8;

/// The TX FIFO of the STM32G0.
const ROOM: usize = 3;

/// Why the controller refuses frames.
const REFUSED: Error = Error::Driver(canzone::Error::WrongDataSize);

/// What an element holds, and how its request ended.
#[derive(Debug)]
struct Element {
    id: u32,
    data: Vec<u8>,
    outcome: Cell<Option<Outcome>>,
    is_cancelled: Cell<bool>,
    /// How often its registers were read.
    reads: Cell<u32>,
}

type Request = Rc<Element>;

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
    fifo: Vec<Request>,
    stop: Option<Request>,
    on_wire: Option<Request>,
    sent: Vec<u32>,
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
            stop: None,
            on_wire: None,
            sent: Vec::new(),
            has_changed: false,
            taken_back: Vec::new(),
            may_have_holes: Cell::new(false),
            is_change_open: Cell::new(false),
        }
    }

    fn element(frame: TxFrame<'_>) -> Request {
        Rc::new(Element {
            id: frame.id,
            data: frame.data.to_vec(),
            outcome: Cell::new(None),
            is_cancelled: Cell::new(false),
            reads: Cell::new(0),
        })
    }

    fn finish(&mut self, element: &Request, outcome: Outcome) {
        element.outcome.set(Some(outcome));
        self.fifo.retain(|other| !Rc::ptr_eq(other, element));
        self.stop.take_if(|other| Rc::ptr_eq(other, element));
        self.has_changed = true;
    }

    /// The next frame goes on the wire: that in the buffer first, as a stop has the lowest identifier.
    fn start(&mut self) -> bool {
        assert!(self.on_wire.is_none(), "one attempt at a time");
        if self.is_off {
            return false;
        }
        let mut waiting = self.stop.iter().chain(&self.fifo);
        self.on_wire = waiting.find(|e| !e.is_cancelled.get()).cloned();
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

    fn cancelled(&self) -> Vec<Request> {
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
        self.on_wire = None;
        let waiting: Vec<_> = self.stop.iter().chain(&self.fifo).cloned().collect();
        for element in waiting {
            self.finish(&element, Outcome::NotSent);
        }
        self.is_level_late = false;
        self.may_have_holes.set(false);
    }
}

impl Controller for &mut Fake {
    type Request = Request;

    fn is_on_bus(&self) -> bool {
        self.is_change_open.set(self.has_changed);
        !self.is_off
    }

    fn is_fifo_empty(&self) -> bool {
        let is_empty = self.fifo.is_empty() && !self.is_level_late;
        if is_empty {
            self.may_have_holes.set(false);
        }
        is_empty
    }

    fn transmit(&mut self, frame: TxFrame<'_>) -> Queued<Request> {
        assert!(!self.may_have_holes.get(), "the FIFO may have holes");
        assert!(!self.is_off, "a frame for a controller off the bus");
        if self.refuses {
            return Queued::Refused(REFUSED);
        }
        let room = if self.has_stop_buffer { 1 } else { ROOM };
        if self.fifo.len() >= room {
            return Queued::Full;
        }
        assert!(
            self.stop.is_none() || self.fifo.is_empty(),
            "ES0491 2.22.2: one FIFO element beside the buffer"
        );
        let element = Fake::element(frame);
        self.fifo.push(element.clone());
        Queued::Yes(element)
    }

    fn transmit_stop(&mut self, frame: TxFrame<'_>) -> Queued<Request> {
        assert!(self.has_stop_buffer, "a buffer for the stop");
        assert!(self.stop.is_none(), "the buffer is free");
        assert!(
            self.fifo.len() <= 1,
            "ES0491 2.22.2: one FIFO element beside the buffer"
        );
        if self.refuses {
            return Queued::Refused(REFUSED);
        }
        let element = Fake::element(frame);
        self.stop = Some(element.clone());
        Queued::Yes(element)
    }

    fn pending(&self) -> usize {
        self.stop.iter().chain(&self.fifo).count()
    }

    fn cancel_pending(&mut self) {
        let waiting: Vec<_> = self.stop.iter().chain(&self.fifo).cloned().collect();
        self.cancel(waiting.iter());
    }

    fn cancel<'r>(&mut self, requests: impl Iterator<Item = &'r Request>) {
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

    fn read(&self, request: &Request, data: &mut [u8; DATA_LEN_MAX]) -> Option<(u32, usize)> {
        let len = request.data.len();
        data.get_mut(..len)?.copy_from_slice(&request.data);
        Some((request.id, len))
    }

    fn take_changed(&mut self) -> bool {
        core::mem::take(&mut self.has_changed)
    }

    fn outcome(request: &Request) -> Option<Outcome> {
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
    held: Held<Request, FRAMES, LEN, A, STOP_BUFFER>,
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
        self.held.try_send(Some(&mut self.can), frame).0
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

    fn hold(&mut self) {
        self.change(|hold, fifo| hold.hold(fifo));
    }

    fn release(&mut self) {
        self.change(|hold, fifo| hold.release(fifo));
    }

    fn send_slot(&mut self) {
        let id = id(6, 0);
        self.held
            .send_slot(Some(&mut self.can), frame(id, &id.to_le_bytes()));
    }

    fn send_stop(&mut self) -> bool {
        let id = id(7, 0);
        let data = id.to_le_bytes();
        let frame = frame(id, &data);
        self.held.send_stop(Some(&mut self.can), frame).0
    }

    /// The interrupt of the controller.
    fn on_change(&mut self) {
        self.held.on_change(Some(&mut self.can));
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
        self.held.on_change(None::<&mut Fake>);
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
    let look = |node: &mut Node, at| node.held.stuck(Some(&mut node.can), at).0;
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
    let ((next, is_earlier), _) = node.held.drop_old(Some(&mut node.can));
    assert_eq!(next, Some(Instant::from_micros(100)));
    assert!(is_earlier, "nobody looks yet");
    node.held.looks_at = next;
    let ((_, is_earlier), _) = node.held.drop_old(Some(&mut node.can));
    assert!(!is_earlier, "the receive half knows");
    clock.0.set(100);
    let ((next, _), _) = node.held.drop_old(Some(&mut node.can));
    assert_eq!(next, None, "no value is left");
    node.send_all();
    assert_eq!(node.can.sent, [B], "a request has no age");
    assert_eq!(node.held.hold.values_dropped().get(), 1);
}

/// The waits count only the frames that nobody sends any more.
#[test]
fn the_controller_learns_which_frames_come_back() {
    let mut node = node(ANSWERS[0]);
    assert!(node.try_send(A), "room");
    node.hold();
    node.release();
    assert_eq!(node.can.taken_back, [false]);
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
    node.change(|hold, fifo| hold.drop_held(fifo, |frame| frame.id == A));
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
    assert_eq!(reads, [1, 1, 1], "all of them at the change, once");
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
