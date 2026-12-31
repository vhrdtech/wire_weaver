//! Names of the files in [runtime_dir](crate::runtime_dir) that the hub and its clients agree on.

/// The hub's socket (on Windows the pipe named after it).
pub const HUB_SOCKET: &str = "hub.sock";
/// Held exclusively by the running hub for its whole life (an OS file lock, released on a crash): one hub per user,
/// and a socket file without it held is stale.
pub const HUB_LOCK: &str = "hub.lock";
/// Lock files of the devices' holders (CLT-38), one per device key, and the sockets of direct holders that hand
/// their device to the hub when asked (CLT-43).
pub const HOLDERS_DIR: &str = "holders";
/// Held by whoever starts a hub, so two programs starting one at once end up with one.
pub const HUB_START_LOCK: &str = "hub.start.lock";
/// The open counter of each device (CLT-39): when it was opened lately, one file per device key.
pub const OPENS_DIR: &str = "opens";
/// The log of the hubs that clients start, with what they print to stderr. The hub holds it to a size.
pub const HUB_LOG: &str = "hub.log";
