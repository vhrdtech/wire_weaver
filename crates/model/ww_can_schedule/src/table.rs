use exact_units::{Bytes, Index, Micros};
use ww_version::GlobalTypeId;

use crate::plan::sync_time;
use crate::{BitRates, units};

/// A group of the bus API, by its position in the bus API's list of groups.
pub type GroupIndex = Index<units::Group, u8>;

/// A member of a group, by its rank.
pub type MemberIndex = Index<units::GroupMember, u8>;

/// An item of a schedule, by its position in `schedule!`.
pub type ItemIndex = Index<units::ScheduleItem, u8>;

/// The resource id of an item in its trait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceId(pub u32);

/// What tells two schedules apart: equal on two nodes that send by the same table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScheduleHash(pub u64);

/// A property that every member of some groups publishes once in each cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduledItem<'t> {
    /// The trait it is in, by its id in the `ww_global` ledger.
    pub trait_gid: GlobalTypeId,
    /// Its path inside the trait.
    pub path: &'t [ResourceId],
    /// The length of the message that publishes it.
    pub message_len: Bytes<u8>,
    /// Whether a node sends the last value again when no new one was set. Else its slot stays empty.
    pub keep: bool,
    /// The first group whose members publish it.
    pub first_group: GroupIndex,
    /// The number of groups from it on: more than one for an array of groups.
    pub groups: u8,
    /// The members of each group.
    pub members: u8,
}

/// The time in each cycle in which one node sends one value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    /// When the frame is queued, from the start of the cycle. The slot lasts until the next one, the last slot until
    /// [ScheduleTable::slots_end].
    pub start: Micros<u32>,
    /// The group of the node that sends.
    pub group: GroupIndex,
    /// Its rank in the group.
    pub rank: MemberIndex,
    /// What it publishes, an index into [ScheduleTable::items].
    pub item: ItemIndex,
    /// The payload of the frame, padding included.
    pub frame_len: Bytes<u8>,
}

impl Slot {
    /// A slot to be filled in, of no table.
    pub const EMPTY: Slot = Slot {
        start: Micros::new(0),
        group: GroupIndex::new(0),
        rank: MemberIndex::new(0),
        item: ItemIndex::new(0),
        frame_len: Bytes::new(0),
    };
}

const _: () = assert!(size_of::<Slot>() == 8, "a slot takes 8 bytes of flash");

/// When every node of a bus sends each of its values: the same for all nodes and hosts, in flash.
///
/// All times are offsets from the start of a cycle. A cycle starts when the shared time in microseconds is a multiple
/// of [ScheduleTable::every]. A table borrows its lists, so one that is built in RAM has the same type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduleTable<'t> {
    /// The length of a cycle.
    pub every: Micros<u32>,
    /// The slowest bit rates the table fits. Below them nobody sends by it.
    pub at_least: BitRates,
    /// The end of the hold and the start of the first slot. No ordinary frame starts between 0 and [Self::close].
    pub block_start: Micros<u32>,
    /// The end of the last slot and the start of the reserve.
    pub slots_end: Micros<u32>,
    /// The end of the reserve: a slot's frame that still waits is taken back, and ordinary frames go on.
    pub close: Micros<u32>,
    /// What is published, in the order of `schedule!`.
    pub items: &'t [ScheduledItem<'t>],
    /// The slots, by their start.
    pub slots: &'t [Slot],
}

impl<'t> ScheduleTable<'t> {
    /// How long ordinary frames wait before the first slot: the longest one, a time sync and the error of the clock.
    pub const fn hold(&self) -> Micros<u32> {
        self.block_start
    }

    /// The time after the last slot for frames that are sent again.
    pub const fn reserve(&self) -> Micros<u32> {
        Micros::new(self.close.get() - self.slots_end.get())
    }

    /// The time in each cycle that ordinary frames have to themselves.
    pub const fn free(&self) -> Micros<u32> {
        Micros::new(self.every.get() - self.close.get())
    }

    /// How long before a cycle no time sync is queued any more: the time of its frame. It is less when the free time is
    /// short, so that a sync finds its moment in every cycle.
    pub const fn sync_guard(&self) -> Micros<u32> {
        let (sync, half) = (sync_time(self.at_least).get() as u32, self.free().get() / 2);
        Micros::new(if sync < half { sync } else { half })
    }

    /// Whether the slots are long enough on a bus with these bit rates.
    ///
    /// With a data bit rate, this holds only when every frame on the bus is a CAN FD frame that switches to it. The rates
    /// don't tell, so a node checks its frame format too before it sends by the table.
    pub const fn runs_at(&self, rates: BitRates) -> bool {
        rates.at_least(self.at_least)
    }

    /// The slots of a member of a group, by their start.
    pub fn slots_of(
        &self,
        group: GroupIndex,
        rank: MemberIndex,
    ) -> impl Iterator<Item = &'t Slot> + use<'t> {
        let slots = self.slots.iter();
        slots.filter(move |slot| slot.group == group && slot.rank == rank)
    }

    /// What a slot publishes, `None` for a slot of another table.
    pub fn item(&self, slot: &Slot) -> Option<&'t ScheduledItem<'t>> {
        self.items.get(usize::from(slot.item.get()))
    }
}
