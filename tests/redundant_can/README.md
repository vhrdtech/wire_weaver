# redundant_can

Tests of redundant CAN (TR-49): nodes on two and three simulated buses that break, are cut in the middle of a message and
come back. `tests/it/cancel.rs` has a test for each case in which waiting frames are taken back, `tests/it/property.rs`
random faults from fixed seeds.
