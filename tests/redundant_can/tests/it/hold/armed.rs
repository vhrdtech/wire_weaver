//! Slots whose frames hardware starts ([CanHold::arm_slot], TR-55). The hardware may do so at any moment, before a stop,
//! the close or the interrupt of the slot or after them: a frame goes out once or not at all, and is counted so.

use ww_device::Instant;

use super::*;

const FRAME: [u8; 8] = [9; 8];

/// When the hardware is to start a frame. The tests call it themselves.
const AT: Instant = Instant::from_micros(1_000);

fn hardware(driver: Driver) -> HoldDriver {
    HoldDriver::new(driver).with_slot_hardware()
}

fn hardware_and_stop_buffer(driver: Driver) -> HoldDriver<true> {
    HoldDriver::with_stop_buffer(driver).with_slot_hardware()
}

/// A node during a hold, whose frame waits for the hardware.
fn armed<const STOP_BUFFER: bool>(hold: fn(Driver) -> HoldDriver<STOP_BUFFER>) -> Rig<STOP_BUFFER> {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    let node = bus.attach(NodeConfig {
        stop_buffer: STOP_BUFFER,
        ..NodeConfig::default()
    });
    let hold = hold(Driver::new(node.clone()));
    let mut rig = Rig::with(bus, node, hold);
    rig.hold.hold();
    rig.hold.prepare_slot(slot_frame(&FRAME));
    assert_eq!(rig.hold.arm_slot(AT), Arming::Armed);
    assert_eq!(rig.hold.armed(), Some(AT));
    rig
}

fn counts<const STOP_BUFFER: bool>(rig: &mut Rig<STOP_BUFFER>) -> [u32; 3] {
    let slots = CanHold::slots(&mut rig.hold, 0);
    [slots.sent, slots.dropped, slots.stops].map(|count| count.get())
}

#[tokio::test(start_paused = true)]
async fn a_frame_that_hardware_started_goes_out_once() {
    run(async {
        for wait in [us(0), us(20), ms(1)] {
            let mut rig = armed(hardware);
            assert!(rig.hold.start_armed());
            rig.bus.sleep(wait).await;
            // the interrupt of the slot comes after the start
            let mut told = Vec::new();
            (rig.hold).start_slot_on_each(slot_frame(&FRAME), |bus| told.push(bus));
            assert_eq!(told, [0; 0], "the hardware was in time");
            rig.bus.sleep(ms(1)).await;
            rig.hold.release();
            rig.settle().await;
            assert_eq!(rig.frames(), [9], "{wait:?}");
            assert_eq!(counts(&mut rig), [1, 0, 0]);
        }
    })
    .await;
}

/// The interrupt finds that the hardware did nothing, and starts the frame itself. From then on the hardware does not.
#[tokio::test(start_paused = true)]
async fn a_frame_that_hardware_did_not_start_is_started_by_the_interrupt() {
    run(async {
        let mut rig = armed(hardware);
        let mut told = Vec::new();
        (rig.hold).start_slot_on_each(slot_frame(&FRAME), |bus| told.push(bus));
        assert_eq!(told, [0]);
        assert!(!rig.hold.start_armed(), "it was stopped");
        rig.bus.sleep(ms(1)).await;
        rig.hold.release();
        rig.settle().await;
        assert_eq!(rig.frames(), [9]);
        assert_eq!(counts(&mut rig), [1, 0, 0]);
    })
    .await;
}

/// The stop comes before the hardware's time, at it, with the frame on the wire and after it.
async fn a_stop_at<const STOP_BUFFER: bool>(
    hold: fn(Driver) -> HoldDriver<STOP_BUFFER>,
    is_first: bool,
    distance: Duration,
) {
    let told = format!("buffer {STOP_BUFFER}, stop first {is_first}, {distance:?}");
    let mut rig = armed(hold);
    if is_first {
        assert!(rig.stop(7), "{told}");
        assert_eq!(rig.hold.armed(), Some(AT), "{told}: again, after the stop");
        rig.bus.sleep(distance).await;
        assert!(rig.hold.start_armed(), "{told}");
    } else {
        assert!(rig.hold.start_armed(), "{told}");
        rig.bus.sleep(distance).await;
        assert!(rig.stop(7), "{told}");
    }
    rig.bus.sleep(us(5)).await;
    rig.hold.start_slot(slot_frame(&FRAME));
    rig.bus.sleep(ms(1)).await;
    rig.hold.release();
    rig.settle().await;
    let mut frames = rig.frames();
    if is_first {
        assert_eq!(frames, [7, 9], "{told}");
    }
    frames.sort_unstable();
    assert_eq!(frames, [7, 9], "{told}");
    assert_eq!(counts(&mut rig), [1, 0, 1], "{told}");
}

