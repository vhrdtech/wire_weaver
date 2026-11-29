//! Motor controller demo: a VESC-like field oriented [controller] drives a simulated motor ([plant]), served as a
//! wire_weaver device ([device]) with its ~50 variables as `+observe` properties in three rate tiers, and the host
//! side that observes them and counts what that costs ([host], [stats], [report]).

pub mod args;
pub mod client;
pub mod controller;
pub mod device;
pub mod host;
pub mod plant;
pub mod report;
pub mod stats;
pub mod units;
