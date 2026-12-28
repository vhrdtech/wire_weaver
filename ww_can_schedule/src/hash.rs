//! The hash of a table: FNV-1a with 64 bits over every number in it. It finds a node with another schedule, and is no
//! protection against somebody who wants two tables to look the same.

use crate::{BitRates, ScheduleHash, ScheduleTable};

const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const PRIME: u64 = 0x0000_0100_0000_01b3;

const fn byte(hash: u64, byte: u8) -> u64 {
    (hash ^ byte as u64).wrapping_mul(PRIME)
}

const fn number(mut hash: u64, number: u32) -> u64 {
    let bytes = number.to_le_bytes();
    let mut i = 0;
    while i < bytes.len() {
        hash = byte(hash, bytes[i]);
        i += 1;
    }
    hash
}

const fn bit_rates(hash: u64, rates: BitRates) -> u64 {
    let hash = number(hash, rates.nominal.get());
    // no bus has a data bit rate of 0
    number(
        hash,
        match rates.data {
            Some(data) => data.get(),
            None => 0,
        },
    )
}

impl ScheduleTable<'_> {
    /// The hash of everything in the table, the lengths of its lists included. The names of the schedule and of its
    /// items are not in the table, so a rename changes nothing.
    pub const fn hash(&self) -> ScheduleHash {
        let mut hash = number(OFFSET_BASIS, self.every.get());
        hash = bit_rates(hash, self.at_least);
        hash = number(hash, self.block_start.get());
        hash = number(hash, self.slots_end.get());
        hash = number(hash, self.close.get());
        hash = number(hash, self.items.len() as u32);
        let mut i = 0;
        while i < self.items.len() {
            let item = &self.items[i];
            hash = number(hash, item.trait_gid.id.0);
            hash = number(hash, item.path.len() as u32);
            let mut segment = 0;
            while segment < item.path.len() {
                hash = number(hash, item.path[segment].0);
                segment += 1;
            }
            hash = byte(hash, item.message_len.get());
            hash = byte(hash, item.keep as u8);
            hash = byte(hash, item.first_group.get());
            hash = byte(hash, item.groups);
            hash = byte(hash, item.members);
            i += 1;
        }
        hash = number(hash, self.slots.len() as u32);
        let mut i = 0;
        while i < self.slots.len() {
            let slot = &self.slots[i];
            hash = number(hash, slot.start.get());
            hash = byte(hash, slot.group.get());
            hash = byte(hash, slot.rank.get());
            hash = byte(hash, slot.item.get());
            hash = byte(hash, slot.frame_len.get());
            i += 1;
        }
        ScheduleHash(hash)
    }
}
