//! Slots whose frames hardware starts ([CanHold::arm_slot], TR-55): the interrupt comes after the start and counts.

use std::format;

use super::*;

/// The hardware beside the controllers.
#[derive(Default)]
pub(super) struct Hardware {
    /// The buses that have some
    pub(super) on: Cell<[bool; BUSES]>,
    /// Something else took the frame back before its time, as a stop does
    pub(super) is_called_off: Cell<bool>,
    /// Another frame is in the way until then
    is_busy_until: Cell<u64>,
    /// When it starts the frame
    armed: Cell<Option<u64>>,
    /// The times it was given
    times: RefCell<Vec<u64>>,
}

impl Hardware {
    pub(super) fn arm(&self, at: Instant, now: u64) -> Arming {
        let at = at.as_micros();
        let is_armed = self.on.get().contains(&true) && at > now;
        if is_armed && now < self.is_busy_until.get() {
            return Arming::Later;
        }
        self.armed.set(is_armed.then_some(at));
        if is_armed {
            self.times.borrow_mut().push(at);
        }
        if is_armed && self.on.get() == [true; BUSES] {
            Arming::Armed
        } else {
            Arming::Never
        }
    }

    pub(super) fn is_started(&self, now: u64) -> bool {
        !self.is_called_off.get() && self.armed.get().is_some_and(|at| at < now)
    }
}

impl Can {
    /// The interrupt of a slot whose frame the hardware started. The other buses get it now.
    pub(super) fn enter_started(&mut self, frame: TxFrame<'_>, mut started: impl FnMut(usize)) {
        let controllers = Rc::clone(&self.controllers);
        let hardware = &controllers.hardware;
        let at = hardware.armed.take().expect("a frame that was started");
        self.log.borrow_mut().push((at, Did::Slot(frame.data[3])));
        controllers.send();
        for (bus, is_on) in hardware.on.get().into_iter().enumerate() {
            let now = self.now.get();
            if is_on {
                self.now.set(at);
            }
            #[cfg(feature = "slot-servo")]
            self.starts(bus, frame);
            self.now.set(now);
            if !is_on {
                started(bus);
            }
        }
    }
}

/// A node with a value for its first slot, and hardware on these buses. The second slot is empty.
fn rig<K: SlotCounting>(make: Make<K>, on: [bool; BUSES]) -> Rig<K> {
    let rig = Rig::of(make);
    rig.steer(0, 0);
    rig.controllers.hardware.on.set(on);
    rig.angle.set(0x0101, at(EVERY));
    rig
}

fn with_hardware() -> Rig {
    rig(Schedule::new, [true; BUSES])
}

/// When the first slot of the second cycle starts.
fn first() -> u64 {
    EVERY + starts()[0]
}

/// Later than a frame may start.
fn too_late() -> u64 {
    u64::from(LATE_START.get()) + 5
}

#[test]
fn a_late_interrupt_delays_no_slot_that_hardware_starts() {
    for wake_ahead in [0, 30] {
        for late in [0, 1, too_late(), 100] {
            let rig = with_hardware();
            let start = SlotStart {
                wake_ahead: Micros::new(wake_ahead),
                start_ahead: Micros::new(0),
            };
            let mut rig = Rig {
                interrupt: rig.interrupt.with_start(start),
                ..rig
            };
            let did = rig.run(2 * EVERY - 10, late);
            let started: Vec<_> = did
                .into_iter()
                .filter(|(_, did)| matches!(did, Did::Slot(_)))
                .collect();
            let told = format!("{wake_ahead} ahead, {late} late");
            assert_eq!(started.len(), 1, "{told}: once");
            let (time, value) = &started[0];
            assert_eq!(*value, Did::Slot(1), "{told}");
            assert!(time.abs_diff(first()) <= 2, "{told}: {time}");
            assert_eq!(*rig.controllers.hardware.times.borrow(), [*time], "{told}");
            assert_eq!(counts(rig.schedule), [1, 0, 1, 0], "{told}");
        }
    }
}

/// An interrupt that came before the start would take the frame from the hardware.
#[test]
fn the_interrupt_comes_after_the_hardware() {
    let mut rig = with_hardware();
    rig.run(first() - 10, 0);
    let time = rig.controllers.hardware.times.borrow()[0];
    let wake = rig.wake.get();
    assert!(
        (time + 3..time + 10).contains(&wake),
        "{wake}, start {time}"
    );
    // one for something else changes nothing
    rig.now.set(time - 1);
    rig.interrupt.on_interrupt();
    assert_eq!(slots(rig.log.take()), Vec::<u8>::new());
    assert!(rig.wake.get() > time + 2, "{} still", rig.wake.get());
    assert_eq!(slots(rig.run(2 * EVERY - 10, 0)), [1]);
    assert_eq!(counts(rig.schedule), [1, 0, 1, 0]);
}

/// The interrupt starts the frame, and the time tells whether that was late.
#[test]
fn a_frame_taken_from_the_hardware_is_judged_by_the_time() {
    for (late, is_late) in [(0, 0), (too_late(), 1)] {
        let mut rig = with_hardware();
        rig.controllers.hardware.is_called_off.set(true);
        assert_eq!(slots(rig.run(2 * EVERY - 10, late)), [1]);
        assert_eq!(counts(rig.schedule), [1, is_late, 1, 0], "{late}");
    }
}

