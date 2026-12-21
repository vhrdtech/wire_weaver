//! `#![deny(missing_docs)]` check that the generated std client has a doc on every public item (TEST-47,
//! P2401#21dec-1322): `new()`, `config()`, `disconnect()` and the level accessor `sub()`, whose trait item has no
//! doc comment of its own.
#![deny(missing_docs)]

use wire_weaver_client::{ClientConfig, Commander, WwClient};

/// The generated client of [client_docs_api::RootApi].
pub struct Client {
    cmd: Commander,
}

impl WwClient for Client {
    fn default_config() -> ClientConfig {
        ClientConfig::default()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        client_docs_api :: RootApi for super::Client,
        client = "std_client",
    );
}

#[cfg(test)]
mod tests {
    use super::Client;

    #[test]
    fn generated_client_type_exists() {
        fn assert_client<T: wire_weaver_client::WwClient>() {}
        assert_client::<Client>();
    }
}
