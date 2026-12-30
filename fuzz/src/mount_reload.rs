#![no_main]

//! See `fuzz::mount`.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    fuzz::mount::reload(data);
});
