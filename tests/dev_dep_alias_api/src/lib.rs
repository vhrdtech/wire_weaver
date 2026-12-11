//! API whose types are aliases of `alias_paths_types` over `ww_si`, which this crate has only as a dev-dependency.
//! Its local trait `Clocks` is generated into the library, where dev-dependencies are not linked: it compiles only
//! if generated code names the types by their aliases, not through `ww_si`.
use alias_paths_types::SessionTime;
use alias_paths_types::limits::Timeout;
use ww_api::prelude::*;

#[ww_api_root]
#[effect(edit)]
pub trait Clock {
    /// The time `timeout` after `at`.
    fn after(at: SessionTime, timeout: Timeout) -> SessionTime;
}

/// `Clocks`, the API as an async trait.
mod local {
    wire_weaver::ww_codegen!(crate::Clock, local_trait = "Clocks",);
}
pub use local::{Clocks, ClocksByPath, ClocksDyn};
