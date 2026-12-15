//! A device's short product name (API-81): `#[ww_api_root(short_name = "pw")]`. Apps name devices from it with a
//! number, `pw0`, `pw1`.

use ww_api::prelude::*;

// --8<-- [start:root]
/// A port switch.
#[ww_api_root(short_name = "pw")]
trait Portwright {
    #[effect(actuate)]
    /// Blinks the switch's LED once, to find it on the bench.
    fn identify();
}
// --8<-- [end:root]
