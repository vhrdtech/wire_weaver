//! Nodes on two simulated CAN buses (TR-49), on tokio's paused clock. Every run is the same.

mod age;
mod buses;
mod cancel;
mod chorus_ids;
mod chorus_node;
mod chorus_time;
mod copies;
mod hold;
mod property;
mod station;
mod wakers;
mod window;
