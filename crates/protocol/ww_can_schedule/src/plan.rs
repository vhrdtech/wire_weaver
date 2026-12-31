use core::fmt;

use exact_units::{Bytes, Micros};

use crate::frame_time::worst_case;
use crate::message::{SYNC_LEN, frame_len};
use crate::{BitRates, GroupIndex, ItemIndex, MemberIndex, ScheduleTable, ScheduledItem, Slot};

/// How far the clock of a node may be off while it sends in slots. A node with a worse clock publishes as without one.
pub const CLOCK_LIMIT: Micros<u32> = Micros::new(20);

/// How long after its queueing a frame starts at the latest, on an idle bus: measured on an STM32G0B1.
pub const LATE_START: Micros<u32> = Micros::new(32);

/// The bits of an error frame with the space after it, at the nominal bit rate: what a damaged frame takes besides its
/// own time.
pub const ERROR_FRAME_BITS: u32 = 23;

/// The shortest cycle.
pub const PERIOD_MIN: Micros<u32> = Micros::new(1_000);

/// The longest cycle.
pub const PERIOD_MAX: Micros<u32> = Micros::new(1_000_000);

/// The most items of a schedule.
pub const ITEMS_MAX: usize = 255;

/// What a bus API declares with `schedule!`: a period, the slowest bit rates and the items in their order.
///
/// Each member of an item's groups gets a slot: group by group, in each group by rank.
///
/// ```
/// use ww_can_schedule::{BitRate, BitRates, Plan, ScheduleTable, ScheduledItem};
/// use ww_can_schedule::{GroupIndex, ResourceId, Slot};
/// use exact_units::{Bytes, Micros};
/// use ww_version::GlobalTypeId;
///
/// const PLAN: Plan<'static> = Plan {
///     every: Micros::new(10_000),
///     at_least: BitRates { nominal: BitRate::new(500_000), data: Some(BitRate::new(2_000_000)) },
///     items: &[ScheduledItem {
///         trait_gid: GlobalTypeId::new(517),
///         path: &[ResourceId(1)],
///         message_len: Bytes::new(7),
///         keep: false,
///         first_group: GroupIndex::new(0),
///         groups: 4,
///         members: 3,
///     }],
/// };
/// const SLOTS: [Slot; PLAN.slots_len()] = PLAN.slots();
/// const TABLE: ScheduleTable<'static> = PLAN.table(&SLOTS);
///
/// assert_eq!(TABLE.slots.len(), 12);
/// // the hold, then a slot of 241 µs for each node
/// assert_eq!(TABLE.slots[1].start, Micros::new(661 + 241));
/// ```
///
/// A plan that [Plan::check] refuses does not compile in a `const`. Twelve slots of 241 µs, the hold and the reserve
/// need 4005 µs, so this one is refused:
///
/// ```compile_fail,E0080
/// use ww_can_schedule::{BitRate, BitRates, Plan, ScheduledItem, GroupIndex, ResourceId, Slot};
/// use exact_units::{Bytes, Micros};
/// use ww_version::GlobalTypeId;
///
/// const ITEM: ScheduledItem<'static> = ScheduledItem {
///     trait_gid: GlobalTypeId::new(517),
///     path: &[ResourceId(1)],
///     message_len: Bytes::new(7),
///     keep: false,
///     first_group: GroupIndex::new(0),
///     groups: 4,
///     members: 3,
/// };
/// const PLAN: Plan<'static> = Plan {
///     every: Micros::new(3_800),
///     at_least: BitRates { nominal: BitRate::new(500_000), data: Some(BitRate::new(2_000_000)) },
///     items: &[ITEM],
/// };
/// const SLOTS: [Slot; PLAN.slots_len()] = PLAN.slots();
/// assert_eq!(SLOTS.len(), 12);
/// ```
///
/// A period above 1 s:
///
/// ```compile_fail,E0080
/// use ww_can_schedule::{BitRate, BitRates, Plan, ScheduledItem, GroupIndex, ResourceId, Slot};
/// use exact_units::{Bytes, Micros};
/// use ww_version::GlobalTypeId;
///
/// const ITEM: ScheduledItem<'static> = ScheduledItem {
///     trait_gid: GlobalTypeId::new(517),
///     path: &[ResourceId(1)],
///     message_len: Bytes::new(7),
///     keep: false,
///     first_group: GroupIndex::new(0),
///     groups: 4,
///     members: 3,
/// };
/// const PLAN: Plan<'static> = Plan {
///     every: Micros::new(1_000_001),
///     at_least: BitRates { nominal: BitRate::new(500_000), data: Some(BitRate::new(2_000_000)) },
///     items: &[ITEM],
/// };
/// const SLOTS: [Slot; PLAN.slots_len()] = PLAN.slots();
/// assert_eq!(SLOTS.len(), 12);
/// ```
///
/// A value that needs two frames:
///
/// ```compile_fail,E0080
/// use ww_can_schedule::{BitRate, BitRates, Plan, ScheduledItem, GroupIndex, ResourceId, Slot};
/// use exact_units::{Bytes, Micros};
/// use ww_version::GlobalTypeId;
///
/// const ITEM: ScheduledItem<'static> = ScheduledItem {
///     trait_gid: GlobalTypeId::new(517),
///     path: &[ResourceId(1)],
///     message_len: Bytes::new(63),
///     keep: false,
///     first_group: GroupIndex::new(0),
///     groups: 4,
///     members: 3,
/// };
/// const PLAN: Plan<'static> = Plan {
///     every: Micros::new(10_000),
///     at_least: BitRates { nominal: BitRate::new(500_000), data: Some(BitRate::new(2_000_000)) },
///     items: &[ITEM],
/// };
/// const SLOTS: [Slot; PLAN.slots_len()] = PLAN.slots();
/// assert_eq!(SLOTS.len(), 12);
/// ```
///
/// An item that is listed twice:
///
/// ```compile_fail,E0080
/// use ww_can_schedule::{BitRate, BitRates, Plan, ScheduledItem, GroupIndex, ResourceId, Slot};
/// use exact_units::{Bytes, Micros};
/// use ww_version::GlobalTypeId;
///
/// const ITEM: ScheduledItem<'static> = ScheduledItem {
///     trait_gid: GlobalTypeId::new(517),
///     path: &[ResourceId(1)],
///     message_len: Bytes::new(7),
///     keep: false,
///     first_group: GroupIndex::new(0),
///     groups: 4,
///     members: 3,
/// };
/// const PLAN: Plan<'static> = Plan {
///     every: Micros::new(10_000),
///     at_least: BitRates { nominal: BitRate::new(500_000), data: Some(BitRate::new(2_000_000)) },
///     items: &[ITEM, ITEM],
/// };
/// const SLOTS: [Slot; PLAN.slots_len()] = PLAN.slots();
/// assert_eq!(SLOTS.len(), 12);
/// ```
///
/// The same lines with a plan that fits compile:
///
/// ```
/// use ww_can_schedule::{BitRate, BitRates, Plan, ScheduledItem, GroupIndex, ResourceId, Slot};
/// use exact_units::{Bytes, Micros};
/// use ww_version::GlobalTypeId;
///
/// const ITEM: ScheduledItem<'static> = ScheduledItem {
///     trait_gid: GlobalTypeId::new(517),
///     path: &[ResourceId(1)],
///     message_len: Bytes::new(7),
///     keep: false,
///     first_group: GroupIndex::new(0),
///     groups: 4,
///     members: 3,
/// };
/// const PLAN: Plan<'static> = Plan {
///     every: Micros::new(10_000),
///     at_least: BitRates { nominal: BitRate::new(500_000), data: Some(BitRate::new(2_000_000)) },
///     items: &[ITEM],
/// };
/// const SLOTS: [Slot; PLAN.slots_len()] = PLAN.slots();
/// assert_eq!(SLOTS.len(), 12);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan<'t> {
    /// The length of a cycle, [PERIOD_MIN] to [PERIOD_MAX].
    pub every: Micros<u32>,
    /// The slowest bit rates the table has to fit, and with them the frame format.
    pub at_least: BitRates,
    /// What is published in each cycle.
    pub items: &'t [ScheduledItem<'t>],
}

