#![no_main]

//! See `fuzz::uart`.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    fuzz::uart::uart_line(data);
});
