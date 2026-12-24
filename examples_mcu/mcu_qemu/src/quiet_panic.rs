//! A panic handler without text, for the images that are only weighed (`qemu-flash-*`): `panic-semihosting` formats the
//! message, 2 KB that a firmware's own handler may not have.

// the critical section of Cortex-M0+
use cortex_m as _;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::black_box(());
    }
}
