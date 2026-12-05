//! Plain wire types on `w1.2`, a stable wire line, with no API root: values a file stores. `source_bundle!()` states
//! the line as `SOURCE_WIRE` beside the bundle (EVO-91).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;

// SOURCE_BUNDLE, SOURCE_API_HASH and SOURCE_WIRE, the line `[package.metadata.wire_weaver]` declares
source_bundle!();

/// What a recorder was doing when it wrote a value.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    ww_repr = u1
)]
pub enum Mode {
    /// Waiting for a start.
    Idle,
    /// Recording.
    Running,
}
