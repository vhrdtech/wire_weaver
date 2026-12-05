//! Wire types of a crate that has `ww_api` as a dependency and `ww_version` only as a dev-dependency. The code
//! `source_bundle!()` and `wire_version!()` emit names `ww_version` through `ww_api`, so the library builds outside
//! its tests too, where dev-dependencies are not linked.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;

// SOURCE_BUNDLE, SOURCE_API_HASH and SOURCE_WIRE, the line `[package.metadata.wire_weaver]` declares
source_bundle!();

/// The wire line `[package.metadata.wire_weaver]` declares, read by `wire_version!()`.
pub const WIRE: ww_api::ww_version::WireVersion = wire_version!();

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
