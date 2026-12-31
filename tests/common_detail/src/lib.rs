//! Typed common-error details (API-80) through a generated server and the generated client: the handlers of a
//! mounted stand-in trait refuse with `InUse { by: Detail::Typed(Holder::Leds) }`, the client decodes the detail as
//! a `Holder` and prints its doc line.

/// The server: `led.set(false)` succeeds, `led.set(true)` and `led.toggle()` are refused, the LEDs hold them.
pub mod server {
    use common_detail_api::{Holder, LedError};
    use tests_common::TestProcessEvents;
    use wire_weaver::prelude::*;

    pub struct Server;

    // --8<-- [start:handlers]
    /// The common error of a resource the LEDs hold: a helper shared by handlers of both forms.
    fn held() -> CommonError<'static, Holder> {
        CommonError::InUse {
            by: Detail::Typed(Holder::Leds),
        }
    }

    impl Server {
        fn led_set(
            &mut self,
            _cx: &mut Context<'_, impl BlockingEventOut>,
            on: bool,
        ) -> RpcResult<Result<(), wire_weaver::Error<'_, LedError, Holder>>> {
            match on {
                false => Ready(Ok(())),
                true => Ready(Err(held().into())),
            }
        }

        fn claim(
            &mut self,
            _cx: &mut Context<'_, impl BlockingEventOut>,
        ) -> RpcResult<Result<(), wire_weaver::Error<'_, LedError, Holder>>> {
            Ready(Err(held().into()))
        }

        fn claim_all(
            &mut self,
            _cx: &mut Context<'_, impl BlockingEventOut>,
        ) -> RpcResult<Result<(), CommonError<'_, Holder>>> {
            Ready(Err(held()))
        }

        fn led_toggle(
            &mut self,
            _cx: &mut Context<'_, impl BlockingEventOut>,
        ) -> RpcResult<Result<(), CommonError<'_, Holder>>> {
            Ready(Err(held()))
        }
    }
    // --8<-- [end:handlers]

    pub mod api_impl {
        wire_weaver::ww_codegen!(
            common_detail_api :: Board for super::Server,
            server = true, no_alloc = true, use_async = false, introspect = "with_docs", multi_req = true,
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
            common_detail_api::BOARD_FULL_GID,
            common_detail_api::BOARD_WIRE_VERSION,
            tests_common::api!(api_impl),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::server::start;
    use common_detail_api::Holder;
    use wire_weaver::prelude::*;
    use wire_weaver_client::{CallError, ClientConfig, Commander, WwClient};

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
            common_detail_api :: Board for super::Client,
            client = "std_client",
        );
    }

    fn held() -> CommonErrorOwned<Holder> {
        CommonErrorOwned::InUse {
            by: DetailOwned::Typed(Holder::Leds),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn generated_client_renders_the_detail() {
        let device = start("common_detail/generated");
        let client = Client::config(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
        })
        .connect()
        .await
        .expect("connect");

        client.led().set(false).call().await.unwrap();
        // --8<-- [start:client]
        // a method with an error type of its own: `CallError::Common`
        let e = client.led().set(true).call().await.unwrap_err();
        let CallError::Common(reply) = &e else {
            panic!("expected CallError::Common, got {e:?}");
        };
        assert_eq!(reply.typed::<Holder>().unwrap(), held());
        assert_eq!(e.to_string(), "In use by the LEDs");
        // --8<-- [end:client]

        // a method without one: `Error::Common`, the call's error
        let e = client.led().toggle().call().await.unwrap_err();
        let wire_weaver_client::Error::Common(reply) = &e else {
            panic!("expected Error::Common, got {e:?}");
        };
        assert_eq!(reply.typed::<Holder>().unwrap(), held());
        assert_eq!(reply.to_string(), "In use by the LEDs");
        assert!(
            e.to_string()
                .starts_with("Remote device returned In use by the LEDs (common error at "),
            "{e}"
        );
    }

    /// The items of a multi request print the detail as a single call does (CLT-93), as does the light error of a
    /// local trait made from the call's.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn multi_request_items_and_light_errors_render_the_detail() {
        use wire_weaver_client::MultiCall;
        let device = start("common_detail/multi");
        let client = Client::config(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
        })
        .connect()
        .await
        .expect("connect");
        let (set, toggle) = (client.claim(), client.claim_all())
            .multi_call()
            .await
            .unwrap();
        let CallError::Common(reply) = set.unwrap_err() else {
            panic!("expected CallError::Common");
        };
        assert_eq!(reply.to_string(), "In use by the LEDs");
        let e = toggle.unwrap_err();
        assert!(
            e.to_string()
                .starts_with("Remote device returned In use by the LEDs"),
            "{e}"
        );

        let light: wire_weaver::call::Error = e.into();
        assert_eq!(light.to_string(), "In use by the LEDs");
        let light: wire_weaver::call::CallError<u8> = CallError::Common(reply).into();
        assert_eq!(light.to_string(), "In use by the LEDs");
    }

    /// A dynamic client knows the device's detail type from its introspection data only (CLT-93): it prints the same
    /// text, for a method with an error type of its own, one without, and a multi request's items.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dynamic_client_renders_the_detail() {
        use wire_weaver_client::ww_self::ValueOwned;
        use wire_weaver_client::{DynClient, DynResource};
        let device = start("common_detail/dynamic");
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
        assert!(
            bundle.detail.is_some(),
            "the device declares its detail type"
        );
        let led = DynResource::root(bundle).child("led").expect("led");

        let toggle = led.child("toggle").expect("toggle");
        let e = toggle.call(client.cmd(), &[]).await.unwrap_err();
        assert!(
            e.to_string()
                .starts_with("Remote device returned In use by the LEDs (common error at "),
            "{e}"
        );
        let wire_weaver_client::Error::Common(reply) = &e else {
            panic!("expected Error::Common, got {e:?}");
        };
        assert_eq!(reply.typed::<Holder>().unwrap(), held());

        let set = led.child("set").expect("set");
        set.call(client.cmd(), &[ValueOwned::Bool(false)])
            .await
            .unwrap();
        let e = set
            .call(client.cmd(), &[ValueOwned::Bool(true)])
            .await
            .unwrap_err();
        assert!(e.to_string().contains("In use by the LEDs"), "{e}");
    }

    /// What a host prints for the refusal of `led.set(true)` and `led.toggle()`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn book_output_refusal() {
        let device = start("common_detail/book");
        let client = Client::config(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
        })
        .connect()
        .await
        .expect("connect");
        let set = client.led().set(true).call().await.unwrap_err();
        let toggle = client.led().toggle().call().await.unwrap_err();
        let text = format!("led().set(true):  {set}\nled().toggle():   {toggle}\n");
        book_outputs::check("common_detail/refusal.txt", &text);
    }

    /// The scaffold types a handler's error with the root's detail type: the trait's own error type, with common
    /// errors carrying a `Holder`.
    #[test]
    fn scaffold_names_the_detail_type() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../common_detail_api");
        let bundle = wire_weaver_core::load(&path, Some("Board".into()), false).unwrap();
        let config = wire_weaver_core::ServerScaffoldConfig {
            server_struct: "Server".into(),
            no_alloc: true,
            use_async: false,
            handler_model: String::new(),
            receiver_model: String::new(),
            method_model: "_=immediate".into(),
            property_model: String::new(),
            const_model: String::new(),
            medium: None,
            omit: vec![],
            not_observed: vec![],
            observe_cells: vec![],
            observe_samples: true,
            holds: true,
            lock: false,
            introspect: String::new(),
            introspect_compression: String::new(),
        };
        let code = wire_weaver_core::gen_server_scaffold(
            &bundle,
            &config,
            &wire_weaver_core::CratePaths::default(),
        )
        .unwrap();
        let code: String = code.split_whitespace().collect::<Vec<_>>().join(" ");
        let expected = "fn led_set(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>, _on: bool, ) -> \
            RpcResult<Result<(), wire_weaver::Error<'_, common_detail_api :: LedError, common_detail_api :: Holder>>>";
        assert!(code.contains(expected), "{expected}\n{code}");
    }
}
