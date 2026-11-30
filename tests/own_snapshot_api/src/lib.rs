//! Plain wire types on `w0`, the design line, with no API root: the values a recorder writes into a file, which
//! carries this crate's bundle so a reader decodes them without the crate (EVO-86).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::Millis;

// --8<-- [start:embed]
// SNAPSHOT_BUNDLE and SNAPSHOT_API_HASH, from api_snapshots/own_snapshot_api_<version>.ron
own_snapshot!();
// --8<-- [end:embed]

/// One reading a recorder writes.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Clone, Debug, PartialEq))]
pub struct Reading {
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
