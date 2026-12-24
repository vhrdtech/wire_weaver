#![no_main]

//! See `fuzz::bus`.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    fuzz::bus::receive(data);
});
