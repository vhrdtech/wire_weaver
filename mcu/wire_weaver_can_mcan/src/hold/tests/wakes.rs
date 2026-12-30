//! When the interrupt of the controller wakes the receive half to look after the hold. A wake that is missing leaves
//! frames or values where they are, maybe for ever.

use super::*;

impl<A: Age, const STOP_BUFFER: bool> Node<A, STOP_BUFFER> {
    /// The interrupt of the controller, as [McanHold] has it. Whether it wakes the receive half.
    fn interrupt(&mut self) -> bool {
        let (is_more, _) = self.held.on_interrupt(Some(&mut self.can));
        let Some(is_more) = is_more else {
            return false;
        };
        let is_more = go_on_while(is_more, 4 * FRAMES, || {
            self.held.go_on_in_interrupt(Some(&mut self.can)).0
        });
        is_more || self.held.is_due()
    }

    /// The attempt on the wire ends, and the interrupt comes.
    fn end_with_interrupt(&mut self, is_acknowledged: bool) -> bool {
        self.can.end(is_acknowledged);
        self.interrupt()
    }
}

#[test]
fn a_sent_frame_wakes_nobody() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
    for _ in 0..3 {
        assert!(node.can.start());
        assert!(!node.end_with_interrupt(true));
    }
    assert_eq!(node.can.sent, [A, B, C]);
}

/// Nothing else comes when the FIFO is empty at last, or when it never is.
#[test]
fn a_fifo_that_is_late_wakes_the_receiver() {
    let mut node = node(ANSWERS[0]);
    assert!(node.try_send(A), "room");
    node.hold();
    node.can.is_level_late = true;
    node.release();
    assert!(node.interrupt());
    assert!(node.can.pending_ids().is_empty(), "A still waits here");
    node.can.is_level_late = false;
    node.go_on();
    assert!(node.can.start(), "A went back");
    assert!(!node.end_with_interrupt(true));
}

/// The timer of the receive half was off while the stop had the value out of the controller.
#[test]
fn a_value_that_comes_back_wakes_the_receiver() {
    let clock = TestClock::default();
    let max_age = MaxAge::new(clock, Duration::from_micros(100));
    let mut node = Node::<_, false>::new(ANSWERS[0], Hold::with_max_age(max_age));
    node.held.hold.next_is_value(true);
    assert!(node.try_send(A), "room");
    node.held.hold.next_is_value(false);
    assert!(node.can.start());
    assert!(node.send_stop());
    let timer = node.held.look_again(Waker::noop());
    assert_eq!(timer, None, "the end of the attempt decides about it");
    assert!(node.end_with_interrupt(false));
    assert!(node.held.next_old().1, "for the value");
    let timer = node.held.look_again(Waker::noop());
    assert_eq!(timer, Some(Instant::from_micros(100)));
    assert!(node.can.start());
    assert!(!node.end_with_interrupt(true), "the timer goes on");
    node.send_all();
    assert_eq!(node.can.sent, [id(7, 0), A]);
}

/// The interrupt leaves them to a task, so that the interrupt of the next slot isn't late for them.
#[test]
fn frames_that_are_left_in_a_hold_wake_the_receiver() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B].iter().all(|id| node.try_send(*id)), "room");
    assert!(node.can.start());
    node.change(|hold, fifo| hold.hold(fifo));
    assert!(node.interrupt(), "B is to be read");
    node.go_on();
    assert!(node.end_with_interrupt(false), "and then A");
    node.go_on();
    node.send_slot();
    assert!(node.can.start());
    assert!(!node.end_with_interrupt(true), "nothing is left");
    node.release();
    node.send_all();
    assert_eq!(node.can.sent, [id(6, 0), A, B]);
}

