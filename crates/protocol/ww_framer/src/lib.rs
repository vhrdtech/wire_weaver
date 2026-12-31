//! Packs small WireWeaver messages into one packet and splits a big one across several: [`Tx`] on the sending
//! side, [`FramedRx`] (or [`owned::FramedRxOwned`] with `std`) reassembling pieces back into messages on the
//! receiving side. `no_std` and allocation-free by default; the `std` feature adds owned, allocating variants.
#![no_std]
// Framers only report "does not fit", there is nothing more to put in the error.
#![allow(
    clippy::result_unit_err,
    reason = "the only failure is that the message does not fit, there is nothing to add"
)]

#[cfg(feature = "std")]
extern crate alloc;

pub mod can;
pub mod crc;
pub mod framed;
pub mod framed_rx;
#[cfg(feature = "std")]
pub mod owned;
pub mod pieces;
pub mod prefix;
mod tests;
pub mod traits;
pub mod tx;
pub mod uart;

pub use framed_rx::{Carry, FramedRx, SlotStats};
#[cfg(feature = "std")]
pub use owned::{FramedRxOwned, TxOwned};
pub use pieces::{Piece, Pieces, pieces};
pub use tx::Tx;

/// Generation of the frame layout, sent in the link setup hello (`ww_link::Hello`): it counts only breaks of the
/// bytes a framer writes, additions never change it. A peer of another generation can't read this one's frames, and
/// the hello, frozen per medium, is what tells the two apart. It is the line of the crate's wire version,
/// `[package.metadata.wire_weaver] wire` in its `Cargo.toml` ([shrink_wrap::wire_line]).
pub const GENERATION: u8 = shrink_wrap::generation_from_manifest!();

/// Marks the configuration types (head, checksum, tail, prefix) a framer is generic over without holding any of
/// them, so a framer is `Send` and `Sync` whatever they are.
pub(crate) type ConfigMarker<T> = core::marker::PhantomData<fn() -> T>;

#[cfg(all(feature = "very_large", not(feature = "large")))]
compile_error!("Doesn't make sense having 'very_large' feature enabled, but not 'large'");
