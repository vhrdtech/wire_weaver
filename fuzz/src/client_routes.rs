#![no_main]

//! What a board sends to the streams, observed properties and sinks of the client of firmware (CLT-127, CLT-128,
//! CLT-129): the steps and what they check are in `ww_device::client::check` (public under `cargo fuzz`'s
//! `--cfg fuzzing`), shared with the unit tests.

use libfuzzer_sys::fuzz_target;
use ww_device::client::check;

fuzz_target!(|data: &[u8]| {
    check::receive(data);
});