#[tokio::test(start_paused = true)]
async fn a_stop_around_an_armed_start_loses_and_repeats_nothing() {
    run(async {
        for is_first in [false, true] {
            for distance in (0..200).step_by(5).map(us) {
                a_stop_at(hardware, is_first, distance).await;
                a_stop_at(hardware_and_stop_buffer, is_first, distance).await;
            }
        }
    })
    .await;
}

/// What ends the slots of a node ends the hardware's start too, and the frame isn't sent or counted.
#[tokio::test(start_paused = true)]
async fn nothing_starts_after_the_block() {
    let ends: [fn(&mut Rig); 5] = [
        |rig| rig.hold.close(),
        |rig| rig.hold.release(),
        |rig| rig.hold.cancel_waiting(),
        |rig| rig.hold.reset(),
        |rig| rig.node.force_bus_off(),
    ];
    run(async {
        for (n, end) in ends.into_iter().enumerate() {
            let mut rig = armed(hardware);
            end(&mut rig);
            assert!(!rig.hold.start_armed(), "end {n}");
            assert_eq!(rig.hold.armed(), None, "end {n}");
            rig.hold.release();
            rig.bus.sleep(ms(20)).await;
            assert_eq!(rig.frames(), [0; 0], "end {n}");
            assert_eq!(counts(&mut rig), [0, 0, 0], "end {n}");
        }
    })
    .await;
}

/// The hardware was faster than what ends the slots. The interrupt, which comes even later, sends no second frame.
#[tokio::test(start_paused = true)]
async fn a_frame_started_just_before_the_end_is_counted_once() {
    let ends: [fn(&mut Rig); 3] = [
        |rig| rig.hold.close(),
        |rig| rig.hold.cancel_waiting(),
        |rig| rig.hold.reset(),
    ];
    run(async {
        for (n, end) in ends.into_iter().enumerate() {
            let mut rig = armed(hardware);
            assert!(rig.hold.start_armed());
            // on the wire
            rig.bus.sleep(us(20)).await;
            end(&mut rig);
            if n > 0 {
                rig.hold.start_slot(slot_frame(&FRAME));
            }
            rig.bus.sleep(ms(1)).await;
            rig.hold.release();
            rig.settle().await;
            // a reset takes the frame off the wire
            let is_sent = n < 2;
            let frames = rig.frames();
            assert_eq!(frames, if is_sent { &[9][..] } else { &[] }, "end {n}");
            let counted = [u32::from(is_sent), u32::from(!is_sent), 0];
            assert_eq!(counts(&mut rig), counted, "end {n}");
        }
    })
    .await;
}

/// One bus has such hardware and the other one doesn't: the interrupt starts the frame there, and tells of that one alone.
#[tokio::test(start_paused = true)]
async fn each_bus_is_started_by_its_hardware_or_by_the_interrupt() {
    run(async {
        for both in [false, true] {
            let (world, rigs, can) = with_slots::<2>();
            for rig in &rigs[..if both { 2 } else { 1 }] {
                let _same_node = rig.hold.clone().with_slot_hardware();
            }
            let mut hold = &can;
            hold.hold();
            hold.prepare_slot(slot_frame(&FRAME));
            let expected = if both { Arming::Armed } else { Arming::Never };
            assert_eq!(hold.arm_slot(AT), expected, "for all buses only");
            assert_eq!(rigs[0].hold.armed(), Some(AT));
            for rig in &rigs {
                rig.hold.start_armed();
            }
            assert!(hold.is_slot_started());
            let mut told = Vec::new();
            hold.start_slot_on_each(slot_frame(&FRAME), |bus| told.push(bus));
            assert_eq!(told, if both { &[][..] } else { &[1] });
            world.sleep(ms(1)).await;
            hold.release();
            world.settle().await;
            for (bus, rig) in rigs.iter().enumerate() {
                assert_eq!(rig.frames(), [9], "bus {bus}");
                let slots = hold.slots(bus);
                assert_eq!((slots.sent.get(), slots.dropped.get()), (1, 0));
            }
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn random_holds_with_hardware_lose_repeat_and_reorder_nothing() {
    run(async {
        for seed in 300..340 {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            random_holds::<CanFraming, false>(seed, Driver::new, hardware, bus).await;
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn random_holds_with_hardware_and_a_stop_buffer_lose_repeat_and_reorder_nothing() {
    run(async {
        for seed in 400..440 {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let hold = hardware_and_stop_buffer;
            random_holds::<CanFraming, true>(seed, Driver::new, hold, bus).await;
        }
    })
    .await;
}
