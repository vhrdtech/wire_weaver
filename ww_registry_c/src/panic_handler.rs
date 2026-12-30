//! The panic handler of the static library, for a C firmware that has none: the firmware's own function.

unsafe extern "C" {
    fn ww_port_panic() -> !;
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    // SAFETY: no conditions of its own
    unsafe { ww_port_panic() }
}
