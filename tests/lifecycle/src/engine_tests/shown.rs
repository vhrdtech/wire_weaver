use super::*;

const OUTPUT: Place = place(2);

/// A device with its table of holds, one host connected.
fn device_and_holds() -> (Device<NoTimed>, &'static TestHolds) {
    let holds = new_holds();
    let (wire, clock) = (SharedWire::default(), HandClock::new());
    let server = bare_server(&wire, &clock).with_lifecycle(holds);
    let device = Device::new(server, Board::new(holds.gate()), wire, clock);
    let mut device = device.on_the_medium();
    device.connect(1);
    (device, holds)
}

fn take_for(token: u64, ms: u32) -> HoldOp<'static> {
    HoldOp::Take {
        token: HoldToken::from_random(token),
        time: Some(Millis::new(UNib32(ms))),
        who: "bench",
    }
}

#[test]
fn a_chosen_time_is_for_a_program_that_asks_for_none() {
    let (mut device, holds) = device_and_holds();
    let own = device.describe(1, OUTPUT_AT).terms.unwrap().time;
    assert!(holds.set_time(OUTPUT, Some(Millis::new(700))));
    let told = device.describe(1, OUTPUT_AT).terms.unwrap();
    assert_eq!(told.time, Millis::new(UNib32(700)));
    assert_eq!(device.take(1, OUTPUT_AT, A, "bench").granted(), 700);
    device.advance(699);
    assert!(device.feed(1, OUTPUT_AT, A).held());
    device.advance(700);
    assert_eq!(device.feed(1, OUTPUT_AT, A).ended_by(), HoldEvent::Lost);
    // one that asks gets its own
    assert_eq!(device.hold(1, OUTPUT_AT, &take_for(A, 900)).granted(), 900);
    device.end(1, OUTPUT_AT, A, HoldEnd::Closed).ended_by();

    assert!(holds.set_time(OUTPUT, None));
    assert_eq!(device.describe(1, OUTPUT_AT).terms.unwrap().time, own);
    assert_eq!(device.take(1, OUTPUT_AT, A, "bench").granted(), own.get().0);
}

#[test]
fn a_chosen_time_leaves_an_open_hold_as_it_was_granted() {
    let (mut device, holds) = device_and_holds();
    let granted = device.take(1, OUTPUT_AT, A, "bench").granted();
    holds.set_time(OUTPUT, Some(Millis::new(100)));
    device.advance(u64::from(granted) - 1);
    assert!(device.feed(1, OUTPUT_AT, A).held());
    assert_eq!(device.take(1, OUTPUT_AT, A, "bench").granted(), 100);
}

#[test]
fn a_chosen_time_stays_within_the_limits_of_the_api() {
    let (mut device, holds) = device_and_holds();
    let time_max = device.describe(1, OUTPUT_AT).terms.unwrap().time_max;
    for (chosen, granted) in [(u32::MAX, time_max.get().0), (0, 10), (1, 10)] {
        holds.set_time(OUTPUT, Some(Millis::new(chosen)));
        let told = device.describe(1, OUTPUT_AT).terms.unwrap().time;
        assert_eq!(told.get().0, granted, "{chosen}");
        assert_eq!(device.take(1, OUTPUT_AT, A, "bench").granted(), granted);
        device.end(1, OUTPUT_AT, A, HoldEnd::Closed).ended_by();
    }
    assert!(!holds.set_time(place(31), None), "no such place");
}

#[test]
fn keep_going_counts_for_an_open_hold_too() {
    let (mut device, holds) = device_and_holds();
    device.take(1, OUTPUT_AT, A, "bench").granted();
    holds.set_without_host(OUTPUT, WithoutHost::KeepGoing);
    device.advance(2000);
    assert!(device.board.writes().is_empty());

    device.take(1, OUTPUT_AT, A, "bench").granted();
    holds.set_without_host(OUTPUT, WithoutHost::Stop);
    device.advance(2000);
    assert_eq!(device.board.writes(), ["set [1, 0, 0]=0"]);
}
