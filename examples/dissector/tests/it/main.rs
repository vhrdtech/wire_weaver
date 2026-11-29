//! The dissector as a host sees it: the simulated device served over the in-process WebSocket
//! (`wire_weaver_client::in_process::ws_device`), on tokio's paused clock. The `flows_example` module is the example
//! whose output the book shows, run here against the simulated device; its `main` only runs from `cargo run`.

mod book;

#[path = "../../examples/flows.rs"]
#[expect(dead_code, reason = "main runs from cargo run, not here")]
mod flows_example;
