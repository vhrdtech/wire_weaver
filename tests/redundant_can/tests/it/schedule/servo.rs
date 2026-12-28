//! The start offset of a slot that sets itself (feature `slot-servo`), through the whole driver of one, two and three
//! buses: the frames of the first board start 12 µs after their request.

use super::*;

const LAG: u64 = 12;
/// 32 slots for each of the 12 µs, and some more
const SETTLES: Duration = ms(4_500);

/// The board that is late, with the right time, and one more that listens.
fn late_boards(rig: &Rig) -> Vec<Board> {
    let late = Setup {
        lag: Some(LAG),
        ..Setup::new(1, 0)
    };
    let boards = vec![Board::with(rig, late), Board::new(rig, 2, -50_000)];
    boards[0].set_time(TimeSource::Host, TimeQuality::HOST, 0);
    boards
}

/// How long after its time each slot of the first board started, in µs, by a time that is `off` µs more than the right one.
fn errors(seen: &[Seen], off: u64) -> Vec<i64> {
    let slots = seen.iter().filter(|seen| seen.is_slot() && seen.from == 1);
    let errors: Vec<_> = slots
        .map(|slot| slot.offset(off) as i64 - slot_of(1) as i64)
        .collect();
    assert!(!errors.is_empty(), "no slots");
    errors
}

fn ahead(rig: &Rig, boards: &[Board]) -> Vec<Option<u32>> {
    let on = |bus| boards[0].schedule.start_ahead_on(bus);
    let buses = 0..rig.buses.len();
    buses.map(|bus| on(bus).map(|ahead| ahead.get())).collect()
}

/// Two clocks that count whole µs differ by one.
const ON_TIME: RangeInclusive<i64> = -1..=1;

/// Until the slots of the first board start at their time.
async fn settled(rig: &Rig) -> Vec<Board> {
    let boards = late_boards(rig);
    until_in_slots(rig, &boards).await;
    rig.bus.sleep(SETTLES).await;
    for value in ahead(rig, &boards) {
        let value = value.expect("a stamp from each bus");
        assert!(value.abs_diff(LAG as u32) <= 1, "{value}");
    }
    assert_on_time(rig, 0).await;
    boards
}

async fn assert_on_time(rig: &Rig, off: u64) {
    for seen in rig.watch_all(ms(300)).await {
        let errors = errors(&seen, off);
        assert!(errors.len() >= 29, "{errors:?}");
        assert!(errors.iter().all(|e| ON_TIME.contains(e)), "{errors:?}");
    }
}

async fn a_late_board_settles_on_its_slot(buses: usize) {
    run(async {
        let rig = Rig::new(buses);
        let boards = late_boards(&rig);
        assert_eq!(ahead(&rig, &boards), vec![None; buses]);
        until_in_slots(&rig, &boards).await;
        let all = rig.watch_all(SETTLES).await;
        for seen in &all {
            let errors = errors(seen, 0);
            let first = errors[0];
            assert!(first.abs_diff(LAG as i64) <= 1, "{first}");
            assert!(errors.iter().all(|e| *e >= -1), "{errors:?}");
            // the clocks add up to 1 µs each way to the step of the start
            let steps = errors.windows(2).map(|pair| pair[1].abs_diff(pair[0]));
            assert!(steps.max() <= Some(2), "{errors:?}");
        }
        assert_on_time(&rig, 0).await;
    })
    .await;
}

async fn a_node_without_the_schedule_does_not_pull_it(buses: usize) {
    run(async {
        let rig = Rig::new(buses);
        let boards = settled(&rig).await;
        let before = ahead(&rig, &boards);
        // it knows of no hold and keeps each bus busy
        let senders = rig.others().into_iter().map(|other| (50, other)).collect();
        rig.set_load(spawn_local(fill(
            rig.bus.clone(),
            Priority::LOWEST,
            senders,
        )));
        let seen = rig.watch(ms(3_000)).await;
        assert!(errors(&seen, 0).iter().any(|e| *e > 100), "a busy bus");
        assert_eq!(ahead(&rig, &boards), before);
        rig.set_load(spawn_local(async {}));
        rig.bus.sleep(ms(20)).await;
        assert_on_time(&rig, 0).await;
    })
    .await;
}

async fn a_jump_of_the_time_keeps_it(buses: usize) {
    /// Further than what a clock makes up for slowly.
    const OFF: u64 = 1_003_000;
    run(async {
        let rig = Rig::quick(buses);
        let boards = settled(&rig).await;
        let before = ahead(&rig, &boards);
        boards[0].set_time(TimeSource::Host, TimeQuality::HOST, OFF);
        rig.bus.sleep(ms(50)).await;
        until_in_slots(&rig, &boards).await;
        assert_on_time(&rig, OFF).await;
        assert_eq!(ahead(&rig, &boards), before);
    })
    .await;
}

async fn a_restart_after_bus_off_keeps_it(buses: usize) {
    run(async {
        let rig = Rig::new(buses);
        let boards = settled(&rig).await;
        let before = ahead(&rig, &boards);
        rig.load(&boards);
        let node = &boards[0].nodes[0];
        let bus_offs = node.bus_offs();
        Breaks::Disturbed.set(&rig, &boards, 0, true);
        rig.bus.sleep(ms(100)).await;
        assert!(node.bus_offs() > bus_offs, "the errors stop its controller");
        Breaks::Disturbed.set(&rig, &boards, 0, false);
        rig.bus.sleep(ms(200)).await;
        until_in_slots(&rig, &boards).await;
        assert_on_time(&rig, 0).await;
        assert_eq!(ahead(&rig, &boards), before);
    })
    .await;
}

on_buses! {
    a_late_board_settles_on_its_slot: one = 1, two = 2, three = 3;
    a_node_without_the_schedule_does_not_pull_it: one = 1, two = 2, three = 3;
    a_jump_of_the_time_keeps_it: one = 1, two = 2, three = 3;
    a_restart_after_bus_off_keeps_it: one = 1, two = 2, three = 3;
}
