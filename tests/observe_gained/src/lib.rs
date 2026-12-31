//! A property that gains `+observe` on its wire line (EVO-118), end to end: generated clients of the old and of the
//! new revision of `observe_gained_api` against generated servers of each, on the simulated WebSocket (TR-22) and
//! tokio's paused clock.

#[cfg(test)]
mod client;
#[cfg(test)]
mod server;
#[cfg(test)]
mod tests;