#[test]
fn only_the_bus_without_hardware_is_late() {
    let mut rig = rig(Schedule::<2, EachSlot<BUSES>>::new_counting, [true, false]);
    assert_eq!(slots(rig.run(2 * EVERY - 10, too_late())), [1]);
    let on = |bus| rig.schedule.late_on(bus).map(|count| count.get());
    assert_eq!([0, 1].map(on), [Some(0), Some(1)]);
    assert_eq!(counts(rig.schedule), [1, 1, 1, 0]);
}

/// The interrupt comes after the block, after the node lost its id, or with a clock that jumped. A frame that the
/// hardware started before that was sent, and any other was not.
#[test]
fn a_frame_that_hardware_started_is_never_skipped() {
    let ends: [fn(&mut Rig); 3] = [
        |rig| {
            rig.now.set(EVERY + u64::from(TABLE.close.get()) + 1);
        },
        |rig| {
            rig.schedule.keep_node(|_| false);
            rig.now.set(first() + 10);
        },
        |rig| {
            // before the interrupt of the slot is due
            rig.now.set(rig.now.get().max(first()) + 2);
            rig.steer(rig.now.get(), 5_000_000);
        },
    ];
    for (n, end) in ends.into_iter().enumerate() {
        for is_called_off in [false, true] {
            let mut rig = with_hardware();
            rig.run(first() - 10, 0);
            rig.controllers.hardware.is_called_off.set(is_called_off);
            end(&mut rig);
            rig.interrupt.on_interrupt();
            assert_eq!(slots(rig.log.take()), Vec::<u8>::new(), "end {n}");
            let [sent, late, _, skipped] = counts(rig.schedule);
            let expected = if is_called_off { [0, 0] } else { [1, 0] };
            assert_eq!([sent, late], expected, "end {n}");
            assert!(skipped >= u32::from(is_called_off), "end {n}");
        }
    }
}

/// The second slot is prepared while the frame of the first one is on the wire. What became of that one is read later
/// when there is no time for both, and the hardware starts both slots.
#[test]
fn the_counts_of_a_slot_do_not_delay_the_next_one() {
    let [first, second] = starts();
    let gap = second - first;
    // due before the interrupt of the first slot, and some time after it
    for lead in [gap, gap - 60] {
        let rig = rig(Schedule::<2, EachSlot<BUSES>>::new_counting, [true; BUSES]);
        let mut rig = Rig {
            interrupt: rig.interrupt.with_lead(Micros::new(lead as u32)),
            ..rig
        };
        rig.kept.set(0x0202, at(EVERY));
        // both together take longer than there is between the slots
        rig.controllers.prepares.set(gap / 2);
        rig.controllers.looks.set(gap / 8);
        assert_eq!(slots(rig.run(2 * EVERY - 10, 0)), [1, 2], "lead {lead}");
        let times = rig.controllers.hardware.times.borrow();
        assert_eq!(*times, [first, second].map(|slot| EVERY + slot), "{lead}");
        assert_eq!(counts(rig.schedule), [2, 0, 0, 0], "lead {lead}");
    }
}

/// The counts are read after the next frame was prepared then, and don't say on which side of the slot the stop was. It
/// may have delayed both.
#[test]
fn a_stop_that_is_counted_late_is_beside_both_slots() {
    let [first, second] = starts();
    let gap = second - first;
    let rig = rig(Schedule::<2, EachSlot<BUSES>>::new_counting, [true; BUSES]);
    let mut rig = Rig {
        interrupt: rig.interrupt.with_lead(Micros::new((gap - 60) as u32)),
        ..rig
    };
    rig.kept.set(0x0202, at(EVERY));
    rig.controllers.looks.set(gap / 8);
    rig.run(EVERY + first - 10, 0);
    rig.controllers.stop();
    rig.run(2 * EVERY + 10, 0);
    assert_eq!(troubles(&rig), [[0, 1]; 2]);
}

/// Another frame is in the way when the frame of the slot is prepared. The interrupt before the slot asks again, and
/// starts the frame itself when that one is still there.
#[test]
fn a_frame_is_armed_once_the_way_is_free() {
    const WAKE: u64 = 30;
    for (is_busy_for, is_armed) in [(WAKE + 10, true), (0, false)] {
        let rig = with_hardware();
        let start = SlotStart {
            wake_ahead: Micros::new(WAKE as u32),
            start_ahead: Micros::new(0),
        };
        let mut rig = Rig {
            interrupt: rig.interrupt.with_start(start),
            ..rig
        };
        // the wait for the start reads the time until it is over
        rig.reads.set(1);
        let hardware = &rig.controllers.hardware;
        hardware.is_busy_until.set(first() - is_busy_for);
        assert_eq!(slots(rig.run(2 * EVERY - 10, 0)), [1], "{is_busy_for}");
        let times = rig.controllers.hardware.times.borrow();
        assert_eq!(times.len(), usize::from(is_armed), "{is_busy_for}");
        assert_eq!(counts(rig.schedule), [1, 0, 1, 0], "{is_busy_for}");
    }
}
