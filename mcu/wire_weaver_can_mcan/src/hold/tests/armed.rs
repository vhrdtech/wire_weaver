//! Slots whose frames hardware requests (TR-55), at any moment, also between two register accesses of a step.

use super::*;

/// The timer and DMA of a controller.
#[derive(Default)]
pub(super) struct Hardware {
    /// The driver has none, or it is too late for it.
    is_missing: bool,
    /// Its frame, which the driver doesn't know of as a request yet.
    armed: Option<Written>,
    /// When it was asked to request the frame.
    at: Option<Instant>,
    /// It will write, or has written.
    is_running: Cell<bool>,
    has_written: Cell<bool>,
    /// It writes with this access of the driver to the controller, counted down to 0.
    writes_in: Cell<Option<u32>>,
    /// The frames that it requested so far.
    writes: Cell<u32>,
}

impl Hardware {
    /// Its time has come. Whether there was a frame to request.
    fn write(&self) -> bool {
        let is_armed = self.is_running.get() && self.armed.is_some();
        assert!(!self.has_written.get(), "one word for each frame");
        self.has_written.set(is_armed);
        self.writes.set(self.writes.get() + u32::from(is_armed));
        is_armed
    }

    /// Its time may come at any moment, once for each frame.
    pub(super) fn write_if_armed(&self) {
        if self.is_running.get() && !self.has_written.get() {
            self.write();
        }
    }

    /// The driver is about to read or write a register.
    pub(super) fn access(&self) {
        match self.writes_in.get() {
            Some(0) => {
                self.writes_in.set(None);
                self.write();
            }
            left => self.writes_in.set(left.map(|left| left - 1)),
        }
    }

    pub(super) fn arm(&mut self, element: &Written, at: Instant) -> bool {
        self.assert_unarmed();
        if self.is_missing {
            return false;
        }
        self.armed = Some(element.clone());
        self.at = Some(at);
        self.is_running.set(true);
        self.has_written.set(false);
        true
    }

    /// The frame that it requested, as long as that hasn't ended and the driver doesn't know.
    pub(super) fn unknown(&self) -> impl Iterator<Item = &Written> {
        let armed = self.armed.iter().filter(move |_| self.has_written.get());
        armed.filter(|element| element.outcome.get().is_none())
    }

    pub(super) fn has_requested(&self) -> bool {
        self.has_written.get()
    }

    pub(super) fn stop(&self) -> bool {
        self.is_running.set(false);
        self.has_written.get()
    }

    pub(super) fn take(&mut self, element: &Written, is_requested: bool) {
        assert!(!self.is_running.get(), "it is stopped first");
        assert_eq!(self.has_written.get(), is_requested, "what it did");
        let armed = self.armed.take().expect("a frame is armed");
        assert!(Rc::ptr_eq(&armed, element), "the frame that was armed");
        self.has_written.set(false);
    }

    /// While it may write, the FIFO takes no other frame and the controller stays as it is.
    pub(super) fn assert_unarmed(&self) {
        assert!(
            self.armed.is_none(),
            "the element belongs to an armed frame"
        );
        assert!(!self.is_running.get(), "the hardware still runs");
    }
}

const SLOT: u32 = id(6, 0);
const STOP: u32 = id(7, 0);
const AT: Instant = Instant::from_micros(1000);
/// More accesses than any step has.
const ACCESSES: u32 = 40;

impl<A: Age, const STOP_BUFFER: bool> Node<A, STOP_BUFFER> {
    fn arm_slot(&mut self) -> Arming {
        self.held.arm_slot(Some(&mut self.can), AT).0
    }

    /// The interrupt of the slot, as `CanHold::start_slot_on_each` has it. Whether the hardware had started the frame.
    fn slot_interrupt(&mut self) -> bool {
        let (is_started, _) = self.held.is_slot_started(Some(&mut self.can));
        assert!(!self.can.hardware.is_running.get(), "it is over by now");
        let (is_requested, _) = self.held.request_slot(Some(&mut self.can));
        assert!(is_requested || !is_started, "one that started is known");
        if !is_requested && !self.start_slot() {
            self.send_slot();
        }
        self.go_on();
        is_started
    }

    /// The slots' frames that were sent, and those that weren't.
    fn slot_counts(&mut self) -> [u32; 2] {
        let slots = self.change(|hold, fifo| hold.count_slots(fifo));
        [slots.sent.get(), slots.dropped.get()]
    }

    fn times_sent(&self, id: u32) -> usize {
        self.can.sent.iter().filter(|sent| **sent == id).count()
    }
}

/// A node in a block, with an armed frame and an ordinary one that is held back.
fn armed<const STOP_BUFFER: bool>(answers: Answers) -> Node<NoAge, STOP_BUFFER> {
    let mut node = Node::new(answers, Hold::new());
    assert!(node.try_send(A), "room");
    node.hold();
    node.prepare_slot();
    assert_eq!(node.arm_slot(), Arming::Armed, "it is prepared");
    assert_eq!(node.can.hardware.at, Some(AT));
    node
}