/// Another frame took its element, and the interrupt of the slot would have to write it again.
#[test]
fn a_slot_that_lost_its_place_wakes_the_receiver() {
    let mut node = node(ANSWERS[0]);
    node.hold();
    node.prepare_slot();
    assert!(node.can.prepared.is_some());
    let at_once = id(6, 1);
    let data = at_once.to_le_bytes();
    (node.held).send_slot(Some(&mut node.can), frame(at_once, &data));
    assert!(node.can.prepared.is_none(), "overwritten");
    assert!(node.can.start());
    assert!(node.end_with_interrupt(true));
    node.go_on();
    assert!(node.can.prepared.is_some(), "written again");
    node.can.has_changed = true;
    assert!(!node.interrupt());
    assert!(node.start_slot());
}

#[test]
fn moves_that_come_to_their_limit_are_told() {
    let count = Cell::new(0);
    let moves = |is_more, left: usize| {
        count.set(0);
        go_on_while(is_more, 5, || {
            count.set(count.get() + 1);
            count.get() < left
        })
    };
    assert!(!moves(false, 9), "there was nothing to do");
    assert_eq!(count.get(), 0);
    assert!(!moves(true, 5), "the last one of 5 did the rest");
    assert_eq!(count.get(), 5);
    assert!(moves(true, 6), "one is left");
    assert_eq!(count.get(), 5);
}

/// What happens to a controller and its hold.
#[derive(Copy, Clone, Debug)]
enum Event {
    /// The next frame goes on the wire, and is acknowledged or not
    Attempt(bool),
    /// As before, but the frame stays on the wire
    Start,
    End(bool),
    Send,
    Stop,
    Hold,
    Release,
    Off,
    On,
}

const EVENTS: [Event; 11] = [
    Event::Attempt(true),
    Event::Attempt(false),
    Event::Start,
    Event::End(true),
    Event::End(false),
    Event::Send,
    Event::Stop,
    Event::Hold,
    Event::Release,
    Event::Off,
    Event::On,
];

/// Does `event`, as far as it can happen now.
fn happen(node: &mut Node, event: Event) {
    let is_on_wire = node.can.on_wire.is_some();
    match event {
        Event::Attempt(is_acknowledged) if !is_on_wire => {
            if node.can.start() {
                node.can.end(is_acknowledged);
            }
        }
        Event::Start if !is_on_wire => {
            node.can.start();
        }
        Event::End(is_acknowledged) if is_on_wire => node.can.end(is_acknowledged),
        Event::Send => {
            node.try_send(C);
        }
        Event::Stop => {
            node.send_stop();
        }
        Event::Hold => node.hold(),
        Event::Release => node.release(),
        Event::Off if !node.can.is_off => node.can.set_off(),
        Event::On if node.can.is_off => node.can.set_on(),
        _ => {}
    }
}

/// After each interrupt that wakes nobody, the poll that is left out would have done nothing. Every order of 4 events, with
/// two frames that wait at first.
#[test]
fn no_interrupt_leaves_work_without_a_wake() {
    let orders = EVENTS.len().pow(4);
    let mut left_out = 0;
    for (answers, order) in ANSWERS
        .iter()
        .flat_map(|answers| (0..orders).map(move |order| (*answers, order)))
    {
        let mut node = node(answers);
        assert!([A, B].iter().all(|id| node.try_send(*id)), "room");
        let mut rest = order;
        let events = [(); 4].map(|()| {
            let event = EVENTS[rest % EVENTS.len()];
            rest /= EVENTS.len();
            event
        });
        for (n, event) in events.into_iter().enumerate() {
            happen(&mut node, event);
            if node.interrupt() {
                continue;
            }
            left_out += 1;
            let before = (node.can.copies.get(), node.can.pending_ids());
            let (is_moved, _) = node.held.go_on(Some(&mut node.can));
            let after = (node.can.copies.get(), node.can.pending_ids());
            assert!(!is_moved, "event {n} of {events:?}, {answers:?}");
            assert_eq!(before, after, "event {n} of {events:?}, {answers:?}");
        }
    }
    assert!(left_out > orders, "many interrupts wake nobody: {left_out}");
}
