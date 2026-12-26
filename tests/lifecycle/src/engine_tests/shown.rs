use super::*;
use ww_device::lifecycle::LastAction;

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

/// The open holds: place, name and hold time.
fn open(holds: &TestHolds) -> Vec<(Place, String, u32)> {
    let holds = holds.open_holds();
    holds
        .map(|hold| (hold.place, hold.who.as_str().into(), hold.time.get()))
        .collect()
}

#[test]
fn every_open_hold_is_listed_with_its_holder() {
    let (mut device, holds) = device_and_holds();
    device.connect(2);
    assert_eq!(open(holds), []);
    device.hold(1, OUTPUT_AT, &take_for(A, 900)).granted();
    let motor = device.take(2, MOTOR_AT, B, "a longer näme").granted();
    let motor = (MOTOR, "a longer näme".into(), motor);
    assert_eq!(
        open(holds),
        [motor.clone(), (OUTPUT, "bench".into(), 900)],
        "by their places"
    );
    device.end(1, OUTPUT_AT, A, HoldEnd::Closed).ended_by();
    assert_eq!(open(holds), [motor]);
    device.go_down(GoingDown::Reboot);
    assert_eq!(open(holds), []);
}

/// 16 bytes, and the last character is two of them.
#[test]
fn a_long_name_is_cut_at_a_character() {
    let (mut device, holds) = device_and_holds();
    device.take(1, OUTPUT_AT, A, "fifteen letterséé").granted();
    assert_eq!(open(holds)[0].1, "fifteen letters");
}

#[test]
fn a_sign_of_life_or_a_step_changes_no_list() {
    let (mut device, holds) = device_and_holds();
    device.take(1, MOTOR_AT, A, "bench").granted();
    let taken = holds.open_changes();
    for _ in 0..5 {
        device.advance(100);
        assert!(device.feed(1, MOTOR_AT, A).held());
    }
    assert_eq!(holds.open_changes(), taken);
    device.board.steps.extend([Step::Again(Millis::new(20)); 3]);
    device.end(1, MOTOR_AT, A, HoldEnd::Closed).ended_by();
    let ended = holds.open_changes();
    assert_ne!(ended, taken);
    for _ in 0..4 {
        device.advance(20);
    }
    // all but the value for a loss
    assert_eq!(device.board.writes(), MOTOR_LOST[..2]);
    assert_eq!(holds.open_changes(), ended);
}

/// `text` has the token in none of the ways a number is written.
#[track_caller]
fn has_no_token(text: &str) {
    for token in [format!("{A}"), format!("{A:x}"), format!("{A:X}")] {
        assert!(!text.contains(&token), "{text}");
    }
}

#[test]
fn what_is_shown_has_no_token() {
    let (mut device, holds) = device_and_holds();
    device.take(1, OUTPUT_AT, A, "bench").granted();
    let shown: Vec<_> = holds.open_holds().collect();
    assert_eq!(shown.len(), 1);
    has_no_token(&format!("{shown:?}"));
    device.end(1, OUTPUT_AT, A, HoldEnd::Closed).ended_by();
    has_no_token(&format!("{:?}", last(&device, holds)));
}

fn last(device: &Device<NoTimed>, holds: &TestHolds) -> LastAction {
    let last = holds.last_action(device.clock.now());
    last.expect("the device did something")
}

/// Event, level, holder's name, whether it is over, whether the outputs stayed.
fn told(last: &LastAction) -> (HoldEvent, Option<Place>, &str, bool, bool) {
    let is_over = last.progress != HoldProgress::Acting;
    (
        last.event,
        last.place,
        last.who.as_str(),
        is_over,
        last.kept,
    )
}

#[test]
fn the_last_action_is_that_of_any_level() {
    let (mut device, holds) = device_and_holds();
    device.connect(2);
    assert_eq!(holds.last_action(device.clock.now()), None);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.take(2, OUTPUT_AT, B, "other").granted();
    assert_eq!(holds.last_action(device.clock.now()), None);

    device.end(2, OUTPUT_AT, B, HoldEnd::Closed).ended_by();
    let closed = last(&device, holds);
    let of_output = (HoldEvent::Closed, Some(OUTPUT), "other", true, false);
    assert_eq!(told(&closed), of_output);

    device.advance(500);
    let lost = last(&device, holds);
    let of_motor = (HoldEvent::Lost, Some(MOTOR), "bench", true, false);
    assert_eq!(told(&lost), of_motor, "with the bridge under it");
    device.advance(1234);
    assert_eq!(last(&device, holds).ago, Millis::new(1234));
    // a new hold leaves it
    device.take(1, MOTOR_AT, A, "bench").granted();
    assert_eq!(told(&last(&device, holds)), of_motor);

    device.go_down(GoingDown::Reboot);
    let down = last(&device, holds);
    assert_eq!(told(&down), (HoldEvent::GoingDown, None, "", true, false));
}

#[test]
fn a_start_is_an_action_of_the_whole_device() {
    let (mut device, holds) = device_and_holds();
    device.start(Start {
        cause: ResetCause::Software,
        was_held: false,
    });
    let start = last(&device, holds);
    assert_eq!(told(&start), (HoldEvent::Start, None, "", true, false));
    assert_eq!(start.failed.get().0, 0);
}

#[test]
fn a_loss_that_keeps_the_outputs_is_told_as_one() {
    let (mut device, holds) = device_and_holds();
    holds.set_without_host(OUTPUT, WithoutHost::KeepGoing);
    device.take(1, OUTPUT_AT, A, "bench").granted();
    device.advance(2000);
    let kept = last(&device, holds);
    let of_output = (HoldEvent::Lost, Some(OUTPUT), "bench", true, true);
    assert_eq!(told(&kept), of_output);

    device.take(1, OUTPUT_AT, A, "bench").granted();
    device.end(1, OUTPUT_AT, A, HoldEnd::Leave).ended_by();
    let left = last(&device, holds);
    let of_output = (HoldEvent::Left, Some(OUTPUT), "bench", true, true);
    assert_eq!(told(&left), of_output);
}

/// One program is gone: its motor stops, its output stays on.
#[test]
fn of_two_losses_at_once_the_one_that_stops_something_is_told() {
    let (mut device, holds) = device_and_holds();
    holds.set_without_host(OUTPUT, WithoutHost::KeepGoing);
    device.hold(1, OUTPUT_AT, &take_for(A, 500)).granted();
    device.hold(1, MOTOR_AT, &take_for(A, 500)).granted();
    device.advance(500);
    let stopped = last(&device, holds);
    let of_motor = (HoldEvent::Lost, Some(MOTOR), "bench", true, false);
    assert_eq!(told(&stopped), of_motor);
}

#[test]
fn an_action_under_way_and_what_failed_are_told() {
    let (mut device, holds) = device_and_holds();
    device
        .board
        .steps
        .extend([Step::Again(Millis::new(50)), Step::Failed]);
    device.board.refuses = Some(SPEED);
    device.take(1, MOTOR_AT, A, "bench").granted();
    let ends = holds.ends();
    device.end(1, MOTOR_AT, A, HoldEnd::Closed).ended_by();
    assert_eq!(last(&device, holds).progress, HoldProgress::Acting);
    assert_ne!(holds.ends(), ends);
    let ends = holds.ends();
    device.advance(50);
    let failed = last(&device, holds);
    assert_eq!(failed.progress, HoldProgress::StepFailed);
    assert_eq!(failed.failed.get().0, 1);
    assert_ne!(holds.ends(), ends, "counted again when it is over");
}
