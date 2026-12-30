//! The `ww` binary as a person runs it, against a machine behind a real WebSocket.

#[path = "../../src/live.rs"]
#[expect(dead_code, reason = "the unit tests of the crate use the rest")]
mod live;
#[path = "../../src/machine.rs"]
#[expect(dead_code, reason = "the unit tests of the crate use the rest")]
mod machine;

#[cfg(unix)]
mod ww_arm;
