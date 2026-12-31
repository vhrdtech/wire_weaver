//! The start offset that sets itself, against controllers whose frames start some time after they are requested.

use std::collections::VecDeque;

use super::*;
use crate::can::TxStamp;
use crate::can::hold::{SLOT_MARKS, SLOT_STAMPS};

/// How long before a slot its interrupt comes.
const WAKE: u32 = 40;
/// The rig's clock goes on by that each time it is read: a request comes so long after the end of the wait.
const READ: u64 = 1;
/// The slots in a row before the value goes up.
const WINDOW: u64 = 32;

/// When the frames of slots start on the wire.
#[derive(Default)]
pub(super) struct Wire {
    /// From the request to the start on an idle bus, in µs
    takes: Cell<[u64; BUSES]>,
    /// How long a frame is on the wire, in µs. Its stamp comes at the end.
    lasts: Cell<u64>,
    /// How much longer the next frames wait for others: one entry for each, the last one first
    busy: RefCell<Vec<u64>>,
    /// The oldest first
    stamps: RefCell<[VecDeque<TxStamp>; BUSES]>,
    /// Each start, with its bus
    started: RefCell<Vec<(usize, u64)>>,
}

impl Wire {
    /// From now on a frame starts `micros` after its request on every bus.
    pub(super) fn takes_on_each(&self, micros: u64) {
        self.takes.set([micros; BUSES]);
    }

    pub(super) fn take(&self, bus: usize, now: u64) -> Option<TxStamp> {
        let mut stamps = self.stamps.borrow_mut();
        let has_ended = |stamp: &TxStamp| stamp.started.as_micros() + self.lasts.get() <= now;
        if !stamps[bus].front().is_some_and(has_ended) {
            return None;
        }
        stamps[bus].pop_front()
    }
}

impl Can {
    /// The frame of a slot is requested on `bus` now.
    pub(super) fn starts(&self, bus: usize, frame: TxFrame<'_>) {
        let wire = &self.controllers.wire;
        let last_bus = bus == BUSES - 1;
        let mut busy = wire.busy.borrow_mut();
        let waits = match last_bus {
            true => busy.pop(),
            false => busy.last().copied(),
        };
        if self.controllers.fates.get()[bus] != Fate::Sent {
            return;
        }
        let started = self.now.get() + wire.takes.get()[bus] + waits.unwrap_or(0);
        wire.started.borrow_mut().push((bus, started));
        let Some(mark) = frame.mark else {
            return;
        };
        let mut stamps = wire.stamps.borrow_mut();
        // as a driver does
        if stamps[bus].len() == SLOT_STAMPS {
            stamps[bus].pop_front();
        }
        stamps[bus].push_back(TxStamp {
            mark,
            started: Instant::from_micros(started),
        });
    }
}

/// A node with one slot, whose frames start `takes` µs after the request on each bus.
fn node(start_ahead: u32, takes: [u64; BUSES]) -> Rig {
    let rig = without_values(start_ahead, takes);
    // this one goes out in each cycle, also without a new value
    rig.kept.set(0x0202, at(EVERY));
    rig
}

/// [node], whose slots are all empty.
fn without_values(start_ahead: u32, takes: [u64; BUSES]) -> Rig {
    let rig = Rig::with_time();
    let rig = Rig {
        interrupt: rig.interrupt.with_start(SlotStart {
            wake_ahead: Micros::new(WAKE),
            start_ahead: Micros::new(start_ahead),
        }),
        ..rig
    };
    rig.reads.set(READ);
    rig.controllers.wire.takes.set(takes);
    rig
}

impl Rig {
    /// When the cycle ends that the next interrupt is in, by a time that is `off` µs more than the node's own one.
    fn end(&self, off: u64) -> u64 {
        // one that comes about at its end is for the next cycle
        (self.wake.get() + off + 20).next_multiple_of(EVERY) - off
    }

    /// Runs `cycles` cycles by a time that is `off` µs more than the node's own one, each interrupt `late` µs late.
    fn cycles(&mut self, cycles: u64, off: u64, late: u64) {
        for _ in 0..cycles {
            self.steer(self.now.get(), off);
            self.run(self.end(off) - 10, late);
        }
    }

    /// [Self::cycles], and how far each slot was off on each bus, in µs.
    fn errors(&mut self, cycles: u64, off: u64, late: u64) -> Vec<[i64; BUSES]> {
        self.cycles(cycles, off, late);
        let started = self.controllers.wire.started.take();
        let slot = starts()[1] as i64;
        let error = |(_, at): &(usize, u64)| ((at + off) % EVERY) as i64 - slot;
        let (slots, rest) = started.as_chunks::<BUSES>();
        assert!(rest.is_empty(), "each slot starts on all buses");
        slots
            .iter()
            .map(|on| {
                assert!(on.iter().map(|(bus, _)| *bus).eq(0..BUSES));
                [error(&on[0]), error(&on[1])]
            })
            .collect()
    }

    /// The present value of each bus, in µs.
    fn ahead(&self) -> [Option<u32>; BUSES] {
        std::array::from_fn(|bus| self.schedule.start_ahead_on(bus).map(|ahead| ahead.get()))
    }
}

