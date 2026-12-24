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

// --8<-- [start:type_bundle]
/// What [settings::Text] is, for a program that shows and edits its values without this crate.
pub const TEXT_MODEL: &[u8] = type_bundle!(crate::settings::Text);
// --8<-- [end:type_bundle]
/// What [Level] is: an enum that reaches nothing else.
pub const LEVEL_MODEL: &[u8] = type_bundle!(crate::Level);

/// Settings of a program that writes samples as text.
pub mod settings {
    use super::*;

    /// How samples are written as text.
    #[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Clone, Debug, PartialEq))]
    pub struct Text<'i> {
        /// Between two values.
        pub separator: &'i str,
        /// The time between two lines.
        pub every: Millis<u32>,
        /// The levels left out.
        pub without: RefVec<'i, Level>,
    }
}
