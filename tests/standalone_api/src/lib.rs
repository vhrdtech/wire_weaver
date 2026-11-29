//! Test API using the types of `standalone_units`, a dependency that isn't a wire_weaver API crate (API-60). Used
//! by `tests/standalone`.
#![cfg_attr(not(feature = "std"), no_std)]

// --8<-- [start:reexport]
/// Re-exported, so crates depending on this one name its types (and generated code in them does) without a
/// dependency of their own.
pub use standalone_units;
// --8<-- [end:reexport]
use standalone_units::units::{Ampere, Volt};
use standalone_units::{Milli, Reading, Source};
use ww_api::prelude::*;

#[ww_api_root]
#[effect(edit)]
pub trait Standalone {
    /// Supply voltage and how it was found.
    fn supply() -> Supply;
    fn set_limit(current: Milli<Ampere>);
    /// The last reading, a type whose `#[default]` field is behind `cfg_attr` too.
    fn last_reading() -> Reading;
    property!(ro limit: Milli<Ampere>);
}

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq)
)]
pub struct Supply {
    pub voltage: Milli<Volt>,
    pub source: Source,
}
