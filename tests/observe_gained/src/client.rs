//! Generated clients of the two revisions `some` (old) and `gained` (new).

macro_rules! client {
    ($module:ident) => {
        pub mod $module {
            use wire_weaver_client::{ClientConfig, Commander, WwClient};

            pub struct Client {
                pub cmd: Commander,
            }

            impl WwClient for Client {
                fn default_config() -> ClientConfig {
                    ClientConfig::default()
                }

                fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
                    Ok(Self { cmd })
                }
            }

            pub mod api_client {
                wire_weaver::ww_codegen!(
                    observe_gained_api :: $module :: Bench for super::Client,
                    client = "std_client",
                );
            }
        }
    };
}

client!(some);
client!(gained);
