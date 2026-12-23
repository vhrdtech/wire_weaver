//! What brackets a measured step of `qemu-staged`, `qemu-chorus` and `qemu-client`: the marks `qemu_icount` counts instructions
//! between, and a painted stack that shows how deep the step went.

/// Bytes of stack painted below `main`'s frame before each measured step: more than any step takes.
const PAINT_BYTES: usize = 8 * 1024;
/// The paint pattern.
const PAINT: u32 = 0xA5A5_A5A5;

/// Paints [PAINT_BYTES] below the caller's stack pointer and returns that stack pointer.
#[inline(never)]
pub fn paint() -> usize {
    let top = cortex_m::register::msp::read() as usize;
    // this function's own frame sits right below `top`: left alone
    for addr in (top - PAINT_BYTES..top - 64).step_by(4) {
        // SAFETY: free stack below the live frames (64 KB of RAM, the bench's frames take a few KB), written
        // before the measured step uses it
        unsafe { (addr as *mut u32).write_volatile(PAINT) }
    }
    top
}

/// Bytes below `top` written since [paint]: the deepest stack of the steps in between.
#[inline(never)]
pub fn high_water(top: usize) -> usize {
    let mut addr = top - PAINT_BYTES;
    // SAFETY: the same painted range as in `paint`
    while addr < top && unsafe { (addr as *const u32).read_volatile() } == PAINT {
        addr += 4;
    }
    top - addr
}

/// Where `qemu_icount` starts to count.
#[inline(never)]
pub fn mark_start() {
    // SAFETY: a `nop` touches no memory, stack or flags
    unsafe { core::arch::asm!("nop", options(nostack, preserves_flags)) }
}

/// Where it stops.
#[inline(never)]
pub fn mark_end() {
    // SAFETY: two `nop`s touch no memory, stack or flags
    unsafe { core::arch::asm!("nop", "nop", options(nostack, preserves_flags)) }
}
