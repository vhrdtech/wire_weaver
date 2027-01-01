//! Slots and stops that go into the FIFO while it still has frames that a hold took back.

use super::*;

const SLOT: u32 = id(6, 0);

impl<A: Age, const STOP_BUFFER: bool> Node<A, STOP_BUFFER> {
    /// What the interrupt of the schedule does for a slot, and no more.
    fn go_on_to_slot(&mut self) {
        while self.held.hold.slot_waits() && self.move_one() {}
    }

    /// All that is in the way of a slot, as far as it is known: how many frames were read for that.
    fn clear_way(&mut self) -> u32 {
        let copies = self.can.copies.get();
        while self.clear_one() {}
        self.can.copies.get() - copies
    }

    /// As [Self::move_one] has it, for `CanHold::clear_way`.
    fn clear_one(&mut self) -> bool {
        let (copies, levels) = (self.can.copies.get(), self.can.levels.get());
        let (is_done, _) = self.held.clear_way(Some(&mut self.can));
        assert!(
            self.can.copies.get() - copies <= u32::from(is_done),
            "one frame"
        );
        assert_eq!(self.can.levels.get(), levels, "it never waits");
        is_done
    }

    /// A slot in the way of the schedule's interrupt: how many frames were copied for it.
    fn prepare_only(&mut self) -> u32 {
        let copies = self.can.copies.get();
        self.held
            .prepare_slot(Some(&mut self.can), frame(SLOT, &SLOT.to_le_bytes()));
        self.go_on_to_slot();
        self.can.copies.get() - copies
    }
}

/// A full FIFO, whose put index is then on one of its frames, and a hold that has read none of them.
fn full_at(put: usize, answers: Answers) -> Node {
    let mut node = node(answers);
    node.can.put = put;
    assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
    node.change(|hold, fifo| hold.hold(fifo));
    node
}

/// Each slot reads the one frame in its place, and the hardware starts it beside the others.
#[test]
fn a_slot_reads_only_the_frame_in_its_place() {
    for put in 0..ROOM {
        let mut node = full_at(put, ANSWERS[0]);
        for n in 1..=ROOM as u32 {
            assert_eq!(node.prepare_only(), 2, "slot {n} from {put}");
            let arming = node
                .held
                .arm_slot(Some(&mut node.can), Instant::from_micros(1000));
            assert_eq!(arming.0, Arming::Armed, "slot {n} from {put}");
            assert!(node.start_slot(), "it is prepared");
            node.go_on_to_slot();
            assert!(node.can.start(), "it is requested");
            node.can.end(true);
        }
        assert_eq!(node.prepare_only(), 1, "all were read");
        node.release();
        node.send_all();
        let slots = [0, 1, 2].map(|count| id(6, count));
        assert_eq!(node.can.sent, [&slots[..], &[A, B, C]].concat(), "{put}");
    }
}

/// The frame in the place of the slot comes back before the slot is prepared, without a wait for the FIFO.
#[test]
fn a_slot_finds_its_way_clear() {
    for put in 0..ROOM {
        for is_level_late in [false, true] {
            let mut node = full_at(put, ANSWERS[0]);
            node.can.is_level_late = is_level_late;
            // a late index names another one
            assert_eq!(node.clear_way(), 1, "one is in the way");
            node.can.is_level_late = false;
            let copies = if is_level_late { 2 } else { 1 };
            assert_eq!(node.prepare_only(), copies, "from {put}");
            assert_eq!(node.clear_way(), 0, "the slot is in its place");
            assert!(node.start_slot(), "it is prepared");
            node.send_all();
            node.release();
            node.send_all();
            assert_eq!(node.can.sent, [SLOT, A, B, C], "from {put}");
        }
    }
}

/// A frame that is still on the wire may be in the place that the controller names.
#[test]
fn nothing_is_cleared_while_a_cancelled_frame_is_on_the_wire() {
    let mut node = node(ANSWERS[0]);
    assert!([A, B, C].iter().all(|id| node.try_send(*id)), "room");
    assert!(node.can.start(), "A is on the wire");
    node.change(|hold, fifo| hold.hold(fifo));
    assert_eq!(node.clear_way(), 0, "not known yet");
    node.can.end(false);
    assert_eq!(node.clear_way(), 1, "A is in the way");
    assert_eq!(node.prepare_only(), 1);
    node.release();
    node.send_all();
    assert_eq!(node.can.sent, [A, B, C]);
}

/// A frame in the way of the slot is read with the FIFO still counting, and no step waits for that twice.
#[test]
fn a_late_level_has_the_frames_read_first() {
    let mut node = full_at(1, ANSWERS[0]);
    node.can.is_level_late = true;
    node.can.levels.set(0);
    assert_eq!(node.prepare_only(), 3, "all are read, and no slot goes in");
    assert!(node.can.levels.get() <= 2, "{}", node.can.levels.get());
    node.can.is_level_late = false;
    node.go_on_to_slot();
    assert!(node.start_slot(), "it is prepared now");
    node.send_all();
    node.release();
    node.send_all();
    assert_eq!(node.can.sent, [SLOT, A, B, C]);
}

