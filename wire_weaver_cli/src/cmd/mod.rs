//! The commands, one module each; every module registers its command with the [`crate::registry`].

pub mod api;
pub mod arm;
pub mod bus;
pub mod call;
pub mod config;
pub(crate) mod elf;
pub(crate) mod explain;
pub mod guard;
pub mod hold;
pub(crate) mod hub;
pub mod hub_holds;
pub mod info;
pub mod introspect;
pub mod lifecycle;
pub(crate) mod list;
pub(crate) mod observe;
pub(crate) mod settings;
pub(crate) mod stream;
pub mod sync;
#[cfg(target_os = "linux")]
pub(crate) mod udev;
pub(crate) mod usb_loopback;
