//! Line 3 at w3.0, added beside lines 1 and 2 in 3.0.0, after line 2's w2.1. What broke against line 2, each of a
//! kind the line 1 to 2 break didn't have:
//! - The stream sends batches: `samples` carries a [Batch] of temperatures of one input with the first one's number,
//!   no longer one `Sample` per item. A host wanting single samples splits each batch.
//! - The tree moved: `uptime` and `self_test` are in a new sub-level, `health`, so their paths changed. `self_test`
//!   is the same resource renamed `check_sensor`, marked `#[moved_from]`, so its identity name stays `self_test`;
//!   `uptime` changed too, so it is a new one.
//! - `gain` is renamed `amp_gain` in the same trait, marked `#[moved_from]`: its identity name stays `gain`, so
//!   recorders keep its track ids (STD-125).
//! - `uptime` is in milliseconds in a `u64`, was whole seconds in a `u32`: a host model in seconds can't hold it.

use super::common::{Channel, Command, Config, Indication, Mode, RateError, Sample, SelfTestError};
use ww_api::prelude::*;
use ww_si::origins::Celsius;
use ww_si::prefix::{Centi, Milli};
use ww_si::units::{Item, Kelvin, Ratio, Sample as SampleUnit, Second};
use ww_si::{Fixed, IndexFrom1, Point, Range, Seq};

// --8<-- [start:root]
#[ww_api_root]
#[effect(edit)]
pub trait Thermo {
    /// Sets the sampling rate and mode together. `Busy` while a triggered sample is running.
    fn configure(config: Config) -> Result<(), RateError>;
    /// Takes one sample now, whatever the mode.
    fn read_once() -> Sample;
    property!(rw mode: Mode);
    /// Amplifier gain, observable: the device changes it itself on overload.
    #[moved_from(w2.1, Thermo::gain)]
    property!(rw+observe amp_gain: Fixed<Ratio, Centi, u16, Range<100, 1600>>);
    /// Samples in batches while `mode` is `Continuous`, and a burst of consecutive samples per `Command::Trigger`.
    stream!(samples: Batch<'i>);
    /// Commands for the sampler, in order.
    sink!(commands: Command);
    /// Input channels, 0-based on the wire.
    ww_impl!(channel[]: Channel);
    /// The status LED, a stand-in for a `ww_stdlib` trait every line shares.
    ww_impl!(indication: Indication);
    /// Adds `offset` to every sample from now on.
    fn calibrate(offset: Fixed<Kelvin, Milli, i32>);
    /// Uptime and the sensor check, moved here from the root.
    ww_impl!(health: Health);
}
// --8<-- [end:root]

// --8<-- [start:health]
#[ww_trait]
#[effect(edit)]
pub trait Health {
    /// Time since boot.
    property!(ro uptime: Fixed<Second, Milli, u64>);
    /// Checks the sensor.
    #[moved_from(w2.1, Thermo::self_test)]
    fn check_sensor() -> Result<(), SelfTestError>;
}
// --8<-- [end:health]

/// Consecutive readings of one input: `temps[i]` is sample number `first + i`.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, PartialEq, Eq, Clone))]
pub struct Batch<'i> {
    pub first: Seq<SampleUnit, u16>,
    pub input: IndexFrom1<Item, u8, Range<1, 4>>,
    pub temps: RefVec<'i, Point<Celsius, Fixed<Kelvin, Milli, i32>>>,
}
