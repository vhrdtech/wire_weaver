//! A device's short product name (API-81) through a generated server: its API id string, which a host reads without
//! opening the device, and its introspection data, which a client reads after connecting, both name it.

/// The server of `short_name_api::Portwright`.
pub mod server {
    use tests_common::TestProcessEvents;
    use wire_weaver::prelude::*;

    pub struct Server;

    impl Server {
        fn identify(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
            Ready(())
        }
    }

    pub mod api_impl {
        wire_weaver::ww_codegen!(
            short_name_api :: Portwright for super::Server,
            server = true, no_alloc = true, use_async = false, introspect = "with_docs",
            method_model = "_=immediate",
            property_model = "_=get_set",
        );
    }

    impl TestProcessEvents for Server {
        type Medium = ();

        fn process_request_from<'a>(
            &mut self,
            origin: &wire_weaver::CallContext,
            bytes: &[u8],
            scratch: &'a mut [u8],
            out: &mut impl BlockingEventOut,
            medium: (),
        ) -> Result<&'a [u8], ShrinkWrapError> {
            self.process_request_from(origin, bytes, scratch, out, medium)
        }
    }

    /// The server on `path` through the real host event loop (`tests_common::start_device`).
    pub fn start(path: &str) -> tests_common::TestDevice {
        tests_common::start_device(
            path,
            Server,
            short_name_api::PORTWRIGHT_FULL_GID,
            short_name_api::PORTWRIGHT_WIRE_VERSION,
            tests_common::api!(api_impl),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::server::{api_impl, start};
    use wire_weaver_client::{ApiInfo, ClientConfig, DynClient};

    /// The generated `API_ID`, a USB device's interface string, ends in `n=pw`: a host's device list has the short
    /// name before it opens the device.
    #[test]
    fn api_id_names_the_short_name() {
        assert!(api_impl::API_ID.ends_with(" n=pw"), "{}", api_impl::API_ID);
        let id = wire_weaver::api_id::parse(api_impl::API_ID).expect("an API id string");
        assert_eq!(id.short_name, Some("pw"));
        assert_eq!(ApiInfo::from(&id).short_name.as_deref(), Some("pw"));
    }

    /// A client reads the short name from the device's introspection data.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn introspection_names_the_short_name() {
        let device = start("short_name/introspect");
        let client = DynClient::from_config(
            ClientConfig::new()
                .in_process_path(device.path())
                .resolver(tests_common::resolver())
                .clock_sync(false),
        )
        .connect()
        .await
        .expect("connect");
        let bundle = client
            .device_introspect()
            .expect("introspection")
            .api_bundle;
        assert_eq!(bundle.short_name.as_deref(), Some("pw"));
    }
}
