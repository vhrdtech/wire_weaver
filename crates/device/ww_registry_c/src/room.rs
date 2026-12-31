//! The memory for the items of the C side, taken piece by piece from what the caller gave.

use core::mem::MaybeUninit;

use crate::item::Item;

/// Items not used yet.
pub(crate) struct Room {
    free: &'static mut [MaybeUninit<Item>],
}

impl Room {
    pub fn new(free: &'static mut [MaybeUninit<Item>]) -> Self {
        Room { free }
    }

    /// Room for one item, `None` when all is used.
    pub fn item(&mut self) -> Option<&'static mut MaybeUninit<Item>> {
        self.take(1)?.first_mut()
    }

    /// The room of `items` items as places for `N` values each of `T`, of which one is at most as long as an item
    /// divided by `N`.
    pub fn places<T, const N: usize>(
        &mut self,
        items: usize,
    ) -> Option<&'static mut [MaybeUninit<T>]> {
        const {
            assert!(N * size_of::<T>() <= size_of::<Item>(), "N fit an item");
            assert!(
                align_of::<T>() <= align_of::<Item>(),
                "an item's place is aligned for it"
            );
        };
        let items = self.take(items)?;
        let len = items.len() * N;
        // SAFETY: aligned and long enough as checked above, borrowed for good and by nothing else, and `MaybeUninit`
        // asks nothing of the content
        Some(unsafe { core::slice::from_raw_parts_mut(items.as_mut_ptr().cast(), len) })
    }

    fn take(&mut self, items: usize) -> Option<&'static mut [MaybeUninit<Item>]> {
        if items > self.free.len() {
            return None;
        }
        let free = core::mem::take(&mut self.free);
        let (taken, rest) = free.split_at_mut_checked(items)?;
        self.free = rest;
        Some(taken)
    }
}

/// Fill the first places of `room` with `values`; `None` when there are more values than places.
pub(crate) fn fill<T>(
    room: &'static mut [MaybeUninit<T>],
    values: impl Iterator<Item = T>,
) -> Option<&'static mut [T]> {
    let mut len = 0;
    for value in values {
        room.get_mut(len)?.write(value);
        len += 1;
    }
    let written: *mut [MaybeUninit<T>] = room.get_mut(..len)?;
    // SAFETY: the loop wrote the first `len` places, and the room is borrowed for good
    Some(unsafe { &mut *(written as *mut [T]) })
}