/// Where the parts of a cycle start, from [Plan::check].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The end of the hold and the start of the first slot.
    pub block_start: Micros<u32>,
    /// The end of the last slot.
    pub slots_end: Micros<u32>,
    /// The end of the reserve.
    pub close: Micros<u32>,
}

/// Why a [Plan] has no table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The period is outside [PERIOD_MIN] to [PERIOD_MAX].
    Period,
    /// A bit rate is 0, or the data bit rate is below the nominal one.
    BitRates,
    /// No item, or an item that nobody publishes.
    Empty,
    /// More than [ITEMS_MAX] items.
    TooManyItems,
    /// The message of an item needs more than one frame.
    TooLong {
        /// The item.
        item: ItemIndex,
    },
    /// A group publishes one item twice.
    Twice {
        /// The second of the two.
        item: ItemIndex,
    },
    /// The hold, the slots, the reserve and the free time take longer than the period.
    DoesNotFit {
        /// The shortest period they fit into, in microseconds: it can be longer than [PERIOD_MAX].
        needs: Micros<u64>,
    },
}

impl Refusal {
    const fn message(self) -> &'static str {
        match self {
            Refusal::Period => "the period of a schedule is 1 ms to 1 s",
            Refusal::BitRates => {
                "a bit rate is above 0, and the data bit rate is at least the nominal one"
            }
            Refusal::Empty => "a schedule has an item, and every item a node that publishes it",
            Refusal::TooManyItems => "a schedule has 255 items at most",
            Refusal::TooLong { .. } => "the value of an item does not fit into one frame",
            Refusal::Twice { .. } => "an item is in the schedule twice",
            Refusal::DoesNotFit { .. } => {
                "the hold, the slots, the reserve and the free time do not fit into the period"
            }
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())?;
        if let Refusal::DoesNotFit { needs } = self {
            write!(f, ": they take {} µs", needs.get())?;
        }
        Ok(())
    }
}

