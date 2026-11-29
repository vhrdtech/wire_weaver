//! What every bin of this board shares: why the chip last reset, and what it saved before a crash.
//!
//! A `HardFault` ([hard_fault]) or a panic (the `#[panic_handler]` below) saves a crash record (cause, uptime,
//! registers, stack words, message) in `.uninit` RAM through `bedrock_crash`, then resets. At the next start
//! [boot] reads the reset flags, finds the record and logs both, so the first lines of the log say why the board
//! rebooted. The record survives resets, not power loss; it stays until the next power cycle.
//!
//! ES0548 2.2.7 "SRAM contents corrupted upon entry in Standby" (silicon revision A only, no workaround) would
//! corrupt the record too; these bins never enter Standby, and a corrupted record fails its CRC and is dropped.
#![no_std]

use core::sync::atomic::{AtomicI16, Ordering};

use bedrock_crash::Cause;
use bedrock_crash::stm32::ResetFlags;
use cortex_m_rt::ExceptionFrame;
use defmt::{error, info};

// --8<-- [start:boot]
/// Reads the reset cause and the crash record kept across the reset, counts the boot and logs them. Call it once,
/// first thing in `main` (after the RTT channels are set up, so its lines reach the log).
///
/// Not inlined: the record's copy (376 bytes) then sits on the stack only during this call, not in every poll of
/// the main task's frame.
#[inline(never)]
pub fn boot() {
    // no build id: a host matches the record to the ELF it flashed
    let snapshot = bedrock_crash::boot(reset_cause(), &[]);
    let v = snapshot.view();
    info!("last reset: {}, boot {}", v.cause, v.boot_count);
    if let Some(c) = v.crash {
        error!(
            "crash {=u32} boot(s) ago, {} ms after its boot: {=str}",
            c.boots_since,
            c.uptime_ms.unwrap_or(0),
            c.message
        );
        if let Some(r) = c.regs {
            error!(
                "pc={=u32:#010x} lr={=u32:#010x} sp={=u32:#010x} xpsr={=u32:#010x}",
                r.pc, r.lr, r.sp, r.xpsr
            );
        }
    }
}
// --8<-- [end:boot]

/// The reset flags in RCC_CSR (RM0444 Rev 5 5.4.24), cleared with RMVF so the next reset starts
/// fresh. The G0 has no brown-out flag: a brown-out reset sets PWRRSTF, which counts as a power-on.
fn reset_cause() -> Cause {
    const RCC_CSR: *mut u32 = 0x4002_1060 as *mut u32;
    // SAFETY: an RCC register, always clocked; read once at boot
    let v = unsafe { RCC_CSR.read_volatile() };
    let bit = |n: u32| v & (1 << n) != 0;
    let flags = ResetFlags {
        option_bytes: bit(25),         // OBLRSTF
        pin: bit(26),                  // PINRSTF
        power_on: bit(27),             // PWRRSTF
        software: bit(28),             // SFTRSTF
        independent_watchdog: bit(29), // IWDGRSTF
        window_watchdog: bit(30),      // WWDGRSTF
        low_power: bit(31),            // LPWRRSTF
        ..ResetFlags::default()
    };
    // SAFETY: sets RMVF, writes the other bits back unchanged
    unsafe { RCC_CSR.write_volatile(v | 1 << 23) };
    flags.cause()
}

/// Time since boot, saved with a crash. Reads the embassy time driver's timer: safe in a fault handler.
fn uptime_ms() -> Option<u64> {
    Some(embassy_time::Instant::now().as_millis())
}

// --8<-- [start:hard_fault]
/// The body of a `HardFault` handler: saves the fault for the next boot and resets, so a USB device comes back.
/// Nothing here logs: that may fault again.
///
/// # Safety
///
/// Call it from the `HardFault` handler only, with the frame cortex-m-rt passes and `exc_return` from
/// `bedrock_crash::exc_return!()`, the handler's first statement.
pub unsafe fn hard_fault(ef: &ExceptionFrame, exc_return: u32) -> ! {
    // SAFETY: called from the HardFault handler, as this function requires
    unsafe { bedrock_crash::capture_fault(ef, exc_return, uptime_ms()) };
    bedrock_crash::reset()
}
// --8<-- [end:hard_fault]

/// Saves the panic for the next boot, logs it and resets. With a debugger attached it stops instead, as
/// panic-probe does, so `probe-rs run` shows the backtrace.
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    bedrock_crash::capture_panic(info, uptime_ms());
    error!("{}", defmt::Display2Format(info));
    bedrock_crash::panic_reset()
}

/// The last interrupt that has no handler, as its raw IRQ number, for a debugger to read.
static UNHANDLED_IRQ: AtomicI16 = AtomicI16::new(0);

/// The body of `DefaultHandler`: records the IRQ number and returns. It can't log or count: that may fault again.
pub fn unhandled_irq(irqn: i16) {
    UNHANDLED_IRQ.store(irqn, Ordering::Relaxed);
}