#[test]
fn a_frame_that_hardware_started_counts_once() {
    for ends_before in [false, true] {
        let mut node = armed::<false>(ANSWERS[0]);
        let copies = node.can.copies.get();
        assert!(node.can.hardware.write(), "at its time");
        assert!(node.can.start(), "the frame goes out without the CPU");
        if ends_before {
            node.end();
            assert_eq!(node.slot_counts(), [1, 0], "without the interrupt");
        }
        assert!(node.slot_interrupt());
        assert_eq!(node.can.copies.get(), copies, "not written again");
        if !ends_before {
            node.end();
        }
        node.send_all();
        assert_eq!(node.can.sent, [SLOT]);
        node.release();
        node.send_all();
        assert_eq!(node.can.sent, [SLOT, A]);
        assert_eq!(node.slot_counts(), [1, 0]);
    }
}

#[test]
fn the_interrupt_starts_what_the_hardware_did_not() {
    let mut node = armed::<false>(ANSWERS[0]);
    assert!(!node.slot_interrupt());
    assert!(!node.can.hardware.write(), "it was stopped");
    node.send_all();
    assert_eq!(node.can.sent, [SLOT]);
    assert_eq!(node.slot_counts(), [1, 0]);
}

/// The interrupt starts each frame then, as if there were no such hardware.
#[test]
fn without_hardware_the_frame_stays_prepared() {
    let mut node = node(ANSWERS[0]);
    node.can.hardware.is_missing = true;
    assert_eq!(node.arm_slot(), Arming::Never, "outside a block");
    node.hold();
    assert_eq!(node.arm_slot(), Arming::Never, "nothing is prepared");
    node.prepare_slot();
    assert_eq!(node.arm_slot(), Arming::Never, "no hardware");
    let copies = node.can.copies.get();
    assert!(node.start_slot(), "it was prepared");
    assert_eq!(node.can.copies.get(), copies, "and still is");
    node.send_all();
    assert_eq!(node.can.sent, [SLOT]);
}

/// The hardware writes before each access of the call that sends a stop, or never.
fn stops_at_every_moment<const STOP_BUFFER: bool>() {
    let mut starts = 0;
    for answers in ANSWERS {
        for moment in (0..ACCESSES).map(Some).chain([None]) {
            let mut node = armed::<STOP_BUFFER>(answers);
            node.can.hardware.writes_in.set(moment);
            let told = std::format!("{answers:?}, access {moment:?}");
            let levels = node.can.levels.get();
            let data = STOP.to_le_bytes();
            let (is_kept, _) = (node.held).send_stop(Some(&mut node.can), frame(STOP, &data));
            // all of this in the one critical section
            assert!(is_kept, "{told}");
            assert!(!node.can.hardware.is_running.get(), "{told}: stopped");
            assert!(node.can.hardware.armed.is_none(), "{told}: and known");
            assert_eq!(node.can.levels.get(), levels, "{told}: without a wait");
            if STOP_BUFFER {
                assert!(node.can.stop.is_some(), "{told}: in its buffer");
            }
            node.can.hardware.writes_in.set(None);
            starts += node.can.hardware.writes.get();
            node.go_on();
            node.send_all();
            assert_eq!(node.times_sent(STOP), 1, "{told}");
            node.slot_interrupt();
            node.send_all();
            node.release();
            node.send_all();
            assert_eq!(node.can.sent.len(), 3, "{told}: {:?}", node.can.sent);
            for id in [STOP, SLOT, A] {
                assert_eq!(node.times_sent(id), 1, "{told}");
            }
            assert_eq!(node.can.sent[2], A, "{told}: after the block");
            assert_eq!(node.slot_counts(), [1, 0], "{told}");
        }
    }
    assert!(starts > 0, "the hardware was faster at least once");
}

#[test]
fn a_stop_ends_the_hardware_in_its_own_critical_section() {
    stops_at_every_moment::<false>();
    stops_at_every_moment::<true>();
}

/// The frame is on the wire when the stop comes: that waits for its end, or is right behind it in its buffer.
#[test]
fn a_stop_right_after_the_start_goes_behind_the_frame() {
    fn check<const STOP_BUFFER: bool>() {
        for answers in ANSWERS {
            let mut node = armed::<STOP_BUFFER>(answers);
            assert!(node.can.hardware.write(), "at its time");
            assert!(node.can.start(), "on the wire");
            assert!(node.send_stop(), "kept");
            node.end();
            node.send_all();
            assert!(node.slot_interrupt(), "the hardware started it");
            node.send_all();
            assert_eq!(node.can.sent, [SLOT, STOP]);
            assert_eq!(node.slot_counts(), [1, 0]);
        }
    }
    check::<false>();
    check::<true>();
}