impl core::error::Error for Refusal {}

/// The longest time of a frame on the bus, rounded up. Chorus frames have 29-bit identifiers.
const fn frame_time(len: usize, rates: BitRates) -> Micros<u64> {
    Micros::new(worst_case(true, len, rates).get().div_ceil(1_000))
}

/// The longest time of a time sync's frame.
pub(crate) const fn sync_time(rates: BitRates) -> Micros<u64> {
    match frame_len(SYNC_LEN, rates) {
        Some(len) => frame_time(len, rates),
        None => panic!("a time sync fits into one frame"),
    }
}

const fn slot_time(frame_len: usize, rates: BitRates) -> Micros<u64> {
    Micros::new(
        frame_time(frame_len, rates).get() + LATE_START.get() as u64 + 2 * CLOCK_LIMIT.get() as u64,
    )
}

const fn same_path(a: &ScheduledItem<'_>, b: &ScheduledItem<'_>) -> bool {
    if a.trait_gid.id.0 != b.trait_gid.id.0 || a.path.len() != b.path.len() {
        return false;
    }
    let mut i = 0;
    while i < a.path.len() {
        if a.path[i].0 != b.path[i].0 {
            return false;
        }
        i += 1;
    }
    true
}

const fn share_a_group(a: &ScheduledItem<'_>, b: &ScheduledItem<'_>) -> bool {
    let (a_first, b_first) = (a.first_group.get() as u16, b.first_group.get() as u16);
    a_first < b_first + b.groups as u16 && b_first < a_first + a.groups as u16
}

impl<'t> Plan<'t> {
    /// The number of slots: one for each member of each group of each item.
    pub const fn slots_len(&self) -> usize {
        let mut len = 0;
        let mut i = 0;
        while i < self.items.len() {
            len += self.items[i].groups as usize * self.items[i].members as usize;
            i += 1;
        }
        len
    }

    /// The payload of the frames of `item`.
    const fn item_frame_len(&self, item: &ScheduledItem<'_>) -> Option<usize> {
        frame_len(item.message_len.get() as usize, self.at_least)
    }

