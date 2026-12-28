//! The schedule of a bus (`schedule!`, CBUS-23): when each node sends each of its values, in a cycle of the shared
//! clock.
//!
//! `ww_codegen!(.., chorus = bus_api::Bus)` makes the [ScheduleTable] of the bus as `Server::CHORUS_SCHEDULE`, the same
//! on every node. A node finds its slots by its groups and ranks ([slots_of]), so a replaced board needs no other
//! table. Nodes with the same [hash] send by the same table.

pub use exact_units::{Bytes, Micros};
pub use ww_can_schedule::{
    BitRate, BitRates, CLOCK_LIMIT, GroupIndex, ItemIndex, LATE_START, Layout, MemberIndex, Plan,
    Refusal, ResourceId, ScheduleTable, ScheduledItem, Slot, frame_time, message,
};
use ww_chorus_api::{BusBitRates, GroupId, Rank, ScheduleHash};
use ww_client_server::ResourceIndex;
use ww_version::GlobalTypeId;

/// The slots of the member `rank` of `group`, by their start.
pub fn slots_of<'t>(
    table: &ScheduleTable<'t>,
    group: GroupId,
    rank: Rank,
) -> impl Iterator<Item = &'t Slot> + use<'t> {
    table.slots_of(GroupIndex::new(group.0), MemberIndex::new(rank.get()))
}

/// Whether `item` is the property at `path` in the trait `trait_gid`, as `Publish` names it.
pub fn is_item(item: &ScheduledItem<'_>, trait_gid: GlobalTypeId, path: &[ResourceIndex]) -> bool {
    let ids = item.path.iter().map(|id| id.0);
    item.trait_gid == trait_gid && ids.eq(path.iter().map(|id| id.get().0))
}

/// Whether the slots of `table` are long enough on a bus with these bit rates. If not, nodes publish as without a
/// clock.
pub const fn runs_at(table: &ScheduleTable<'_>, rates: BusBitRates) -> bool {
    table.runs_at(BitRates {
        nominal: rates.nominal,
        data: rates.data,
    })
}

/// The hash of a table, as a node serves it.
pub const fn hash(table: &ScheduleTable<'_>) -> ScheduleHash {
    ScheduleHash(table.hash().0)
}
