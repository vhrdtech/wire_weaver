//! A value in a `static` that one owner at a time may change, also over an `await`: a `RefCell` for tasks and
//! interrupts.

use core::cell::{Cell, UnsafeCell};
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::ptr::NonNull;

use critical_section::Mutex;

/// Whether something is lent.
struct Flag(Mutex<Cell<bool>>);

impl Flag {
    fn set(&self, is_lent: bool) -> bool {
        critical_section::with(|cs| self.0.borrow(cs).replace(is_lent))
    }
}

/// Lends its value to one owner at a time.
pub(super) struct LendCell<T: ?Sized> {
    is_lent: Flag,
    value: UnsafeCell<T>,
}

// SAFETY: `value` is reached only through a `Lent`, and `is_lent`, changed in a critical section, allows one of them
// at a time. The value moves between contexts that way, hence `T: Send`.
unsafe impl<T: ?Sized + Send> Sync for LendCell<T> {}

impl<T> LendCell<T> {
    pub(super) const fn new(value: T) -> Self {
        Self {
            is_lent: Flag(Mutex::new(Cell::new(false))),
            value: UnsafeCell::new(value),
        }
    }
}

impl<T: ?Sized> LendCell<T> {
    /// The value, `None` while somebody else has it.
    pub(super) fn lend(&self) -> Option<Lent<'_, T>> {
        if self.is_lent.set(true) {
            return None;
        }
        // SAFETY: the pointer of a live `UnsafeCell` is not null.
        let value = unsafe { NonNull::new_unchecked(self.value.get()) };
        Some(Lent {
            flag: &self.is_lent,
            value,
            owner: PhantomData,
        })
    }
}

/// The value of a [LendCell], given back when this is dropped.
pub(super) struct Lent<'a, T: ?Sized> {
    flag: &'a Flag,
    /// Not a reference: it would still count as one while `drop` gives the value to the next owner.
    value: NonNull<T>,
    owner: PhantomData<&'a mut T>,
}

// SAFETY: it is a `&mut T` and a reference to a `Mutex`.
unsafe impl<T: ?Sized + Send> Send for Lent<'_, T> {}
// SAFETY: a shared one gives out `&T` alone.
unsafe impl<T: ?Sized + Sync> Sync for Lent<'_, T> {}

impl<'a, const N: usize> Lent<'a, [u8; N]> {
    /// The same bytes, their number no longer in the type.
    pub(super) fn into_slice(self) -> Lent<'a, [u8]> {
        let (flag, value) = (self.flag, self.value);
        // the new one gives it back
        core::mem::forget(self);
        Lent {
            flag,
            value,
            owner: PhantomData,
        }
    }
}

impl<T: ?Sized> Deref for Lent<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: the flag makes this the only `Lent` of a value that outlives it; `&self` allows shared references.
        unsafe { self.value.as_ref() }
    }
}

impl<T: ?Sized> DerefMut for Lent<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as in `deref`; `&mut self` makes it the only reference.
        unsafe { self.value.as_mut() }
    }
}

impl<T: ?Sized> Drop for Lent<'_, T> {
    fn drop(&mut self) {
        self.flag.set(false);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    #[test]
    fn one_owner_at_a_time() {
        let cell = LendCell::new([1u8, 2]);
        let mut first = cell.lend().unwrap();
        assert!(cell.lend().is_none(), "it is lent");
        first[0] = 7;
        let slice = first.into_slice();
        assert!(cell.lend().is_none(), "the slice is the same loan");
        assert_eq!(&*slice, [7, 2]);
        drop(slice);
        assert_eq!(*cell.lend().unwrap(), [7, 2]);
    }

    #[test]
    fn owners_on_two_threads() {
        static CELL: LendCell<u32> = LendCell::new(0);
        const EACH: u32 = 200;
        let add = || {
            let mut left = EACH;
            while left > 0 {
                if let Some(mut value) = CELL.lend() {
                    *value += 1;
                    left -= 1;
                }
                std::thread::yield_now();
            }
        };
        std::thread::scope(|scope| {
            scope.spawn(add);
            scope.spawn(add);
        });
        assert_eq!(*CELL.lend().unwrap(), 2 * EACH);
    }
}
