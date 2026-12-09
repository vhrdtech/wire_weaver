//! An API whose own integration test generates code for it: `ww_codegen!(own_tests_api::OwnTests, ..)` in
//! `tests/it` names the package's library, which the package does not list as a dependency (API-77).
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;

/// A switch to arm and disarm.
#[ww_api_root]
pub trait OwnTests {
    /// Arms the switch, or disarms it.
    #[effect(actuate)]
    fn arm(on: bool);
}
