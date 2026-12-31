use std::any::Any;

pub(crate) mod command;
pub(crate) mod commander;
pub(crate) mod core;
pub(crate) mod event_queue;
#[cfg(not(target_arch = "wasm32"))]
mod fine_timer;
// a page has no thread for a finer timer than its own, whole milliseconds
#[cfg(target_arch = "wasm32")]
use crate::rt as fine_timer;
pub(crate) mod live;
#[cfg(feature = "hub")]
pub(crate) mod live_back;
pub(crate) mod medium;
pub(crate) mod rx_dispatcher;
#[cfg_attr(
    not(feature = "rtt"),
    allow(dead_code, reason = "only used with the `rtt` feature")
)]
pub(crate) mod stream;
pub(crate) mod transport;

#[cfg(test)]
pub(crate) mod device_e2e_tests;
#[cfg(test)]
mod flush_e2e_tests;
#[cfg(test)]
mod mount_e2e_tests;
#[cfg(test)]
mod observe_e2e_tests;
#[cfg(test)]
mod sink_e2e_tests;
#[cfg(test)]
mod stream_e2e_tests;

pub(crate) type DeviceHandle = Box<dyn Any + Send>;
