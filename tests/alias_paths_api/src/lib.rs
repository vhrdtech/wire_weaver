//! API of the alias tests of `tests/serve_trait`: every type in it is an alias of `alias_paths_types`, whose
//! right-hand side names a crate this one doesn't depend on (`exact_units`, `standalone_units`). Its local trait
//! `Sessions` and `SessionsByPath` compile only if generated code names the types by their aliases.
use alias_paths_types::limits::Timeout;
use alias_paths_types::{SessionTime, Stamp, Supply};
use ww_api::prelude::*;

#[ww_api_root]
#[effect(edit)]
pub trait SessionsApi {
    /// Starts a session at `at` that waits `timeout` for its peer, answers when it ends
    fn start(at: SessionTime, timeout: Timeout) -> SessionTime;
    /// The supply voltage now
    property!(ro supply: Supply);
    /// The last stamp written
    property!(rw last: Stamp<u32>);
    /// `count` times, one millisecond apart from `from`
    #[stream(SessionTime)]
    fn ticks(from: SessionTime, count: u8);
}

/// `Sessions`, the API as an async trait.
#[cfg(feature = "local")]
mod local {
    wire_weaver::ww_codegen!(crate::SessionsApi, local_trait = "Sessions",);
}
#[cfg(feature = "local")]
pub use local::{Sessions, SessionsByPath, SessionsDyn};
