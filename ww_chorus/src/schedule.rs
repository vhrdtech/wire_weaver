//! The schedule of a bus (`schedule!`, CBUS-23): when each node sends each of its values, in a cycle of the shared
//! clock.
//!
//! `ww_codegen!(.., chorus = bus_api::Bus)` makes the [ScheduleTable] of the bus as `Server::CHORUS_SCHEDULE`, the same
//! on every node. A node finds its slots by its groups and ranks ([slots_of]), so a replaced board needs no other
//! table. Nodes with the same [hash] send by the same table.
//!
//! What a node publishes in its slots has a [SlotItem] each, `Server::SLOT_JOINT_ANGLE`: the `Slot` of a firmware
//! (`ww_device::can::schedule`) is made from it.

use core::fmt;
use core::marker::PhantomData;

pub use exact_units::{Bytes, Micros};
use wire_weaver::shrink_wrap::{BufWriter, Error, SerializeShrinkWrap, UNib32};
pub use ww_can_schedule::{
    BitRate, BitRates, CLOCK_LIMIT, GroupIndex, ItemIndex, LATE_START, Layout, MemberIndex, Plan,
    Refusal, ResourceId, ScheduleTable, ScheduledItem, Slot, frame_time, message,
};
use ww_chorus_api::{BusBitRates, GroupId, Rank, ScheduleHash};
use ww_client_server::ResourceIndex;
use ww_version::GlobalTypeId;

use crate::{time, wire};

const _: () = assert!(
    message::SYNC_LEN == time::SYNC_LEN,
    "the hold has room for a time sync"
);

/// The longest path of a scheduled item inside its trait.
const PATH_LEN_MAX: usize = 8;

/// A property with a slot in the schedule of the bus, as the generated server names it: `Server::SLOT_JOINT_ANGLE`. One
/// that isn't in the schedule has no such const.
pub struct SlotItem<T> {
    item: &'static ScheduledItem<'static>,
    value: PhantomData<fn(&T)>,
}

impl<T> SlotItem<T> {
    /// The item at `index` in `table`, whose values are of type `T`. For generated code.
    ///
    /// # Panics
    ///
    /// When the table has no such item, or its path is longer than 8: at compile time in a `const`.
    #[doc(hidden)]
    pub const fn new(table: &'static ScheduleTable<'static>, index: usize) -> Self {
        assert!(index < table.items.len(), "an item of the table");
        let item = &table.items[index];
        assert!(
            item.path.len() <= PATH_LEN_MAX,
            "a scheduled item is at most 8 levels deep"
        );
        SlotItem {
            item,
            value: PhantomData,
        }
    }

    /// The length of the message that publishes a value.
    pub const fn message_len(&self) -> usize {
        self.item.message_len.get() as usize
    }

    /// Whether `item` of a schedule publishes this property. A property has one entry there for each list of groups.
    pub fn is(&self, item: &ScheduledItem<'_>) -> bool {
        self.item.trait_gid == item.trait_gid && self.item.path == item.path
    }

    /// Writes what every message that publishes this property starts with into `out`, and returns its length: whole bytes,
    /// the value follows.
    ///
    /// # Errors
    ///
    /// `out` is shorter.
    pub fn write_head(&self, out: &mut [u8]) -> Result<usize, Error> {
        let mut wr = BufWriter::new(out);
        self.head(&mut wr)?;
        Ok(wr.finish()?.len())
    }

    fn head(&self, wr: &mut BufWriter<'_>) -> Result<(), Error> {
        let ids = self.item.path;
        let mut path = [const { ResourceIndex::new(UNib32(0)) }; PATH_LEN_MAX];
        for (index, id) in path.iter_mut().zip(ids) {
            *index = ResourceIndex::new(UNib32(id.0));
        }
        // `new` checked the length
        let path = path.get(..ids.len()).unwrap_or(&path);
        wire::publish_head(wr, self.item.trait_gid, path)
    }
}

impl<T: SerializeShrinkWrap> SlotItem<T> {
    /// Writes the message that publishes `value` into `out`, and returns its length.
    ///
    /// # Errors
    ///
    /// `out` is shorter than [Self::message_len], or `value` can't be written.
    pub fn write(&self, value: &T, out: &mut [u8]) -> Result<usize, Error> {
        let mut wr = BufWriter::new(out);
        self.head(&mut wr)?;
        wr.write(value)?;
        Ok(wr.finish()?.len())
    }
}

impl<T> Clone for SlotItem<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for SlotItem<T> {}

impl<T> fmt::Debug for SlotItem<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.item.fmt(f)
    }
}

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