    /// Where the parts of a cycle are, or why the plan has no table.
    pub const fn check(&self) -> Result<Layout, Refusal> {
        if self.every.get() < PERIOD_MIN.get() || self.every.get() > PERIOD_MAX.get() {
            return Err(Refusal::Period);
        }
        let rates = self.at_least;
        if rates.nominal.get() == 0 || rates.payload().get() < rates.nominal.get() {
            return Err(Refusal::BitRates);
        }
        if self.items.is_empty() {
            return Err(Refusal::Empty);
        }
        if self.items.len() > ITEMS_MAX {
            return Err(Refusal::TooManyItems);
        }
        let longest = frame_time(rates.frame_len_max(), rates).get();
        let error_frame =
            (ERROR_FRAME_BITS as u64 * 1_000_000).div_ceil(rates.nominal.get() as u64);
        // a long foreign frame, or a slot's frame that was damaged at its end and is sent again
        let mut reserve = longest;
        // a time sync that waits when the hold begins goes out in it, behind the frame on the wire
        let sync = sync_time(rates).get();
        let mut slots = 0;
        let mut i = 0;
        while i < self.items.len() {
            let item = &self.items[i];
            let index = ItemIndex::new(i as u8);
            if item.groups == 0 || item.members == 0 || item.path.is_empty() {
                return Err(Refusal::Empty);
            }
            let mut before = 0;
            while before < i {
                let other = &self.items[before];
                if same_path(item, other) && share_a_group(item, other) {
                    return Err(Refusal::Twice { item: index });
                }
                before += 1;
            }
            let Some(len) = self.item_frame_len(item) else {
                return Err(Refusal::TooLong { item: index });
            };
            // An error frame after a slot's frame is possible at any time, on classic CAN too, and the table has to hold then.
            let again = error_frame + frame_time(len, rates).get();
            if again > reserve {
                reserve = again;
            }
            slots += slot_time(len, rates).get() * item.groups as u64 * item.members as u64;
            i += 1;
        }
        let block_start = longest + sync + CLOCK_LIMIT.get() as u64;
        let slots_end = block_start + slots;
        let close = slots_end + reserve;
        let needs = close + longest;
        if needs > self.every.get() as u64 {
            return Err(Refusal::DoesNotFit {
                needs: Micros::new(needs),
            });
        }
        // all of them are below the period
        Ok(Layout {
            block_start: Micros::new(block_start as u32),
            slots_end: Micros::new(slots_end as u32),
            close: Micros::new(close as u32),
        })
    }

    /// [Self::check] for a `const`, where a refusal is a compile error.
    const fn layout(&self) -> Layout {
        match self.check() {
            Ok(layout) => layout,
            Err(refusal) => panic!("{}", refusal.message()),
        }
    }

    /// The slots, by their start. `N` is [Self::slots_len].
    ///
    /// # Panics
    ///
    /// When `N` is another number, or [Self::check] refuses the plan: at compile time in a `const`.
    pub const fn slots<const N: usize>(&self) -> [Slot; N] {
        let mut slots = [Slot::EMPTY; N];
        self.place(&mut slots);
        slots
    }

    /// [Self::slots] for a number of slots that is only known at run time.
    ///
    /// # Panics
    ///
    /// When there are not [Self::slots_len] slots, or [Self::check] refuses the plan.
    pub const fn place(&self, slots: &mut [Slot]) {
        assert!(
            slots.len() == self.slots_len(),
            "a table has slots_len() slots"
        );
        let mut start = self.layout().block_start.get();
        let mut n = 0;
        let mut i = 0;
        while i < self.items.len() {
            let item = &self.items[i];
            let Some(len) = self.item_frame_len(item) else {
                panic!("the value of an item does not fit into one frame");
            };
            let time = slot_time(len, self.at_least).get() as u32;
            let mut group = 0;
            while group < item.groups {
                let mut rank = 0;
                while rank < item.members {
                    slots[n] = Slot {
                        start: Micros::new(start),
                        group: GroupIndex::new(item.first_group.get() + group),
                        rank: MemberIndex::new(rank),
                        item: ItemIndex::new(i as u8),
                        frame_len: Bytes::new(len as u8),
                    };
                    start += time;
                    n += 1;
                    rank += 1;
                }
                group += 1;
            }
            i += 1;
        }
    }

    /// The table, with the `slots` of [Self::slots].
    ///
    /// # Panics
    ///
    /// When there are not [Self::slots_len] slots, or [Self::check] refuses the plan: at compile time in a `const`.
    pub const fn table(&self, slots: &'t [Slot]) -> ScheduleTable<'t> {
        assert!(
            slots.len() == self.slots_len(),
            "a table has slots_len() slots"
        );
        let layout = self.layout();
        ScheduleTable {
            every: self.every,
            at_least: self.at_least,
            block_start: layout.block_start,
            slots_end: layout.slots_end,
            close: layout.close,
            items: self.items,
            slots,
        }
    }
}
