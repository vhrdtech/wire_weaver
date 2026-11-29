//! API of the shared bench example device: a test fixture on a lab bench with two CAN buses and the supply voltage
//! of the board under test, used by several programs at once through the ww hub (book example A10).
//!
//! Each bus is a resource one program can claim through the hub for a while: a bit rate sweep takes `bus[0]`, and
//! the other programs' sends there are refused until it lets go, while reads and the supply stream stay open.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::{Kilo, Milli, One};
use ww_si::units::{BitPerSecond, Frame, Volt};
use ww_si::{Fixed, Range};

/// The supply voltage of the board under test, in steps of 1 mV.
pub type Supply = Fixed<Volt, Milli, u16>;
/// A CAN bus's bit rate: 10 kbit/s to 1 Mbit/s in steps of 1 kbit/s.
pub type Bitrate = Fixed<BitPerSecond, Kilo, u16, Range<10, 1_000>>;
/// A count of CAN frames.
pub type Frames = Fixed<Frame, One, u32>;

// --8<-- [start:root]
/// A test fixture with two CAN buses, shared by several programs through the ww hub.
#[ww_api_root]
#[effect(edit)]
pub trait Fixture {
    /// The supply voltage of the board under test, ten readings a second.
    stream!(supply: Supply);
    /// The two CAN buses; a program claims one through the hub to have it to itself.
    #[claim]
    #[shares(index = 0, pins = "PA11, PA12", peripherals = "FDCAN1")]
    #[shares(index = 1, pins = "PB12, PB13", peripherals = "FDCAN2")]
    #[label("CAN1, front", "CAN2, back")]
    ww_impl!(bus[]: Bus);
}
// --8<-- [end:root]

// --8<-- [start:bus]
/// One CAN bus of the fixture.
#[ww_trait]
#[effect(edit)]
pub trait Bus {
    /// Sends a frame with this identifier; returns the frames sent so far.
    fn send(id: FrameId) -> Result<Frames, BusError>;
    /// Frames sent so far: a read, open to every program while another one holds a claim on the bus.
    #[effect(read)]
    fn sent() -> Frames;
    /// The bus's bit rate.
    property!(rw bitrate: Bitrate);
}
// --8<-- [end:bus]

/// A CAN frame's 11-bit identifier.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct FrameId(pub u16);

/// Why a bus refused to send.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy),
    ww_repr = unib32,
    display
)]
pub enum BusError {
    /// The identifier doesn't fit in 11 bits.
    BadId,
}

ww_api::api_error!(BusError);
