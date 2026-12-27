//! A level of a device's API that a program arms, pings and disarms (SRV-118, a trial).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::units::Item;
use ww_si::{Fixed, Millis, prefix::One};

/// Mounted in the level it covers, whose outputs go to their safe values when the pings stop.
#[ww_trait]
pub trait Arming {
    /// With `take`: takes the level for the program `id`, or changes its time. `InUse` with the holder's name when
    /// another one has it. Without: a sign of life, which never takes. `WrongState` when `id` doesn't have the level,
    /// any more. Returns the time in force.
    #[effect(read)]
    fn arm(id: ArmId, take: Option<Take<'i>>) -> Millis<UNib32>;
    /// Ends it. `WrongState` when `id` never had the level, `Refused` for `Leave` where the level has to be armed.
    #[effect(read)]
    fn disarm(id: ArmId, how: End);
    /// Who has the level, and how the last one ended.
    property!(ro+observe state: ArmState<'i>);
}

/// [Arming] without its `state`: what the trait costs next to the requests of holds, which show no state either.
#[ww_trait]
pub trait ArmingCalls {
    /// See [Arming].
    #[effect(read)]
    fn arm(id: ArmId, take: Option<Take<'i>>) -> Millis<UNib32>;
    /// See [Arming].
    #[effect(read)]
    fn disarm(id: ArmId, how: End);
}

/// 64 random bits a program drew, the same for all levels it arms. Never shown.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Clone, Copy, PartialEq, Eq)
)]
pub struct ArmId(pub u64);

impl core::fmt::Debug for ArmId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("ArmId(..)")
    }
}

/// The terms of a program that takes a level.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug))]
pub struct Take<'i> {
    /// How long the device waits for a ping, `None` for the author's time.
    pub time: Option<Millis<UNib32>>,
    /// Name of the program.
    pub who: &'i str,
}

/// How a program ends it.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = nib
)]
pub enum End {
    /// The program is done.
    Closed,
    /// The program is gone.
    Lost,
    /// The outputs stay as they are.
    Leave,
}

/// Why it ended.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = nib
)]
pub enum Ended {
    /// The program is done.
    Closed,
    /// No ping came, or the program is gone.
    Lost,
    /// The outputs stay as they are.
    Left,
    /// The device went down.
    GoingDown,
    /// The device started.
    Start,
}

/// State of a level.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug), ww_repr = nib)]
pub enum ArmState<'i> {
    /// Nobody had it since the device started.
    Free,
    /// A program has it.
    Armed { by: &'i str },
    /// Nobody has it any more.
    Ended {
        by: &'i str,
        why: Ended,
        /// The outputs are safe.
        done: bool,
        /// Safe values the device could not write.
        failed: Fixed<Item, One, UNib32>,
    },
}
