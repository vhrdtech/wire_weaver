//! What a firmware writes to send in its slots, compiled here for the book. The server takes [SCHEDULE] with
//! `with_schedule`, and the timer interrupt runs a `SlotInterrupt` over it (`tests/redundant_can` drives both).

use chorus::joint_board::JointBoard;
use chorus_bus_api::Angle;
use ww_chorus::ww_chorus_api::BusBitRates;
use ww_device::Instant;
use ww_device::can::schedule::{FrameFormat, Schedule, Slot, SlotClock};
use ww_si::Micros;

// --8<-- [start:statics]
static CLOCK: SlotClock = SlotClock::new();
static ANGLE: Slot<Angle> = Slot::new(JointBoard::SLOT_JOINT_ANGLE);
pub static SCHEDULE: Schedule =
    Schedule::new(JointBoard::CHORUS_SCHEDULE, &CLOCK, &[&ANGLE]);
// --8<-- [end:statics]

// --8<-- [start:values]
/// At the start, and after each change of the bit rate.
pub fn tell_the_bus(rates: BusBitRates) {
    SCHEDULE.set_bus(rates, FrameFormat::FdSwitched);
}

/// A task that measures just in time: 300 µs before each slot of the angle.
pub async fn measure(read: impl Fn() -> (Angle, Instant)) {
    loop {
        ANGLE.before(Micros::new(300)).await;
        let (angle, measured) = read();
        ANGLE.set(angle, measured);
    }
}
// --8<-- [end:values]

#[test]
fn a_node_that_was_told_its_bus_waits_for_a_cycle() {
    use ww_device::can::schedule::{Cause, Sending};

    tell_the_bus(BusBitRates {
        nominal: ww_si::Fixed::new(500_000),
        data: Some(ww_si::Fixed::new(2_000_000)),
    });
    // no timer interrupt has run yet
    assert_eq!(SCHEDULE.sending(), Sending::Ordinary(Cause::Waiting));
    drop(measure(|| (Angle::new(0), Instant::from_micros(0))));
}
