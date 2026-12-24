//! API of the window tests of `tests/serve_trait` (SRV-115, SRV-116), a root of its own: reliable streams whose items
//! are ready faster than anybody reads them, a credit sink, and calls beside them, quick and slow. Its local traits are `Flood` and `LocalFlood`,
//! the same without `Send`.
use ww_api::prelude::*;

#[ww_api_root]
#[effect(edit)]
pub trait FloodApi {
    /// Blocks without end, each ready at once; a resume goes on at any position
    #[stream(Block, reliable)]
    fn blocks();
    /// Readings without end, each ready at once, in batches
    #[stream(Reading, reliable, batched(untimed))]
    fn readings();
    /// Answers at once
    fn ping();
    /// Answers after a minute
    fn wait();
    /// Bytes, taken as fast as they come
    #[credit]
    sink!(upload: [u8]);
}

/// A block: its number and bytes that make it long.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, Clone, PartialEq, Eq))]
pub struct Block<'i> {
    pub number: BlockNumber,
    pub data: RefVec<'i, u8>,
}

/// The number of a block, its position in the stream.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct BlockNumber(pub u32);

/// A reading: a number.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    series,
    final_structure,
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct Reading {
    pub number: u32,
}

/// `Flood`, the API as an async trait.
#[cfg(feature = "local")]
mod local {
    wire_weaver::ww_codegen!(crate::flood::FloodApi, local_trait = "Flood",);
}
#[cfg(feature = "local")]
pub use local::{Flood, FloodDyn};

/// `LocalFlood`, the API as an async trait without `Send`.
#[cfg(feature = "local")]
mod local_not_send {
    wire_weaver::ww_codegen!(
        crate::flood::FloodApi,
        local_trait = "LocalFlood",
        local_trait_send = false,
    );
}
#[cfg(feature = "local")]
pub use local_not_send::{LocalFlood, LocalFloodDyn};
