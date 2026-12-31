//! API of the hub reconnect tests (CLT-40, SRV-30): calls to count, and a counted stream to resume.
use ww_api::prelude::*;

#[ww_api_root]
#[effect(edit)]
trait HubReconnect {
    fn add(a: u32, b: u32) -> u32;
    /// Ticks counting up; unit: tick
    #[counted]
    stream!(ticks: u32);
    /// The device sends the next `count` ticks
    fn emit(count: u32);
}

/// The API of the hubs of wire_weaver 0.30 at the ids and in the shapes they answer with: what a newer program needs of
/// an older hub, and the hold requests (SRV-118) that a newer hub has no more. It never changes, and is no copy to keep
/// in step with `ww_hub_api`.
pub mod hub_0_30 {
    use ww_api::prelude::*;

    #[ww_api_root]
    pub trait OlderHub {
        #[effect(read)]
        fn info() -> OlderHubInfo<'i>;
        #[effect(reset)]
        fn handover(socket: &'i str) -> Result<(), OlderHandoverError>;
        // status
        reserved!(2..=2);
        #[effect(reset)]
        fn shutdown();
        // keep, registry, claims, sync, adopt, captures and buses
        reserved!(4..=10);
        ww_impl!(holds: Holds);
    }

    #[ww_trait]
    pub trait Holds {
        #[effect(read)]
        fn list(key: &'i str) -> RefVec<'i, u8>;
    }

    #[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
    pub struct OlderHubInfo<'i> {
        pub hub_version: &'i str,
        pub ww_version: &'i str,
        pub pid: u32,
        pub exe: &'i str,
        /// ms since the Unix epoch
        // spirit-level: allow(C0033) a copy of the field as ww_hub_api 0.30 declares it
        #[no_unit_hint]
        pub started_ms: u64,
        pub socket: &'i str,
    }

    #[derive_shrink_wrap(
        borrowed,
        owned(feature = "std"),
        derive(Clone, Copy, Debug, PartialEq, Eq),
        ww_repr = unib32
    )]
    pub enum OlderHandoverError {
        NotNewer,
        Unreachable,
    }

    ww_api::api_error!(OlderHandoverError);
}
