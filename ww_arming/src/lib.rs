//! A program arms a level of a device's API, and the device writes the level's safe values when the program's pings
//! stop (SRV-122).
//!
//! An API mounts [Arming] in each trait level that has to go safe without its program. The level says for how long the
//! device waits and which values are safe:
//!
//! ```ignore
//! #[ww_trait]
//! #[lifecycle(hold = required, time = "500 ms")]
//! trait Motor {
//!     ww_impl!(arming: ww_arming::Arming);
//!     #[safe(false)]
//!     property!(rw enabled: bool);
//! }
//! ```
//!
//! The code generator binds the trait to the level, so a firmware has no handler for it: `ww_device::arming` has the
//! device's side.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_api::shrink_wrap::ArrayString;
use ww_si::units::Item;
use ww_si::{Fixed, Millis, prefix::One};

/// Bytes a device keeps of a program's name: a longer one is cut at a character.
pub const NAME_LEN_MAX: usize = 16;

/// Who has the level it is mounted in, and until when.
///
/// `arm`, `ping` and `disarm` run as they arrive. A device refuses them at a shared time, in a multi request and from
/// the bus: one that waits in the device could outlive its program and keep an output on.
#[ww_trait]
pub trait Arming {
    /// Takes the level for the program `id`, or changes the time and the name of its arming. Sent again after a lost
    /// answer it does the same. Returns the time in force: a program pings every quarter of it.
    ///
    /// `InUse` with the program's name while another one has the level, and while the level is on its way to its safe
    /// values.
    #[effect(edit)]
    fn arm(id: ArmId, take: Take<'i>) -> Millis<UNib32>;

    /// A sign of life. It never takes the level: a program that was gone for too long has to arm it again.
    #[effect(edit)]
    fn ping(id: ArmId) -> Result<(), NotArmed>;

    /// Ends the arming of the program `id`. The answer comes before the safe values are written: [NotArmed] of a later
    /// ping says when they are. Sent again after a lost answer it does nothing more.
    ///
    /// `Refused` for [End::Leave] where the level must not run without a program.
    #[effect(edit)]
    fn disarm(id: ArmId, how: End) -> Result<(), NotArmed>;

    /// Who has the level, and how the last arming ended.
    #[optional]
    property!(ro+observe state: ArmState);
}

/// The secret of one program for all levels it arms: 64 random bits it drew. Who has it can ping and disarm.
///
/// `Debug` doesn't show it. Never log it, print it or list it.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, PartialEq, Eq),
    transparent
)]
pub struct ArmId(u64);

impl ArmId {
    /// An id from 64 random bits.
    pub const fn from_random(bits: u64) -> Self {
        ArmId(bits)
    }
}

impl core::fmt::Debug for ArmId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("ArmId(..)")
    }
}

/// The terms of a program that takes a level.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct Take<'i> {
    /// How long the device waits for a ping, `None` for the time of the API's author or the one a person chose. A
    /// longer one than the level allows is cut.
    pub time: Option<Millis<UNib32>>,
    /// Name of the program, shown to others. The device keeps [NAME_LEN_MAX] bytes.
    pub who: &'i str,
}

/// How a program ends an arming.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = nib
)]
pub enum End {
    /// The program is done.
    Closed,
    /// The program is gone: said for it by a hub.
    Lost,
    /// The outputs stay as they are, nobody watches from here on.
    Leave,
}

/// Why an arming ended.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = nib
)]
pub enum Ended {
    /// The program was done.
    Closed,
    /// No ping came in time, or a hub said that the program is gone.
    Lost,
    /// The outputs stayed as they were: the program left them on, or a person chose that they stay without one.
    Left,
    /// The device was about to restart, to take an update or to lose its power.
    GoingDown,
    /// The device started.
    Start,
}

/// The end of an arming, and how far the device came with the safe values.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq)
)]
pub struct EndRecord {
    /// Why it ended.
    pub why: Ended,
    /// The device is through with the safe values. Until then the level refuses every write.
    pub done: bool,
    /// Safe values the device could not write: an output may still be on.
    pub failed: Fixed<Item, One, UNib32>,
}

/// The program doesn't have the level.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    display,
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = nib
)]
pub enum NotArmed {
    /// The device doesn't know the id at this level: it restarted, another program had the level since, or the program
    /// never armed it.
    UnknownId,
    /// The arming ended.
    Ended(EndRecord),
}

ww_api::api_error!(NotArmed);

/// State of a level.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = nib
)]
pub enum ArmState {
    /// Nobody had it, and nothing was written since the device started.
    Free,
    /// The program `by` has it.
    Armed { by: ArrayString<NAME_LEN_MAX> },
    /// Nobody has it any more. `by` is empty when no program had it.
    Ended {
        by: ArrayString<NAME_LEN_MAX>,
        end: EndRecord,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_never_shown() {
        let id = ArmId::from_random(0x1234_5678_9abc_def0);
        assert_eq!(format!("{id:?}"), "ArmId(..)");
    }
}