/// A stop takes the place of a prepared frame, and the slot then needs the next one.
#[test]
fn a_stop_waits_for_one_frame_at_most() {
    for put in 0..ROOM {
        for is_prepared in [false, true] {
            let mut node = full_at(put, ANSWERS[0]);
            if is_prepared {
                node.prepare_only();
            }
            let stop = id(7, 0);
            let copies = node.can.copies.get();
            let data = stop.to_le_bytes();
            let (is_kept, _) = node.held.send_stop(Some(&mut node.can), frame(stop, &data));
            assert!(is_kept, "memory for it");
            while node.can.pending_ids().is_empty() {
                assert!(node.move_one(), "the stop gets its place");
            }
            let copies = node.can.copies.get() - copies;
            assert_eq!(copies, if is_prepared { 1 } else { 2 }, "from {put}");
            node.go_on();
            node.send_all();
            let has_slot = node.start_slot();
            assert_eq!(has_slot, is_prepared, "from {put}");
            node.send_all();
            node.release();
            node.send_all();
            let mut expected = [stop, SLOT, A, B, C].to_vec();
            expected.retain(|id| is_prepared || *id != SLOT);
            assert_eq!(node.can.sent, expected, "from {put}");
        }
    }
}

/// Numbers that are the same in each run (xorshift).
struct Random(u32);

impl Random {
    fn below(&mut self, end: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 % end
    }
}

/// Every step at any time, with each answer of the controller. The elements tell when a frame that is still wanted is
/// overwritten.
fn random_steps<const STOP_BUFFER: bool>() {
    for seed in 1..=3000 {
        let mut random = Random(seed * 7919);
        let mut node = Node::<NoAge, STOP_BUFFER>::new(ANSWERS[seed as usize % 2], Hold::new());
        node.can.put = random.below(ROOM as u32) as usize;
        let (mut said, mut is_held, mut stops) = (0, false, 0);
        for _ in 0..120 {
            // the end of an attempt, and the next frame that wins the bus
            match random.below(3) {
                0 if node.can.on_wire.is_some() => node.can.end(random.below(4) > 0),
                1 if node.can.on_wire.is_none() => {
                    node.can.start();
                    let on_wire = node.can.on_wire.as_ref().map(|element| element.id);
                    let is_ordinary = on_wire.is_some_and(|sent| sent > id(5, 0));
                    assert!(!is_ordinary || !is_held, "seed {seed}: {on_wire:?}");
                }
                _ => {}
            }
            node.can.is_level_late = random.below(8) == 0;
            match random.below(11) {
                0 | 1 if !is_held => said += u32::from(node.try_send(id(2, said))),
                2 => {
                    node.change(|hold, fifo| hold.hold(fifo));
                    is_held = true;
                }
                3 if is_held => {
                    node.prepare_only();
                }
                4 if is_held => {
                    let at = Instant::from_micros(1000);
                    node.held.arm_slot(Some(&mut node.can), at);
                }
                5 if is_held && random.below(2) == 0 => {
                    let (is_started, _) = node.held.is_slot_started(Some(&mut node.can));
                    let (is_requested, _) = node.held.request_slot(Some(&mut node.can));
                    assert!(is_requested || !is_started, "seed {seed}");
                    if !is_requested {
                        node.start_slot();
                    }
                    node.go_on_to_slot();
                }
                6 if random.below(4) == 0 => {
                    // one that still waits is the same stop
                    let stop = node.change(|hold, fifo| hold.stop(fifo));
                    if stop == StopState::Idle {
                        stops += u32::from(node.send_stop());
                    }
                }
                7 if is_held && random.below(3) == 0 => {
                    node.release();
                    is_held = false;
                }
                8 => node.can.hardware.write_if_armed(),
                9 => {
                    node.clear_one();
                }
                _ => {
                    node.move_one();
                }
            }
        }
        node.can.is_level_late = false;
        node.release();
        for _ in 0..40 {
            node.on_change();
            if node.can.on_wire.is_some() || node.can.start() {
                node.end();
            }
        }
        let of_level = |from, to| {
            let sent = node.can.sent.iter().copied();
            sent.filter(|sent| (from..to).contains(sent))
                .collect::<Vec<_>>()
        };
        let ordinary: Vec<_> = (0..said).map(|count| id(2, count)).collect();
        assert_eq!(of_level(id(2, 0), id(1, 0)), ordinary, "seed {seed}");
        assert_eq!(
            of_level(id(7, 0), id(6, 0)).len() as u32,
            stops,
            "seed {seed}"
        );
        let slots = of_level(id(6, 0), id(5, 0));
        assert!(slots.is_sorted_by(|a, b| a < b), "seed {seed}: {slots:?}");
    }
}

#[test]
fn random_steps_lose_repeat_and_reorder_nothing() {
    random_steps::<false>();
}

#[test]
fn random_steps_with_a_stop_buffer_lose_repeat_and_reorder_nothing() {
    random_steps::<true>();
}
