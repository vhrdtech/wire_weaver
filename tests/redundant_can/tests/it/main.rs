//! Nodes on two simulated CAN buses (TR-49), and in the slots of a schedule (CBUS-23), on tokio's paused clock. Every run is the same.

mod age;
mod buses;
mod cancel;
mod chorus_ids;
mod chorus_node;
mod chorus_time;
mod copies;
mod hold;
mod lag;
mod moves;
mod property;
mod schedule;
mod station;
mod stops;
mod wakers;
mod window;
