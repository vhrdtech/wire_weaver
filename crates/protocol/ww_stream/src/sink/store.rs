//! Where the sender of a credit sink keeps the items the device hasn't acknowledged.

/// One item of a credit sink, as the sender counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SinkItem {
    /// Position of its first unit.
    pub pos: u64,
    /// Units, 1 to [MAX_WINDOW](super::MAX_WINDOW).
    pub units: u32,
    /// Bytes of the serialized value, what the device's grant counts.
    pub len: u32,
}

impl SinkItem {
    /// Position after its last unit.
    pub const fn end(&self) -> u64 {
        self.pos + self.units as u64
    }
}

/// The items from the last acknowledged one to the last sent one, oldest first: what [SinkTx](super::SinkTx) sends
/// again after a `Resend` or a reconnect.
///
/// - [VecStore]: copies on the heap, for a PC.
/// - Firmware keeps them in a `static` ring, or reads them again from where they come from (an image in flash).
///
/// The sender pushes and pops in order and never keeps more than the device granted. It doesn't look at the bytes:
/// whoever writes a message gets them from the store by the item's index.
pub trait SinkStore {
    /// What a new item is taken from: its bytes, or a mark that says where the store finds them.
    type New<'a>;

    /// Bytes of the serialized value of `new`.
    fn len_of(&self, new: &Self::New<'_>) -> usize;

    /// Whether [push](Self::push) can take one more item of `len` bytes. The sender waits for an acknowledgement
    /// when not.
    fn has_room(&self, len: usize) -> bool;

    /// Keeps `new` as the newest item. Called only after [has_room](Self::has_room) said so, with `item.len` from
    /// [len_of](Self::len_of) and `item.pos` where the item before ended.
    fn push(&mut self, item: SinkItem, new: Self::New<'_>);

    /// The item `at`, 0 is the oldest one; `None` after the last.
    fn item(&self, at: usize) -> Option<SinkItem>;

    /// Forgets the oldest item: the device has it.
    fn pop(&mut self);

    /// Forgets every item: a new session starts.
    fn clear(&mut self);
}

#[cfg(any(feature = "alloc", test))]
pub use vec::VecStore;

#[cfg(any(feature = "alloc", test))]
mod vec {
    extern crate alloc;

    use alloc::collections::VecDeque;
    use alloc::vec::Vec;

    use super::{SinkItem, SinkStore};

    /// Copies of the items on the heap.
    #[derive(Debug, Default)]
    pub struct VecStore {
        items: VecDeque<(SinkItem, Vec<u8>)>,
    }

    impl VecStore {
        /// No items.
        pub const fn new() -> Self {
            Self {
                items: VecDeque::new(),
            }
        }

        /// The bytes of the item `at`, 0 is the oldest one; none after the last.
        pub fn data(&self, at: usize) -> &[u8] {
            self.items.get(at).map_or(&[], |(_, data)| data)
        }
    }

    impl SinkStore for VecStore {
        type New<'a> = &'a [u8];

        fn len_of(&self, new: &&[u8]) -> usize {
            new.len()
        }

        fn has_room(&self, _len: usize) -> bool {
            true
        }

        fn push(&mut self, item: SinkItem, new: &[u8]) {
            self.items.push_back((item, new.to_vec()));
        }

        fn item(&self, at: usize) -> Option<SinkItem> {
            self.items.get(at).map(|(item, _)| *item)
        }

        fn pop(&mut self) {
            self.items.pop_front();
        }

        fn clear(&mut self) {
            self.items.clear();
        }
    }
}
