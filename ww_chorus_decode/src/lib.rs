#![doc = include_str!("../README.md")]

mod assembly;
mod capture;
mod decoder;
mod event;
mod message;
mod names;
mod requests;
#[cfg(test)]
mod testing;
mod values;

pub use capture::{Candump, CaptureError, CaptureSource, Frame, LINE_MAX, LineError, Record};
pub use decoder::{Decoder, INTERFACES_MAX};
pub use event::{
    Action, Address, Broken, BusError, Event, EventKind, Foreign, LinkMessage, Message, Timed,
};
pub use names::{Names, NamesError, discovery_version};
