//! Fixture for the generated std client's own doc comments (TEST-47, P2401#21dec-1322): a root method, and a
//! nested level with no doc comment of its own, so the client's accessor must fall back to a generated one.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;

#[ww_api_root]
pub trait RootApi {
    /// Say hi.
    #[effect(read)]
    fn hello() -> u32;
    ww_impl!(sub: SubApi);
}

#[ww_trait]
#[effect(edit)]
pub trait SubApi {
    /// Double `n`.
    fn double(n: u32) -> u32;
}
