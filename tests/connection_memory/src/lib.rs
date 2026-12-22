//! An allocator that counts what a server's thread and its clients' hold. See `tests/memory.rs`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

/// Bytes one side holds now, and the most it held since the last [Side::watch].
#[derive(Debug)]
pub struct Side {
    held: AtomicIsize,
    peak: AtomicIsize,
    /// Allocations of at least [LONG_LEN].
    long: AtomicUsize,
}

/// An allocation of this many bytes or more was made for a long message, not for bookkeeping.
pub const LONG_LEN: usize = 256 * 1024;

/// What the threads of [serve_here] hold.
pub static SERVER: Side = Side::new();
/// What every other thread holds.
pub static CLIENT: Side = Side::new();

thread_local! {
    /// This thread is the server's.
    static IS_SERVER: Cell<bool> = const { Cell::new(false) };
}

/// Count this thread's memory as the server's from now on.
pub fn serve_here() {
    IS_SERVER.set(true);
}

impl Side {
    const fn new() -> Self {
        Side {
            held: AtomicIsize::new(0),
            peak: AtomicIsize::new(0),
            long: AtomicUsize::new(0),
        }
    }

    fn of_thread() -> &'static Side {
        if IS_SERVER.try_with(Cell::get).unwrap_or(false) {
            &SERVER
        } else {
            &CLIENT
        }
    }

    fn add(&self, len: usize) {
        let len_signed = len.cast_signed();
        let held = self.held.fetch_add(len_signed, Ordering::Relaxed) + len_signed;
        self.peak.fetch_max(held, Ordering::Relaxed);
        if len >= LONG_LEN {
            self.long.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn remove(&self, len: usize) {
        self.held.fetch_sub(len.cast_signed(), Ordering::Relaxed);
    }

    /// Bytes held now.
    pub fn held(&self) -> isize {
        self.held.load(Ordering::Relaxed)
    }

    /// The most bytes held since the last [Side::watch].
    pub fn peak(&self) -> isize {
        self.peak.load(Ordering::Relaxed)
    }

    /// Allocations of at least [LONG_LEN] since the last [Side::watch].
    pub fn long(&self) -> usize {
        self.long.load(Ordering::Relaxed)
    }

    /// Forget the peak and the long allocations so far.
    pub fn watch(&self) {
        self.peak.store(self.held(), Ordering::Relaxed);
        self.long.store(0, Ordering::Relaxed);
    }
}

/// The system's allocator, counting what each side holds.
#[derive(Debug)]
pub struct Counting;

// SAFETY: every call goes to System as it came; the counts are bookkeeping only
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Side::of_thread().add(layout.size());
        // SAFETY: the caller's contract, passed on
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        Side::of_thread().add(layout.size());
        // SAFETY: the caller's contract, passed on
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        Side::of_thread().remove(layout.size());
        // SAFETY: the caller's contract, passed on
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let side = Side::of_thread();
        side.remove(layout.size());
        side.add(new_size);
        // SAFETY: the caller's contract, passed on
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}