/// The interrupt is later than a slot may be. The frames still start on time, and the stamps say how long before the slot
/// the hardware has to begin.
#[test]
fn a_start_by_hardware_is_measured_from_its_own_time() {
    let mut rig = node(0, [2, 2]);
    rig.controllers.hardware.on.set([true; BUSES]);
    let late = u64::from(LATE_START.get()) + 20;
    rig.cycles(3 * WINDOW, 0, late);
    assert_eq!(rig.ahead(), [Some(2); BUSES]);
    rig.controllers.wire.started.take();
    assert_eq!(rig.errors(10, 0, late), [[0; BUSES]; 10]);
    assert_eq!(counts(rig.schedule)[1], 0, "none is late");
}

/// A frame that the hardware can't take starts as punctually as if there were no hardware.
#[test]
fn the_cpu_and_the_hardware_have_values_of_their_own() {
    let mut rig = settled();
    for _ in 0..2 {
        rig.controllers.hardware.on.set([true; BUSES]);
        rig.controllers.wire.takes_on_each(2);
        rig.cycles(3 * WINDOW, 0, 0);
        assert_eq!(rig.ahead(), [Some(2); BUSES], "the hardware");
        rig.controllers.wire.started.take();
        rig.controllers.hardware.on.set([false; BUSES]);
        rig.controllers.wire.takes_on_each(12);
        assert_eq!(rig.errors(10, 0, 0), [[0; BUSES]; 10], "the CPU");
        assert_eq!(rig.ahead(), [Some(13); BUSES], "the CPU");
    }
}

/// Settled on a bus where a frame starts 12 µs after its request.
fn settled() -> Rig {
    let mut rig = node(0, [12, 12]);
    rig.errors(20 * WINDOW, 0, 0);
    assert_eq!(rig.ahead(), [Some(13); 2]);
    rig
}

#[test]
fn a_board_that_starts_late_settles_on_its_slot() {
    let mut rig = node(0, [12, 12]);
    assert_eq!(rig.ahead(), [None; 2]);
    let errors = rig.errors(20 * WINDOW, 0, 0);
    let late = 12 + READ as i64;
    assert_eq!(errors.first(), Some(&[late; 2]));
    assert_eq!(errors.last(), Some(&[0; 2]));
    for pair in errors.windows(2) {
        let step = pair[0][0] - pair[1][0];
        assert!((0..=1).contains(&step), "{pair:?}");
    }
    // each value holds for a whole window at least
    for error in 1..=late {
        let slots = errors.iter().filter(|on| on[0] == error).count() as u64;
        assert!((WINDOW..=WINDOW + 1).contains(&slots), "{slots} at {error}");
    }
    assert_eq!(rig.ahead(), [Some(13); 2]);
}

/// The second slot is prepared right after the first one was sent, whose frame is on the wire then.
#[test]
fn slots_as_close_as_the_lead_settle() {
    let [first, second] = starts();
    let lead = Micros::new((second - first) as u32);
    for has_second in [false, true] {
        let rig = without_values(0, [12, 12]);
        let mut rig = Rig {
            interrupt: rig.interrupt.with_lead(lead),
            ..rig
        };
        let lasts = 139;
        assert!(lasts < second - first);
        rig.controllers.wire.lasts.set(lasts);
        if has_second {
            rig.kept.set(0x0202, at(EVERY));
        }
        // 13 steps of 32 slots, of which a cycle has one or two
        let windows = if has_second { 7 } else { 14 };
        for _ in 0..windows * WINDOW {
            // it goes out once for each new value
            rig.angle.set(0x0101, at(rig.now.get()));
            rig.cycles(1, 0, 0);
        }
        assert_eq!(rig.ahead(), [Some(13); 2], "{has_second}");
        let started = rig.controllers.wire.started.take();
        let mut last = started.iter().rev().take(BUSES);
        let slot = if has_second { second } else { first };
        assert!(last.all(|(_, at)| at % EVERY == slot), "{has_second}");
    }
}

#[test]
fn a_busy_bus_does_not_pull_it() {
    let mut rig = settled();
    // the frames wait for the rest of others, sometimes only a few µs
    let waits = (0..10 * WINDOW).map(|n| n * 37 % 230);
    rig.controllers.wire.busy.replace(waits.collect());
    let errors = rig.errors(10 * WINDOW, 0, 0);
    assert!(errors.iter().any(|on| on[0] > 200), "a busy bus");
    assert!(errors.iter().all(|on| on[0] >= 0), "none too early");
    assert_eq!(rig.ahead(), [Some(13); 2]);
    // now and then a free bus is enough
    let waits = (0..4 * WINDOW).map(|n| if n % 8 == 0 { 0 } else { 5 });
    rig.controllers.wire.busy.replace(waits.collect());
    rig.errors(4 * WINDOW, 0, 0);
    assert_eq!(rig.ahead(), [Some(13); 2]);
    let errors = rig.errors(WINDOW, 0, 0);
    assert!(errors.iter().all(|on| *on == [0; 2]), "{errors:?}");
}

