//! Memory for the tests of this crate: a `static`, as a firmware has it, which Miri doesn't call leaked.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

/// `N` words that one test takes, once.
pub(crate) struct Memory<const N: usize> {
    words: UnsafeCell<[u64; N]>,
    is_taken: AtomicBool,
}

// SAFETY: `take` gives the words away once
unsafe impl<const N: usize> Sync for Memory<N> {}

impl<const N: usize> Memory<N> {
    pub const fn new() -> Self {
        Memory {
            words: UnsafeCell::new([0; N]),
            is_taken: AtomicBool::new(false),
        }
    }

    /// The words, all 0.
    #[expect(
        clippy::mut_from_ref,
        reason = "`is_taken` lets one call through, as `static_cell` does"
    )]
    pub fn take(&'static self) -> &'static mut [u64; N] {
        let was_taken = self.is_taken.swap(true, Ordering::Relaxed);
        assert!(!was_taken, "each test has memory of its own");
        // SAFETY: taken once, so this is the only reference
        unsafe { &mut *self.words.get() }
    }
}
