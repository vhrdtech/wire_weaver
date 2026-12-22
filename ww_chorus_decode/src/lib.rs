#![doc = include_str!("../README.md")]

mod assembly;
mod capture;
mod decoder;
mod event;
mod interfaces;
mod message;
mod names;
mod requests;
#[cfg(test)]
mod testing;
mod values;

pub use capture::{Candump, CaptureError, CaptureSource, Frame, LINE_MAX, LineError, Record};
pub use decoder::Decoder;
pub use event::{
    Action, Address, Broken, BusError, Event, EventKind, Foreign, LinkMessage, Message, Timed,
};
pub use interfaces::{INTERFACES_MAX, OPEN_MAX};
pub use names::{Names, NamesError, discovery_version};
