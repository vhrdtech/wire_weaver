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
            server = true, no_alloc = true, use_async = false,
            method_model = "_=immediate",
            property_model = "_=get_set",
        );
    }

    impl TestProcessEvents for Server {
        type Medium = ();

        fn process_request_bytes<'a>(
            &mut self,
            bytes: &[u8],
            scratch: &'a mut [u8],
            out: &mut impl BlockingEventOut,
            medium: (),
        ) -> Result<&'a [u8], ShrinkWrapError> {
            self.process_request_bytes(bytes, scratch, out, medium)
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
        let text = format!(
            "led().set(true):  {set}\nled().toggle():   {toggle}\n"
        );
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
            observe_cells: vec![],
            observe_samples: true,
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
