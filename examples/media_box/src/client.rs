//! Generated clients: [MediaBoxClient] of the box's own API, [HubClient] of the API mounted at its `hub` slot.

use wire_weaver_client::{ClientConfig, Commander, WwClient};

/// A client of the media box: the calls `ww_codegen!` generates for [media_box_api::MediaBox] live on it.
pub struct MediaBoxClient {
    cmd: Commander,
}

impl WwClient for MediaBoxClient {
    fn default_config() -> ClientConfig {
        ClientConfig::new()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

/// A client of the home hub, made on a view of the box's `hub` slot: its paths are the hub's own.
pub struct HubClient {
    cmd: Commander,
}

impl WwClient for HubClient {
    fn default_config() -> ClientConfig {
        ClientConfig::new()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

mod box_client {
    wire_weaver::ww_codegen!(
        media_box_api :: MediaBox for crate::client::MediaBoxClient,
        client = "std_client",
    );
}

mod hub_client {
    wire_weaver::ww_codegen!(
        media_hub_api :: Hub for crate::client::HubClient,
        client = "std_client",
    );
}
