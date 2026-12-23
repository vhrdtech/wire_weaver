#![no_main]

//! See `fuzz::client`.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    fuzz::client::receive(data);
});
