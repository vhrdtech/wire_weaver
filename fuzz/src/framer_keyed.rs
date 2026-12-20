#![no_main]

//! See `fuzz::keyed`.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    fuzz::keyed::framer_keyed(data);
});
