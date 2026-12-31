use exact_units::{Bytes, Micros};
use ww_can_schedule::message::{frame_len, published_len};
use ww_can_schedule::{
    BitRate, BitRates, GroupIndex, ITEMS_MAX, ItemIndex, MemberIndex, Plan, Refusal, ResourceId,
    ScheduleTable, ScheduledItem, Slot,
};
use ww_version::GlobalTypeId;

const FD: BitRates = BitRates {
    nominal: BitRate::new(500_000),
    data: Some(BitRate::new(2_000_000)),
};

const CLASSIC: BitRates = BitRates {
    nominal: BitRate::new(500_000),
    data: None,
};

const JOINT: GlobalTypeId = GlobalTypeId::new(517);
const IMU: GlobalTypeId = GlobalTypeId::new(518);

/// A property with a value of 4 bytes at the top level of its trait: a CAN FD frame of 8 bytes.
const fn item(
    trait_gid: GlobalTypeId,
    first_group: u8,
    groups: u8,
    members: u8,
) -> ScheduledItem<'static> {
    ScheduledItem {
        trait_gid,
        path: &[ResourceId(1)],
        message_len: Bytes::new(published_len(trait_gid, &[ResourceId(1)], 4) as u8),
        keep: false,
        first_group: GroupIndex::new(first_group),
        groups,
        members,
    }
}

/// The robot: the tilt, then four legs of three joints and a spine of two.
const ROBOT: Plan<'static> = Plan {
    every: Micros::new(10_000),
    at_least: FD,
    items: &[
        item(IMU, 5, 1, 1),
        item(JOINT, 0, 4, 3),
        item(JOINT, 4, 1, 2),
    ],
};
const SLOTS: [Slot; ROBOT.slots_len()] = ROBOT.slots();
const TABLE: ScheduleTable<'static> = ROBOT.table(&SLOTS);

#[test]
fn the_robot_has_a_slot_of_241_us_for_each_node() {
    assert_eq!(TABLE.slots.len(), 15);
    assert!(TABLE.slots.iter().all(|slot| slot.frame_len.get() == 8));
    // the longest frame takes 452 µs, a time sync 189 µs, a clock may be 20 µs off
    assert_eq!(TABLE.hold(), Micros::new(661));
    assert_eq!(TABLE.sync_guard(), Micros::new(189));
    for (n, slot) in (0u32..).zip(TABLE.slots) {
        assert_eq!(slot.start, Micros::new(661 + 241 * n), "slot {n}");
    }
    assert_eq!(TABLE.slots_end, Micros::new(661 + 3_615));
    assert_eq!(TABLE.reserve(), Micros::new(452));
    assert_eq!(TABLE.close, Micros::new(4_728));
    assert_eq!(TABLE.free(), Micros::new(5_272));
}

#[test]
fn slots_go_by_item_then_group_then_rank() {
    let owners = |from: usize| -> Vec<(u8, u8, u8)> {
        let slots = TABLE.slots[from..].iter();
        slots
            .map(|slot| (slot.item.get(), slot.group.get(), slot.rank.get()))
            .take(4)
            .collect()
    };
    assert_eq!(owners(0), [(0, 5, 0), (1, 0, 0), (1, 0, 1), (1, 0, 2)]);
    assert_eq!(owners(11), [(1, 3, 1), (1, 3, 2), (2, 4, 0), (2, 4, 1)]);
    let own = |group, rank| -> Vec<u32> {
        let slots = TABLE.slots_of(GroupIndex::new(group), MemberIndex::new(rank));
        slots.map(|slot| slot.start.get()).collect()
    };
    assert_eq!(own(1, 0), [661 + 241 * 4]);
    // no such member
    assert_eq!(own(1, 3), [0u32; 0]);
    assert_eq!(TABLE.item(&TABLE.slots[14]), Some(&ROBOT.items[2]));
}

#[test]
fn a_faster_bus_of_the_same_format_keeps_the_table() {
    let rates = |nominal, data: Option<u32>| BitRates {
        nominal: BitRate::new(nominal),
        data: data.map(BitRate::new),
    };
    assert!(TABLE.runs_at(FD));
    assert!(TABLE.runs_at(rates(1_000_000, Some(5_000_000))));
    assert!(!TABLE.runs_at(rates(250_000, Some(2_000_000))));
    assert!(!TABLE.runs_at(rates(1_000_000, Some(1_000_000))));
    assert!(!TABLE.runs_at(rates(1_000_000, None)));
}

