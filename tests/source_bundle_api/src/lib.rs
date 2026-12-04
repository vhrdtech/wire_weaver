//! Plain wire types on `w0`, the design line, with no API root: the values a recorder writes into a file, which
//! carries this crate's bundle made from the source, so a reader decodes them without the crate or any snapshot
//! (EVO-89).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::Millis;

// --8<-- [start:embed]
// SOURCE_BUNDLE and SOURCE_API_HASH, made from this crate's source and exact_units' (through ww_si)
source_bundle!();
// --8<-- [end:embed]

/// One sample a recorder writes.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Clone, Debug, PartialEq))]
pub struct Sample {
    /// Time since the recording started.
    pub at: Millis<u32>,
    /// What the input read.
    pub level: Level,
}

/// Level of an input.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    ww_repr = u1
)]
pub enum Level {
    /// Low.
    Low,
    /// High.
    High,
}
