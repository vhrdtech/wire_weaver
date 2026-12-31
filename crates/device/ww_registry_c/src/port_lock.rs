//! The critical section of the static library: the firmware's own lock.

use critical_section::RawRestoreState;

unsafe extern "C" {
    fn ww_port_lock() -> u32;
    fn ww_port_unlock(state: u32);
}

struct PortLock;

critical_section::set_impl!(PortLock);

// SAFETY: the header asks the firmware for a lock that turns interrupts off and nests, which is what `Impl` needs on
// a single core
unsafe impl critical_section::Impl for PortLock {
    unsafe fn acquire() -> RawRestoreState {
        // SAFETY: no conditions of its own
        unsafe { ww_port_lock() }
    }

    unsafe fn release(state: RawRestoreState) {
        // SAFETY: `state` is what the matching `acquire` gave
        unsafe { ww_port_unlock(state) }
    }
}