#[test]
fn a_frame_holds_the_message_and_its_head() {
    let joint = |path: &[u32], value| {
        let path: Vec<_> = path.iter().copied().map(ResourceId).collect();
        published_len(JOINT, &path, value)
    };
    // the kind, 4 nibbles of the trait's id and one of the item's
    assert_eq!(joint(&[1], 4), 7);
    // 2 nibbles from id 8 on, and a byte for the length of a path
    assert_eq!(joint(&[8], 4), 8);
    assert_eq!(joint(&[3, 0], 4), 9);
    assert_eq!(frame_len(7, FD), Some(8));
    assert_eq!(frame_len(8, FD), Some(12));
    assert_eq!(frame_len(62, FD), Some(64));
    assert_eq!(frame_len(63, FD), None);
    assert_eq!(frame_len(8, CLASSIC), Some(8));
    assert_eq!(frame_len(9, CLASSIC), None);
}

#[test]
fn on_classic_can_the_reserve_holds_a_damaged_frame_too() {
    let plan = Plan {
        at_least: CLASSIC,
        ..ROBOT
    };
    let layout = plan.check().unwrap();
    // 7 bytes take 300 µs, 8 bytes 320, an error frame 46
    assert_eq!(layout.block_start, Micros::new(660));
    let reserve = layout.close.get() - layout.slots_end.get();
    assert_eq!(reserve, 346);
}

fn refused(plan: Plan<'_>) -> Refusal {
    plan.check().expect_err("a refusal")
}

#[test]
fn a_plan_without_a_table_says_why() {
    let every = |micros| Plan {
        every: Micros::new(micros),
        ..ROBOT
    };
    for micros in [0, 999, 1_000_001, u32::MAX] {
        assert_eq!(refused(every(micros)), Refusal::Period, "{micros}");
    }
    assert!(every(1_000_000).check().is_ok());
    // up to the end of the reserve, then the longest frame
    let needs = Micros::new(4_728 + 452);
    assert_eq!(refused(every(5_179)), Refusal::DoesNotFit { needs });
    assert!(every(5_180).check().is_ok());
    let said = refused(every(5_179)).to_string();
    assert!(said.ends_with("they take 5180 µs"), "{said}");

    let at_least = |nominal, data: Option<u32>| Plan {
        at_least: BitRates {
            nominal: BitRate::new(nominal),
            data: data.map(BitRate::new),
        },
        ..ROBOT
    };
    for (nominal, data) in [(0, None), (0, Some(1)), (500_000, Some(250_000))] {
        assert_eq!(refused(at_least(nominal, data)), Refusal::BitRates);
    }
    // slower than any bus: no number overflows
    let slowest = refused(at_least(1, None));
    assert!(matches!(slowest, Refusal::DoesNotFit { .. }), "{slowest:?}");
}

#[test]
fn an_item_without_a_slot_says_why() {
    let items = |items| refused(Plan { items, ..ROBOT });
    assert_eq!(items(&[]), Refusal::Empty);
    let no_slots = [item(JOINT, 0, 1, 0)];
    assert_eq!(items(&no_slots), Refusal::Empty);
    let many = vec![item(JOINT, 0, 1, 1); ITEMS_MAX + 1];
    assert_eq!(items(&many), Refusal::TooManyItems);
    let second = ItemIndex::new(1);
    // leg 3 publishes its angle in both
    let twice = [item(JOINT, 0, 4, 3), item(JOINT, 3, 2, 3)];
    assert_eq!(items(&twice), Refusal::Twice { item: second });
    let long = ScheduledItem {
        message_len: Bytes::new(63),
        ..item(JOINT, 0, 1, 1)
    };
    assert_eq!(
        items(&[item(IMU, 5, 1, 1), long]),
        Refusal::TooLong { item: second }
    );
}

#[test]
fn any_change_of_the_table_changes_its_hash() {
    const HASH: u64 = TABLE.hash().0;
    let mut hashes = vec![HASH];
    let mut add = |plan: Plan<'_>| {
        let mut slots = vec![Slot::EMPTY; plan.slots_len()];
        plan.place(&mut slots);
        hashes.push(plan.table(&slots).hash().0);
    };
    add(Plan {
        every: Micros::new(20_000),
        ..ROBOT
    });
    add(Plan {
        at_least: CLASSIC,
        ..ROBOT
    });
    let [tilt, legs, spine] = [ROBOT.items[0], ROBOT.items[1], ROBOT.items[2]];
    for items in [
        [legs, tilt, spine],
        [ScheduledItem { keep: true, ..tilt }, legs, spine],
        [
            ScheduledItem {
                message_len: Bytes::new(6),
                ..tilt
            },
            legs,
            spine,
        ],
        [
            ScheduledItem {
                path: &[ResourceId(2)],
                ..tilt
            },
            legs,
            spine,
        ],
    ] {
        add(Plan {
            items: &items,
            ..ROBOT
        });
    }
    let count = hashes.len();
    hashes.sort_unstable();
    hashes.dedup();
    assert_eq!(hashes.len(), count);

    let mut slots = SLOTS;
    ROBOT.place(&mut slots);
    assert_eq!(ROBOT.table(&slots).hash().0, HASH);
}