#[test]
fn a_frame_before_its_slot_steps_back_at_once() {
    let mut rig = node(20, [12, 12]);
    let errors = rig.errors(4 * WINDOW, 0, 0);
    assert_eq!(errors[0], [13 - 20; 2]);
    assert!(errors[1..].iter().all(|on| *on == [0; 2]), "{errors:?}");
    // the way to the bus got shorter
    rig.controllers.wire.takes.set([5, 5]);
    let errors = rig.errors(WINDOW, 0, 0);
    assert_eq!(errors[0], [5 - 12; 2]);
    assert!(errors[1..].iter().all(|on| *on == [0; 2]), "{errors:?}");
}

#[test]
fn each_bus_has_a_value_of_its_own() {
    // the second bus is told 4 µs after the first one
    let mut rig = node(0, [12, 12]);
    rig.controllers.requests.set(Some([0, 4]));
    // its clock is read once in between
    let gap = 4 + READ as i64;
    let errors = rig.errors(25 * WINDOW, 0, 0);
    assert_eq!(rig.ahead(), [Some(13), Some(13 + gap as u32)]);
    assert_eq!(errors.last(), Some(&[0, gap]));
    // the one that takes less sets the start of both
    rig.controllers.wire.takes.set([12, 2]);
    let errors = rig.errors(WINDOW, 0, 0);
    assert_eq!(errors[0], [0, gap - 10]);
    let ahead = 13 + gap - 10;
    assert_eq!(rig.ahead(), [Some(13), Some(ahead as u32)]);
    assert!(errors[1..].iter().all(|on| *on == [13 - ahead, 0]));
}

#[test]
fn without_timestamps_the_start_stays() {
    // neither bus sends the frames
    let mut rig = node(7, [12, 12]);
    rig.controllers.fates.set([Fate::Waits; 2]);
    rig.cycles(3 * WINDOW, 0, 0);
    assert_eq!(rig.ahead(), [None; 2]);
    // the first one sends them, and the second one may be as fast as the firmware says
    rig.controllers.fates.set([Fate::Sent, Fate::Waits]);
    rig.cycles(10 * WINDOW, 0, 0);
    assert_eq!(rig.ahead(), [Some(13), None]);
    let started = rig.controllers.wire.started.take();
    let slot = starts()[1];
    assert!(started.iter().all(|(_, at)| at % EVERY == slot + 13 - 7));
}

#[test]
fn it_stays_within_the_time_of_the_wait() {
    // longer than the interrupt comes before the slot
    let mut rig = node(0, [60, 60]);
    let errors = rig.errors(5 * WINDOW, 0, 0);
    assert!(errors.iter().all(|on| *on == [61; 2]));
    assert_eq!(rig.ahead(), [Some(0); 2]);
    // an interrupt that comes too late to wait tells nothing of the board
    let mut rig = settled();
    let errors = rig.errors(5 * WINDOW, 0, u64::from(WAKE) - 5);
    assert!(errors.iter().all(|on| on[0] > 0), "{errors:?}");
    assert_eq!(rig.ahead(), [Some(13); 2]);
}

#[test]
fn a_jump_of_the_clock_changes_nothing() {
    let mut rig = settled();
    let mut before = 0;
    // further than what the clock makes up for slowly
    for off in [1_003_000, 2_009_000, 1] {
        // the frame of a slot is prepared, and goes out by the time before
        rig.steer(rig.now.get(), before);
        let slot = rig.end(before) - EVERY + starts()[1];
        rig.run(slot - 100, 0);
        let errors = rig.errors(3 * WINDOW, off, 0);
        assert!(errors.len() as u64 > 2 * WINDOW, "{}", errors.len());
        assert_ne!(errors[0], [0; 2], "{off}");
        assert!(
            errors[1..].iter().all(|on| *on == [0; 2]),
            "{off}: {errors:?}"
        );
        assert_eq!(rig.ahead(), [Some(13); 2], "{off}");
        before = off;
    }
}

#[test]
fn an_old_stamp_says_nothing() {
    let mut rig = settled();
    // it came after the last look, and the frames since then don't go out
    let old = TxStamp {
        mark: SLOT_MARKS | 1,
        started: at(0),
    };
    rig.controllers.fates.set([Fate::Waits; 2]);
    let olds = std::array::from_fn(|_| VecDeque::from([old]));
    rig.controllers.wire.stamps.replace(olds);
    rig.errors(2, 0, 0);
    assert_eq!(rig.ahead(), [Some(13); 2]);
    let stamps = rig.controllers.wire.stamps.take();
    assert!(stamps.iter().all(VecDeque::is_empty), "{stamps:?}");
}

#[test]
fn the_frames_of_slots_have_marks_only_with_a_wait() {
    let mark = |start| {
        let mark = super::super::servo::Servo::mark::<Can>(start, 63);
        mark.map(|mark| mark - SLOT_MARKS)
    };
    let waits = SlotStart {
        wake_ahead: Micros::new(WAKE),
        ..SlotStart::AT_SLOT
    };
    assert_eq!((mark(waits), mark(SlotStart::AT_SLOT)), (Some(63), None));
}
