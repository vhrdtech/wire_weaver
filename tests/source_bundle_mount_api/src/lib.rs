//! An API root with a mount slot, which embeds its bundle made from the source (EVO-93). The slot's fixed level
//! names `ww_api::mount::MountPresence`, whose `FullVersion` comes from `ww_version`: a crate the API itself never
//! names, put back in-line all the same.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;

// SOURCE_BUNDLE and SOURCE_API_HASH of the root below, with ww_api's and ww_version's definitions in-line
source_bundle!();

#[ww_api_root]
#[effect(edit)]
trait Robot {
    /// Settings of the program the robot runs, when one is loaded.
    mount!(settings);
    /// Stops the robot.
    fn stop();
}
