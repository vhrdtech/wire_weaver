//! The request ids of the programs on a bus: each gets a block of its own, by which an answer finds its program.
//!
//! The hub's own discovery takes 1..=0x3fff, the programs share 0x4000..0x8000 (both one node id on the bus).

use std::collections::VecDeque;

use wire_weaver::shrink_wrap::UNib32;
use ww_hub_api::BusRequestIds;
use ww_si::Fixed;

/// The first id of the first block.
const FIRST: u32 = 0x4000;
/// Ids of one block: a program's requests in flight are far fewer, and an id comes again only after all others.
const PER_BLOCK: u16 = 512;
/// The programs a bus takes at once.
pub(crate) const BLOCKS_MAX: u8 = 32;

/// A program's request ids.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Block(u8);

impl Block {
    fn first(self) -> u32 {
        FIRST + u32::from(self.0) * u32::from(PER_BLOCK)
    }

    /// The block the request id `seq` is in.
    pub(crate) fn of(seq: u32) -> Option<Block> {
        let index = seq.checked_sub(FIRST)? / u32::from(PER_BLOCK);
        let index = u8::try_from(index).ok()?;
        (index < BLOCKS_MAX).then_some(Block(index))
    }

    /// The ids as the program is told them.
    pub(crate) fn ids(self) -> BusRequestIds {
        BusRequestIds {
            first: UNib32(self.first()),
            count: Fixed::new(PER_BLOCK),
        }
    }
}

/// The blocks no program has, the one free for the longest first: late answers to a program that left are over
/// before its ids are another's.
pub(crate) struct Free(VecDeque<Block>);

impl Free {
    pub(crate) fn new() -> Self {
        Free((0..BLOCKS_MAX).map(Block).collect())
    }

    pub(crate) fn take(&mut self) -> Option<Block> {
        self.0.pop_front()
    }

    pub(crate) fn put(&mut self, block: Block) {
        self.0.push_back(block);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_names_its_block() {
        let mut free = Free::new();
        let mut last_end = FIRST;
        while let Some(block) = free.take() {
            let ids = block.ids();
            assert_eq!(ids.first.0, last_end, "blocks follow each other");
            last_end = ids.first.0 + u32::from(PER_BLOCK);
            assert_eq!(Block::of(ids.first.0), Some(block));
            assert_eq!(Block::of(last_end - 1), Some(block));
        }
        assert_eq!(last_end, 0x8000, "the ids end where they are still 2 bytes");
        assert_eq!(Block::of(last_end), None);
        assert_eq!(Block::of(FIRST - 1), None, "an id of the hub's discovery");
        assert_eq!(Block::of(u32::MAX), None);
    }

    #[test]
    fn a_freed_block_comes_last() {
        let mut free = Free::new();
        let first = free.take().unwrap();
        free.put(first);
        let mut taken = vec![];
        while let Some(block) = free.take() {
            taken.push(block);
        }
        assert_eq!(taken.len(), usize::from(BLOCKS_MAX));
        assert_eq!(taken.last(), Some(&first));
    }
}
