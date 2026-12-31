//! Random plans: no table has overlapping slots, or a hold, a reserve or a free time that is too short.

use exact_units::{Bytes, Micros};
use ww_can_schedule::frame_time::worst_case;
use ww_can_schedule::{
    BitRate, BitRates, GroupIndex, Plan, Refusal, ResourceId, ScheduledItem, Slot,
};
use ww_version::GlobalTypeId;

/// How far two clocks are apart at most, and how late a frame starts, in nanoseconds.
const CLOCKS: u64 = 2 * 20_000;
const LATE: u64 = 32_000;

/// The same numbers in every run (xorshift64).
struct Random(u64);

impl Random {
    /// A number from `min` to `max`.
    fn draw(&mut self, min: u32, max: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        min + u32::try_from(self.0 % u64::from(max - min + 1)).unwrap()
    }

    fn pick(&mut self, from: &[u32]) -> u32 {
        let last = u32::try_from(from.len() - 1).unwrap();
        from[usize::try_from(self.draw(0, last)).unwrap()]
    }

    fn rates(&mut self) -> BitRates {
        let nominal = self.pick(&[125_000, 250_000, 500_000, 800_000, 1_000_000]);
        let factor = self.draw(0, 8);
        BitRates {
            nominal: BitRate::new(nominal),
            data: (factor != 0).then(|| BitRate::new(nominal * factor)),
        }
    }

    fn items(&mut self, longest: u32) -> Vec<ScheduledItem<'static>> {
        let mut first_group = 0;
        (0..self.draw(1, 6))
            .map(|_| {
                let groups = self.draw(1, 4);
                let item = ScheduledItem {
                    trait_gid: GlobalTypeId::new(self.draw(1, 1_000)),
                    path: &[ResourceId(0)],
                    message_len: Bytes::new(u8::try_from(self.draw(2, longest)).unwrap()),
                    keep: self.draw(0, 1) == 1,
                    first_group: GroupIndex::new(first_group),
                    groups: u8::try_from(groups).unwrap(),
                    members: u8::try_from(self.draw(1, 5)).unwrap(),
                };
                first_group += item.groups;
                item
            })
            .collect()
    }
}

fn nanos(time: Micros<u32>) -> u64 {
    u64::from(time.get()) * 1_000
}

fn check(plan: &Plan<'_>) {
    let mut slots = vec![Slot::EMPTY; plan.slots_len()];
    plan.place(&mut slots);
    let table = plan.table(&slots);
    let rates = plan.at_least;
    let frame = |len: usize| worst_case(true, len, rates).get();
    let ordinary = frame(if rates.data.is_some() { 64 } else { 8 });

    assert!(nanos(table.hold()) >= ordinary + CLOCKS / 2, "{plan:?}");
    assert_eq!(table.slots[0].start, table.block_start, "{plan:?}");
    let ends = table.slots[1..].iter().map(|next| next.start);
    let ends = ends.chain([table.slots_end]);
    let mut longest = 0;
    for (slot, end) in table.slots.iter().zip(ends) {
        let time = frame(usize::from(slot.frame_len.get()));
        longest = longest.max(time);
        assert!(
            nanos(end) >= nanos(slot.start) + time + CLOCKS + LATE,
            "{slot:?} overlaps the next one: {plan:?}"
        );
        let message = table.item(slot).unwrap().message_len;
        assert!(slot.frame_len >= message, "{slot:?}: {plan:?}");
    }
    assert!(nanos(table.reserve()) >= ordinary, "{plan:?}");
    // an error flag of 6 to 12 bits, its delimiter of 8 and the space of 3
    let error_frame = 23 * 1_000_000_000 / u64::from(rates.nominal.get());
    assert!(nanos(table.reserve()) >= longest + error_frame, "{plan:?}");
    assert!(nanos(table.free()) >= ordinary, "{plan:?}");
}

#[test]
fn no_slots_overlap_and_no_part_is_too_short() {
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let (mut tables, mut too_short) = (0, 0);
    for _ in 0..5_000 {
        let at_least = random.rates();
        let longest = if at_least.data.is_some() { 62 } else { 8 };
        let items = random.items(longest);
        let plan = Plan {
            every: Micros::new(random.draw(1_000, 60_000)),
            at_least,
            items: &items,
        };
        match plan.check() {
            Ok(_) => {
                check(&plan);
                tables += 1;
            }
            Err(Refusal::DoesNotFit { needs }) => {
                // the period it names is long enough
                let every = u32::try_from(needs.get()).unwrap();
                if every <= 1_000_000 {
                    check(&Plan {
                        every: Micros::new(every),
                        ..plan
                    });
                }
                too_short += 1;
            }
            Err(other) => panic!("{other:?}: {plan:?}"),
        }
    }
    assert!(tables > 500, "only {tables} plans have a table");
    assert!(too_short > 500, "only {too_short} periods are too short");
}