/// What ends the use of the controller's queue, each with the hardware as it is at every moment.
#[test]
fn nothing_starts_after_the_queue_was_needed() {
    type End = fn(&mut Node);
    let ends: [(&str, End); 5] = [
        ("close", |node| node.change(|hold, fifo| hold.close(fifo))),
        ("release", Node::release),
        ("drop", |node| {
            node.change(|hold, fifo| drop_waiting(hold, fifo))
        }),
        ("configuration mode", Node::reset),
        ("bus-off", |node| {
            node.can.set_off();
            node.on_change();
        }),
    ];
    for answers in ANSWERS {
        for (name, end) in ends {
            for moment in (0..ACCESSES).map(Some).chain([None]) {
                let mut node = armed::<false>(answers);
                node.can.hardware.writes_in.set(moment);
                end(&mut node);
                let told = std::format!("{name}, {answers:?}, access {moment:?}");
                node.can.hardware.assert_unarmed();
                node.can.hardware.writes_in.set(None);
                assert!(!node.can.hardware.write(), "{told}: it was stopped");
                if node.can.is_off {
                    node.can.set_on();
                    node.on_change();
                }
                node.send_all();
                node.release();
                node.send_all();
                let sent = node.times_sent(SLOT);
                assert!(sent <= 1, "{told}: {:?}", node.can.sent);
                let [counted, dropped] = node.slot_counts();
                assert_eq!(counted as usize, sent, "{told}");
                assert!(counted + dropped <= 1, "{told}: counted once");
            }
        }
    }
}

/// A frame ends and the hardware requests the next one before the driver looks: as many are pending as it knows of.
#[test]
fn a_start_does_not_hide_the_end_of_another_frame() {
    for moment in 0..ACCESSES {
        let mut node = node(ANSWERS[0]);
        node.hold();
        node.send_slot();
        assert!(node.can.start(), "the first slot");
        node.prepare_slot();
        assert_eq!(node.arm_slot(), Arming::Armed, "behind the one on the wire");
        node.can.end(true);
        node.can.hardware.writes_in.set(Some(moment));
        node.on_change();
        assert_eq!(node.slot_counts(), [1, 0], "access {moment}");
        node.can.hardware.writes_in.set(None);
        node.slot_interrupt();
        node.send_all();
        assert_eq!(node.can.sent, [SLOT, id(6, 1)], "access {moment}");
        assert_eq!(node.slot_counts(), [2, 0], "access {moment}");
    }
}

/// ES0491 Rev 9, 2.22.2: one frame of the FIFO is pending at a time beside a buffer in use, and the hardware can't ask.
#[test]
fn beside_a_buffer_for_the_stop_only_an_empty_fifo_is_armed() {
    let mut node = Node::<NoAge, true>::new(ANSWERS[0], Hold::new());
    node.hold();
    assert!(node.send_stop(), "kept");
    node.prepare_slot();
    assert_eq!(node.arm_slot(), Arming::Later, "the stop is open");
    node.send_all();
    node.go_on();
    assert!(node.can.hardware.is_running.get(), "by the driver itself");
    assert_eq!(node.arm_slot(), Arming::Armed, "it was sent");
}

/// Two slots of a node, the second one prepared while the first is on the wire. With a buffer for the stop, the end of
/// the first one arms it, without anybody asking again.
#[test]
fn the_end_of_a_slot_arms_the_next_one() {
    fn check<const STOP_BUFFER: bool>() {
        for answers in ANSWERS {
            let mut node = Node::<NoAge, STOP_BUFFER>::new(answers, Hold::new());
            node.hold();
            node.prepare_slot();
            assert_eq!(node.arm_slot(), Arming::Armed, "the first slot");
            assert!(node.can.hardware.write(), "at its time");
            assert!(node.can.start(), "on the wire");
            assert!(node.slot_interrupt(), "the hardware started it");
            node.prepare_slot();
            let expected = if STOP_BUFFER {
                Arming::Later
            } else {
                Arming::Armed
            };
            assert_eq!(node.arm_slot(), expected, "ES0491 2.22.2");
            assert_eq!(node.can.hardware.is_running.get(), !STOP_BUFFER);
            node.end();
            node.go_on();
            assert!(node.can.hardware.write(), "the second one is armed");
            assert!(node.can.start(), "on the wire");
            assert!(node.slot_interrupt(), "the hardware started it too");
            node.end();
            node.send_all();
            assert_eq!(node.can.sent, [SLOT, id(6, 1)]);
            assert_eq!(node.slot_counts(), [2, 0]);
        }
    }
    check::<false>();
    check::<true>();
}

/// The driver stops the hardware by itself at a bus-off. The interrupt of the slot then finds a frame that waits.
#[test]
fn a_bus_off_between_the_start_and_the_interrupt_is_counted_once() {
    for answers in ANSWERS {
        let mut node = armed::<false>(answers);
        assert!(node.can.hardware.write(), "at its time");
        node.can.start();
        node.can.set_off();
        node.on_change();
        assert!(node.slot_interrupt(), "the hardware started it");
        node.can.set_on();
        node.on_change();
        node.send_all();
        node.release();
        node.send_all();
        let sent = node.times_sent(SLOT);
        assert!(sent <= 1, "{answers:?}: {:?}", node.can.sent);
        assert_eq!(node.slot_counts(), [sent as u32, 1 - sent as u32]);
    }
}
