//! Which wakers are of one task, for a list of waiting tasks where each has one place.

use core::task::Waker;

/// Whether both wakers wake one task.
///
/// [`Waker::will_wake`] compares the addresses of the vtables too, and an optimized build can have two of them for one
/// task. Then it says no for a waker and its own clone. The data is the task itself, unless it is null.
#[must_use]
pub fn is_same_task(one: &Waker, other: &Waker) -> bool {
    one.will_wake(other) || (one.data() == other.data() && !one.data().is_null())
}

#[cfg(test)]
pub(crate) mod tests {
    use core::cell::Cell;
    use core::task::{RawWaker, RawWakerVTable, Waker};

    use super::is_same_task;

    /// The clones of [first_waker] have this other vtable, as they can in an optimized build.
    static CLONED: RawWakerVTable =
        RawWakerVTable::new(|data| RawWaker::new(data, &CLONED), woken, woken, |_| ());

    /// Counts a wake-up of the task.
    ///
    /// # Safety
    ///
    /// `data` points to a living counter.
    unsafe fn woken(data: *const ()) {
        // SAFETY: the caller's promise
        let count = unsafe { &*data.cast::<Cell<u32>>() };
        count.set(count.get() + 1);
    }

    /// A waker of the task with this counter. It and its clones stay in the thread and are gone before the counter is.
    pub(crate) fn first_waker(count: &Cell<u32>) -> Waker {
        static FIRST: RawWakerVTable =
            RawWakerVTable::new(|data| RawWaker::new(data, &CLONED), woken, woken, |_| ());
        let data = core::ptr::from_ref(count).cast();
        // SAFETY: the functions only use the counter, which lives long enough
        unsafe { Waker::from_raw(RawWaker::new(data, &FIRST)) }
    }

    #[test]
    fn a_clone_with_another_vtable_is_the_same_task() {
        let [one, other] = [Cell::new(0), Cell::new(0)];
        let [first, second] = [first_waker(&one), first_waker(&other)];
        let clone = first.clone();
        assert!(!clone.will_wake(&first), "two vtables of one task");
        assert!(is_same_task(&clone, &first));
        assert!(!is_same_task(&clone, &second));
    }

    #[test]
    fn wakers_without_data_are_told_apart_by_their_vtable() {
        static OTHER: RawWakerVTable = RawWakerVTable::new(
            |_| RawWaker::new(core::ptr::null(), &OTHER),
            |_| (),
            |_| (),
            |_| (),
        );
        // SAFETY: the functions do nothing
        let other = unsafe { Waker::from_raw(RawWaker::new(core::ptr::null(), &OTHER)) };
        assert!(is_same_task(&other, &other.clone()));
        assert!(!is_same_task(&other, Waker::noop()));
    }
}
