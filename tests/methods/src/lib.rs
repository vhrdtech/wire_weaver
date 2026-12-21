//! Tests of `methods_api`'s client-server dispatch: one test per method shape (plain, user-defined types,
//! deferred, bit-sized arguments, fallible, context-visible seq/medium).
#[cfg(test)]
mod tests {
    use methods_api::{MethodError, UserDefinedOwned};
    use std::sync::{Arc, RwLock};
    use std::time::Duration;
    use tests_common::TestDevice;
    use wire_weaver::shrink_wrap::UNib32;
    use wire_weaver_client::im_promise::{Runtime, Settings, Wake};
    use wire_weaver_client::{CallError, Error, Failure, MultiCall};
    use ww_client_server::ErrorKindOwned;

    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub enum Medium {
        #[allow(
            dead_code,
            reason = "the variant is never built, it only completes the enum"
        )]
        Usb = 1,
        Can = 2,
    }

    #[derive(Default)]
    struct SharedTestData {
        no_args_called: bool,
        one_plain_arg: u8,
        deferred: Option<wire_weaver::ReplyTo<Medium>>,
        deferred_unit: Option<wire_weaver::ReplyTo<Medium>>,
        plug_vbus_cycle: Option<wire_weaver::ReplyTo<Medium>>,
    }

    mod no_std_sync_server {
        use super::*;
        use methods_api::{I2cAddress, ListedError, MethodError, UserDefined};
        use tests_common::TestProcessEvents;
        use wire_weaver::prelude::*;

        type Cx<'c, O> = Context<'c, O, Medium>;

        pub struct NoStdSyncServer {
            pub data: Arc<RwLock<SharedTestData>>,
        }

        impl NoStdSyncServer {
            fn no_args(&mut self, _cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<()> {
                self.data.write().unwrap().no_args_called = true;
                Ready(())
            }

            fn one_plain_arg(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                value: u8,
            ) -> RpcResult<()> {
                self.data.write().unwrap().one_plain_arg = value;
                Ready(())
            }

            fn plain_return(&mut self, _cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<u8> {
                Ready(0xAA)
            }

            fn user_arg(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                u: UserDefined<'_>,
            ) -> RpcResult<()> {
                assert_eq!(u.a, 123);
                let mut iter = u.b[..].iter();
                assert_eq!(iter.next(), Some(&1));
                assert_eq!(iter.next(), Some(&2));
                assert_eq!(iter.next(), Some(&3));
                assert_eq!(iter.next(), None);
                Ready(())
            }

            fn user_defined_return(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
            ) -> RpcResult<UserDefined<'_>> {
                Ready(UserDefined {
                    a: 37,
                    b: RefVec::new_bytes(&[1, 2, 3]),
                })
            }

            fn deferred(&mut self, cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<u8> {
                self.data.write().unwrap().deferred = cx.reply_to();
                Deferred
            }

            fn deferred_unit(&mut self, cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<()> {
                self.data.write().unwrap().deferred_unit = cx.reply_to();
                Deferred
            }

            fn plug_vbus_cycle(&mut self, cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<u8> {
                self.data.write().unwrap().plug_vbus_cycle = cx.reply_to();
                Deferred
            }

            fn answer_deferred(
                &mut self,
                cx: &mut Cx<'_, impl BlockingEventOut>,
                value: u8,
            ) -> RpcResult<()> {
                let mut data = self.data.write().unwrap();
                if let Some(reply_to) = data.deferred.take() {
                    assert_eq!(reply_to.medium, cx.medium());
                    Self::deferred_send_return_blocking(cx, reply_to, value).unwrap();
                }
                if let Some(reply_to) = data.deferred_unit.take() {
                    Self::deferred_unit_send_return_blocking(cx, reply_to, ()).unwrap();
                }
                if let Some(reply_to) = data.plug_vbus_cycle.take() {
                    Self::plug_vbus_cycle_send_return_blocking(cx, reply_to, value + 1).unwrap();
                }
                Ready(())
            }

            fn request_seq(&mut self, cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<u32> {
                Ready(cx.seq())
            }

            fn request_medium(&mut self, cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<u8> {
                Ready(cx.medium() as u8)
            }

            fn absent(&mut self, _cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<()> {
                Unimplemented.into()
            }

            fn sub_byte(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                a: U7,
                b: I10,
                addr: I2cAddress,
            ) -> RpcResult<U10> {
                let addr = match addr {
                    I2cAddress::Seven(a) => a.value() as u16,
                    I2cAddress::Ten(a) => a.value(),
                };
                let sum = a.value() as i32 + b.value() as i32 + addr as i32;
                Ready(U10::new(sum.clamp(0, U10::max().value() as i32) as u16).unwrap())
            }

            fn fallible(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                value: u8,
            ) -> RpcResult<Result<u8, wire_weaver::Error<'_, MethodError>>> {
                Ready(if value.is_multiple_of(2) {
                    Ok(value / 2)
                } else {
                    Err(MethodError::Odd.into())
                })
            }

            fn fallible_absent(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
            ) -> RpcResult<Result<(), wire_weaver::Error<'_, MethodError>>> {
                Unimplemented.into()
            }

            fn listed_errors(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                pick: u8,
            ) -> RpcResult<Result<(), wire_weaver::Error<'_, ListedError>>> {
                Ready(pick_error(pick))
            }

            fn all_common(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                pick: u8,
            ) -> RpcResult<Result<(), wire_weaver::Error<'_, ListedError>>> {
                Ready(pick_error(pick))
            }

            fn valid_indices_root_unit(&mut self) -> ValidIndices<'_> {
                ValidIndices::range_u32(0..UNITS)
            }

            fn unit_double(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                index_chain: [ww_client_server::ResourceIndex; 1],
                value: u8,
            ) -> RpcResult<u8> {
                let _ = index_chain;
                Ready(value.wrapping_mul(2))
            }

            fn unit_halve(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                index_chain: [ww_client_server::ResourceIndex; 1],
                value: u8,
            ) -> RpcResult<Result<u8, wire_weaver::Error<'_, MethodError>>> {
                let _ = index_chain;
                Ready(if value.is_multiple_of(2) {
                    Ok(value / 2)
                } else {
                    Err(MethodError::Odd.into())
                })
            }
        }

        /// Elements of the `unit[]` array (CLT-15 multi-request tests)
        pub const UNITS: u32 = 4;

        fn pick_error(pick: u8) -> Result<(), wire_weaver::Error<'static, ListedError>> {
            match pick {
                0 => Ok(()),
                1 => Err(CommonError::Busy.into()),
                2 => Err(ListedError::Nack.into()),
                3 => Err(CommonError::Timeout.into()),
                _ => Err(ListedError::Overrun.into()),
            }
        }

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                methods_api :: Methods for super::NoStdSyncServer,
                server = true, no_alloc = true, use_async = false,
                method_model = "deferred=deferred, deferred_unit=deferred, plug_vbus_cycle=deferred, _=immediate",
                property_model = "_=get_set",
                medium = "super::Medium",
                multi_req = true,
                // debug_to_file = "../../target/tests_methods_server.rs" // uncomment if you want to see the resulting AST and generated code
            );
        }

        impl TestProcessEvents for NoStdSyncServer {
            type Medium = Medium;

            fn process_request_from<'a>(
                &mut self,
                origin: &wire_weaver::CallContext,
                bytes: &[u8],
                scratch: &'a mut [u8],
                out: &mut impl BlockingEventOut,
                medium: Medium,
            ) -> Result<&'a [u8], ShrinkWrapError> {
                self.process_request_from(origin, bytes, scratch, out, medium)
            }
        }
    }

    /// The same API served with `no_alloc = false` (API-21): handlers take and return owned types. Tests run against
    /// it, with [no_std_sync_server] as the reference it must match byte for byte (`tests_common::Twin`).
    mod alloc_server {
        use super::*;
        use methods_api::{I2cAddress, ListedError, MethodError, UserDefinedOwned};
        use tests_common::TestProcessEvents;
        use wire_weaver::prelude::*;

        type Cx<'c, O> = Context<'c, O, Medium>;

        pub struct AllocServer {
            pub data: Arc<RwLock<SharedTestData>>,
        }

        impl AllocServer {
            fn no_args(&mut self, _cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<()> {
                self.data.write().unwrap().no_args_called = true;
                Ready(())
            }

            fn one_plain_arg(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                value: u8,
            ) -> RpcResult<()> {
                self.data.write().unwrap().one_plain_arg = value;
                Ready(())
            }

            fn plain_return(&mut self, _cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<u8> {
                Ready(0xAA)
            }

            fn user_arg(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                u: UserDefinedOwned,
            ) -> RpcResult<()> {
                assert_eq!(u.a, 123);
                assert_eq!(u.b, vec![1, 2, 3]);
                Ready(())
            }

            fn user_defined_return(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
            ) -> RpcResult<UserDefinedOwned> {
                Ready(UserDefinedOwned {
                    a: 37,
                    b: vec![1, 2, 3],
                })
            }

            fn deferred(&mut self, cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<u8> {
                self.data.write().unwrap().deferred = cx.reply_to();
                Deferred
            }

            fn deferred_unit(&mut self, cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<()> {
                self.data.write().unwrap().deferred_unit = cx.reply_to();
                Deferred
            }

            fn plug_vbus_cycle(&mut self, cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<u8> {
                self.data.write().unwrap().plug_vbus_cycle = cx.reply_to();
                Deferred
            }

            fn answer_deferred(
                &mut self,
                cx: &mut Cx<'_, impl BlockingEventOut>,
                value: u8,
            ) -> RpcResult<()> {
                let mut data = self.data.write().unwrap();
                if let Some(reply_to) = data.deferred.take() {
                    assert_eq!(reply_to.medium, cx.medium());
                    Self::deferred_send_return_blocking(cx, reply_to, value).unwrap();
                }
                if let Some(reply_to) = data.deferred_unit.take() {
                    Self::deferred_unit_send_return_blocking(cx, reply_to, ()).unwrap();
                }
                if let Some(reply_to) = data.plug_vbus_cycle.take() {
                    Self::plug_vbus_cycle_send_return_blocking(cx, reply_to, value + 1).unwrap();
                }
                Ready(())
            }

            fn request_seq(&mut self, cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<u32> {
                Ready(cx.seq())
            }

            fn request_medium(&mut self, cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<u8> {
                Ready(cx.medium() as u8)
            }

            fn absent(&mut self, _cx: &mut Cx<'_, impl BlockingEventOut>) -> RpcResult<()> {
                Unimplemented.into()
            }

            fn sub_byte(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                a: U7,
                b: I10,
                addr: I2cAddress,
            ) -> RpcResult<U10> {
                let addr = match addr {
                    I2cAddress::Seven(a) => a.value() as u16,
                    I2cAddress::Ten(a) => a.value(),
                };
                let sum = a.value() as i32 + b.value() as i32 + addr as i32;
                Ready(U10::new(sum.clamp(0, U10::max().value() as i32) as u16).unwrap())
            }

            fn fallible(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                value: u8,
            ) -> RpcResult<Result<u8, wire_weaver::Error<'_, MethodError>>> {
                Ready(if value.is_multiple_of(2) {
                    Ok(value / 2)
                } else {
                    Err(MethodError::Odd.into())
                })
            }

            fn fallible_absent(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
            ) -> RpcResult<Result<(), wire_weaver::Error<'_, MethodError>>> {
                Unimplemented.into()
            }

            fn listed_errors(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                pick: u8,
            ) -> RpcResult<Result<(), wire_weaver::Error<'_, ListedError>>> {
                Ready(pick_error(pick))
            }

            fn all_common(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                pick: u8,
            ) -> RpcResult<Result<(), wire_weaver::Error<'_, ListedError>>> {
                Ready(pick_error(pick))
            }

            fn valid_indices_root_unit(&mut self) -> ValidIndices<'_> {
                ValidIndices::range_u32(0..no_std_sync_server::UNITS)
            }

            fn unit_double(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                index_chain: [ww_client_server::ResourceIndex; 1],
                value: u8,
            ) -> RpcResult<u8> {
                let _ = index_chain;
                Ready(value.wrapping_mul(2))
            }

            fn unit_halve(
                &mut self,
                _cx: &mut Cx<'_, impl BlockingEventOut>,
                index_chain: [ww_client_server::ResourceIndex; 1],
                value: u8,
            ) -> RpcResult<Result<u8, wire_weaver::Error<'_, MethodError>>> {
                let _ = index_chain;
                Ready(if value.is_multiple_of(2) {
                    Ok(value / 2)
                } else {
                    Err(MethodError::Odd.into())
                })
            }
        }

        fn pick_error(pick: u8) -> Result<(), wire_weaver::Error<'static, ListedError>> {
            match pick {
                0 => Ok(()),
                1 => Err(CommonError::Busy.into()),
                2 => Err(ListedError::Nack.into()),
                3 => Err(CommonError::Timeout.into()),
                _ => Err(ListedError::Overrun.into()),
            }
        }

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                methods_api :: Methods for super::AllocServer,
                server = true, no_alloc = false, use_async = false,
                method_model = "deferred=deferred, deferred_unit=deferred, plug_vbus_cycle=deferred, _=immediate",
                property_model = "_=get_set",
                medium = "super::Medium",
                multi_req = true,
            );
        }

        impl TestProcessEvents for AllocServer {
            type Medium = Medium;

            fn process_request_from<'a>(
                &mut self,
                origin: &wire_weaver::CallContext,
                bytes: &[u8],
                scratch: &'a mut [u8],
                out: &mut impl BlockingEventOut,
                medium: Medium,
            ) -> Result<&'a [u8], ShrinkWrapError> {
                self.process_request_from(origin, bytes, scratch, out, medium)
            }
        }
    }

    mod std_client {
        use wire_weaver_client::{ClientConfig, Commander, WwClient};

        pub struct StdClient {
            pub cmd: Commander,
        }

        impl WwClient for StdClient {
            fn default_config() -> ClientConfig {
                ClientConfig::default()
            }

            fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
                Ok(Self { cmd })
            }
        }

        mod api_client {
            wire_weaver::ww_codegen!(
                methods_api :: Methods for super::StdClient,
                client = "std_client",
                impl_local_trait = "super::local::MethodsLocal",
            );
        }

        /// The API as an async trait (CLT-57), made here instead of in the API crate: methods with errors, user
        /// types and sub-byte arguments, and the traits of the nested level and the resource array (CLT-58),
        /// `PlugLocal` and `UnitLocal`, named on their definitions.
        pub mod local {
            wire_weaver::ww_codegen!(methods_api::Methods, local_trait = "MethodsLocal",);
        }
    }

    use std_client::StdClient;

    fn start(path: &str) -> (TestDevice, Arc<RwLock<SharedTestData>>) {
        let _ = tracing_subscriber::fmt::try_init();
        let data = Arc::new(RwLock::new(SharedTestData::default()));
        // the alloc server answers, the no_alloc one with its own state must give the same bytes (API-21)
        let server = tests_common::Twin {
            a: alloc_server::AllocServer { data: data.clone() },
            b: no_std_sync_server::NoStdSyncServer {
                data: Default::default(),
            },
        };
        assert_eq!(
            format!("{:?}", alloc_server::api_impl::api_hash()),
            format!("{:?}", no_std_sync_server::api_impl::api_hash())
        );
        let device = tests_common::start_device_on(
            path,
            server,
            methods_api::METHODS_FULL_GID,
            methods_api::METHODS_WIRE_VERSION,
            tests_common::api!(alloc_server::api_impl),
            Medium::Can,
        );
        (device, data)
    }

    async fn connect(device: &TestDevice) -> StdClient {
        StdClient::config(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
        })
        .connect()
        .await
        .expect("connect")
    }

    fn connect_blocking(device: &TestDevice) -> StdClient {
        StdClient::config(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
        })
        .connect_blocking()
        .expect("connect")
    }

    /// Calls through the local trait (CLT-57) reach the device like the client's own calls.
    async fn through_local_trait(m: &impl std_client::local::MethodsLocal) {
        use methods_api::I2cAddress;
        let cx = &wire_weaver::CallContext::local();
        use wire_weaver::shrink_wrap::un::{I10, U7, U10};
        assert_eq!(m.plain_return(cx).await.unwrap(), 0xAA);
        assert_eq!(m.fallible(cx, 4).await.unwrap(), 2);
        assert!(matches!(
            m.fallible(cx, 3).await,
            Err(wire_weaver::call::CallError::Api(MethodError::Odd))
        ));
        assert!(m.fallible_absent(cx).await.unwrap_err().is_unimplemented());
        let r = m.user_defined_return(cx).await.unwrap();
        assert_eq!(r.a, 37);
        let seven = I2cAddress::Seven(U7::new(0x50).unwrap());
        let sum = m
            .sub_byte(cx, U7::new(1).unwrap(), I10::new(2).unwrap(), seven)
            .await
            .unwrap();
        assert_eq!(sum, U10::new(0x53).unwrap());
        // the resource array's element through its level trait (CLT-58)
        use std_client::local::UnitLocal;
        let unit = m.unit(1).unwrap();
        assert_eq!(unit.double(cx, 21).await.unwrap(), 42);
        assert!(matches!(
            unit.halve(cx, 3).await,
            Err(wire_weaver::call::CallError::Api(MethodError::Odd))
        ));
        assert!(m.unit_valid_indices(cx).await.unwrap().contains(1));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn local_trait_on_the_client() {
        let (device, _data) = start("methods/local_trait");
        let client = connect(&device).await;
        through_local_trait(&client).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sub_byte_args_and_return() {
        use methods_api::I2cAddress;
        use wire_weaver::shrink_wrap::un::{I10, U7, U10};
        let (device, _data) = start("methods/sub_byte");
        let client = connect(&device).await;

        let a = U7::new(0x7f).unwrap();
        let b = I10::new(-512).unwrap();
        let seven = I2cAddress::Seven(U7::new(0x50).unwrap());
        let r = client.sub_byte(a, b, seven).call().await.unwrap();
        assert_eq!(r, U10::new(0).unwrap()); // 127 - 512 + 80 < 0, clamped
        let ten = I2cAddress::Ten(U10::new(0x3ff).unwrap());
        let r = client
            .sub_byte(a, I10::new(1).unwrap(), ten)
            .call()
            .await
            .unwrap();
        assert_eq!(r, U10::max()); // 127 + 1 + 1023 does not fit 10 bits
        let r = client
            .sub_byte(
                U7::new(1).unwrap(),
                I10::new(-3).unwrap(),
                I2cAddress::Ten(U10::new(300).unwrap()),
            )
            .call()
            .await
            .unwrap();
        assert_eq!(r, U10::new(298).unwrap());
    }

    /// CLT-36: a call while no event loop runs (after the link went, before a reconnect) fails at once with
    /// `Disconnected` instead of waiting for a reconnect; the same commander calls again after one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn call_while_disconnected_fails_at_once() {
        let (device, data) = start("methods/disconnected");
        let client = connect(&device).await;
        client.cmd.disconnect().keep_streams().await.unwrap();
        let t = std::time::Instant::now();
        let e = client.plain_return().call().await.unwrap_err();
        assert!(format!("{e:?}").contains("Disconnected"), "{e:?}");
        assert!(
            t.elapsed() < Duration::from_millis(500),
            "{:?}",
            t.elapsed()
        );
        client.cmd.reconnect().await.unwrap();
        client.no_args().call().await.unwrap();
        assert!(data.read().unwrap().no_args_called);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn calls() {
        let (device, data) = start("methods/calls");
        // methods with arguments take &mut self
        let client = connect(&device).await;

        // Call as async
        client.no_args().call().await.unwrap();
        assert!(data.read().unwrap().no_args_called);

        // Call forget
        data.write().unwrap().no_args_called = false;
        client.no_args().call_forget().await.unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(data.read().unwrap().no_args_called);

        client.one_plain_arg(0xCC).call().await.unwrap();
        assert_eq!(data.read().unwrap().one_plain_arg, 0xCC);

        let value = client.plain_return().call().await.unwrap();
        assert_eq!(value, 0xAA);

        client
            .user_arg(UserDefinedOwned {
                a: 123,
                b: vec![1, 2, 3],
            })
            .call()
            .await
            .unwrap();

        let value = client.user_defined_return().call().await.unwrap();
        assert_eq!(
            value,
            UserDefinedOwned {
                a: 37,
                b: vec![1, 2, 3]
            }
        );
    }

    #[test]
    fn calls_blocking_and_promise() {
        let (device, data) = start("methods/calls_blocking_and_promise");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let client = connect_blocking(&device);

        client.no_args().blocking_call().unwrap();
        assert!(data.read().unwrap().no_args_called);
        assert_eq!(client.plain_return().blocking_call().unwrap(), 0xAA);

        data.write().unwrap().one_plain_arg = 0;
        client.one_plain_arg(7).blocking_call_forget().unwrap();
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(data.read().unwrap().one_plain_arg, 7);

        let mut promise = client
            .user_defined_return()
            .call_promise("user_defined_return");
        tests_common::wait_promise(&mut promise);
        assert_eq!(
            promise.take_ready(),
            Some(UserDefinedOwned {
                a: 37,
                b: vec![1, 2, 3]
            })
        );
    }

    /// A promise runs on the runtime set on the connection, and its answer wakes that runtime's owner (a UI's frame).
    #[test]
    fn promise_answer_wakes() {
        let (device, _data) = start("methods/promise_answer_wakes");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let client = connect_blocking(&device);
        let (woken_tx, woken_rx) = std::sync::mpsc::sync_channel(8);
        // wake: Wake::egui(ctx) asks for a frame; this test wakes a channel instead
        let wake = Wake::from_fn(move || {
            woken_tx.try_send(()).ok();
        });
        // --8<-- [start:call_promise]
        client.cmd.set_promise_runtime(Runtime::tokio(
            rt.handle().clone(),
            wake,
            Settings::default(),
        ));
        let mut promise = client.plain_return().call_promise("plain_return");
        // --8<-- [end:call_promise]
        woken_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the answer wakes");
        // --8<-- [start:call_promise_ready]
        // each frame:
        if let Some(value) = promise.ready() {
            assert_eq!(*value, 0xAA); // ui.label(value.to_string())
        }
        // --8<-- [end:call_promise_ready]
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unimplemented() {
        let (device, _data) = start("methods/unimplemented");
        let client = connect(&device).await;
        let r = client.absent().call().await;
        let Err(Error::RemoteError(e)) = r else {
            panic!("expected RemoteError, got {r:?}");
        };
        assert!(matches!(e.kind, ErrorKindOwned::Unimplemented));
        // the handler's site (SRV-22), the same for every method; the host's error text names it
        assert_eq!(e.err_seq(), ww_client_server::err_seq::method::HANDLER);
        assert_eq!(
            Error::RemoteError(e).to_string(),
            "Remote device returned Unimplemented at item site 2 (handler): the device does not implement it"
        );
        assert!(client.absent().call().await.unwrap_err().is_unimplemented());
        let r = client.fallible_absent().call().await;
        let Err(CallError::Unimplemented { resource }) = r else {
            panic!("expected CallError::Unimplemented, got {r:?}");
        };
        assert_eq!(resource, "Methods::fallible_absent");
        // and the connection is still usable
        client.no_args().call().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn call_errors() {
        let (device, _data) = start("methods/call_errors");
        let mut client = connect(&device).await;
        assert_eq!(client.fallible(4).call().await.unwrap(), 2);
        let e = client.fallible(3).call().await.unwrap_err();
        assert!(matches!(e, CallError::Device(MethodError::Odd)), "{e:?}");
        // transparent: the device error's text, no source of its own
        assert_eq!(e.to_string(), "odd value");
        assert!(std::error::Error::source(&e).is_none());

        // one ? in a function returning a std error
        async fn halve(
            client: &mut StdClient,
            value: u8,
        ) -> Result<u8, Box<dyn std::error::Error>> {
            Ok(client.fallible(value).call().await?)
        }
        assert_eq!(halve(&mut client, 8).await.unwrap(), 4);
        assert_eq!(
            halve(&mut client, 1).await.unwrap_err().to_string(),
            "odd value"
        );

        device.drop_requests(true);
        let r = client
            .fallible(2)
            .with_timeout(Duration::from_millis(50))
            .call()
            .await;
        assert!(matches!(r, Err(CallError::Client(Error::Timeout))), "{r:?}");
    }

    /// A device error in the method's `#[errors(..)]` list goes through as is (API-32).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn listed_errors() {
        use methods_api::ListedError;
        use wire_weaver::prelude::CommonErrorOwned;
        let (device, _data) = start("methods/listed_errors");
        let client = connect(&device).await;
        client.listed_errors(0).call().await.unwrap();
        let e = client.listed_errors(1).call().await.unwrap_err();
        assert!(
            matches!(&e, CallError::Common(c) if *c.common() == CommonErrorOwned::Busy),
            "{e:?}"
        );
        let e = client.listed_errors(2).call().await.unwrap_err();
        assert!(matches!(e, CallError::Device(ListedError::Nack)), "{e:?}");
        // Common lists every common error
        for pick in [1, 3] {
            client.all_common(pick).call().await.unwrap_err();
        }
    }

    /// tests_common makes the client strict: a device error outside the list fails the test (API-32).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[should_panic(
        expected = "'Methods::listed_errors' returned CommonError(Timeout), which is not in its #[errors(CommonError(Busy, InUse), Nack)]"
    )]
    async fn unlisted_nested_error_fails_in_tests() {
        let (device, _data) = start("methods/unlisted_nested_error");
        let client = connect(&device).await;
        let _ = client.listed_errors(3).call().await;
    }

    #[test]
    #[should_panic(expected = "'Methods::listed_errors' returned Device(Overrun)")]
    fn unlisted_error_fails_in_tests_blocking() {
        let (device, _data) = start("methods/unlisted_error_blocking");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let client = connect_blocking(&device);
        let _ = client.listed_errors(4).blocking_call();
    }

    #[test]
    #[should_panic(expected = "promise all_common lost its call")]
    fn unlisted_error_fails_in_tests_promise() {
        let (device, _data) = start("methods/unlisted_error_promise");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let client = connect_blocking(&device);
        let mut promise = client.all_common(4).call_promise("all_common");
        tests_common::wait_promise(&mut promise);
    }

    #[test]
    fn call_errors_blocking_and_promise() {
        let (device, _data) = start("methods/call_errors_blocking_and_promise");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let client = connect_blocking(&device);
        assert_eq!(client.fallible(6).blocking_call().unwrap(), 3);
        let r = client.fallible(5).blocking_call();
        assert!(
            matches!(r, Err(CallError::Device(MethodError::Odd))),
            "{r:?}"
        );

        let mut promise = client.fallible(10).call_promise("fallible");
        tests_common::wait_promise(&mut promise);
        assert_eq!(promise.take_ready(), Some(5));
        let mut promise = client.fallible(7).call_promise("fallible");
        tests_common::wait_promise(&mut promise);
        assert!(
            matches!(
                promise.peek_error().and_then(Failure::error),
                Some(CallError::Device(MethodError::Odd))
            ),
            "{promise}"
        );
        assert_eq!(
            promise.take().map(|r| r.map_err(|e| e.to_string())),
            Some(Err("odd value".into()))
        );
        let mut promise = client.fallible_absent().call_promise("fallible_absent");
        tests_common::wait_promise(&mut promise);
        assert!(
            matches!(
                promise.peek_error().and_then(Failure::error),
                Some(CallError::Unimplemented { .. })
            ),
            "{promise}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn timeout_async() {
        let (device, _data) = start("methods/timeout_async");
        let client = connect(&device).await;
        device.drop_requests(true);
        let r = client
            .plain_return()
            .with_timeout(Duration::from_millis(50))
            .call()
            .await;
        assert!(matches!(r, Err(Error::Timeout)), "{r:?}");

        device.drop_requests(false);
        assert_eq!(client.plain_return().call().await.unwrap(), 0xAA);
    }

    #[test]
    fn timeout_blocking() {
        let (device, _data) = start("methods/timeout_blocking");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let client = connect_blocking(&device);
        device.drop_requests(true);
        let r = client
            .plain_return()
            .with_timeout(Duration::from_millis(50))
            .blocking_call();
        assert!(matches!(r, Err(Error::Timeout)), "{r:?}");

        device.drop_requests(false);
        assert_eq!(client.plain_return().blocking_call().unwrap(), 0xAA);
    }

    #[test]
    fn timeout_promise() {
        let (device, _data) = start("methods/timeout_promise");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let client = connect_blocking(&device);
        device.drop_requests(true);
        let mut promise = client
            .plain_return()
            .with_timeout(Duration::from_millis(50))
            .call_promise("plain_return");
        tests_common::wait_promise(&mut promise);
        assert!(
            matches!(
                promise.peek_error().and_then(Failure::error),
                Some(Error::Timeout)
            ),
            "{promise}"
        );

        device.drop_requests(false);
        let mut promise = client.plain_return().call_promise("plain_return");
        tests_common::wait_promise(&mut promise);
        assert_eq!(promise.take_ready(), Some(0xAA));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deferred_not_answered_times_out() {
        let (device, _data) = start("methods/deferred");
        let client = connect(&device).await;
        let r = client
            .deferred()
            .with_timeout(Duration::from_millis(50))
            .call()
            .await;
        assert!(matches!(r, Err(Error::Timeout)), "{r:?}");
        let r = client
            .deferred_unit()
            .with_timeout(Duration::from_millis(50))
            .call()
            .await;
        assert!(matches!(r, Err(Error::Timeout)), "{r:?}");
        // other requests are still answered
        assert_eq!(client.plain_return().call().await.unwrap(), 0xAA);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn context_seq_and_medium() {
        let (device, _data) = start("methods/context");
        let client = connect(&device).await;
        assert_eq!(
            client.request_medium().call().await.unwrap(),
            Medium::Can as u8
        );
        let seq1 = client.request_seq().call().await.unwrap();
        let seq2 = client.request_seq().call().await.unwrap();
        assert_ne!(seq1, 0);
        assert_ne!(seq2, 0);
        assert_ne!(seq1, seq2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deferred_answered_from_another_handler() {
        let (device, data) = start("methods/deferred_answered");
        let client = connect(&device).await;
        let deferred = tokio::spawn(client.deferred().call());
        let deferred_unit = tokio::spawn(client.deferred_unit().call());
        for _ in 0..500 {
            let both_pending = {
                let d = data.read().unwrap();
                d.deferred.is_some() && d.deferred_unit.is_some()
            };
            if both_pending {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        client.answer_deferred(0x37).call().await.unwrap();
        assert_eq!(deferred.await.unwrap().unwrap(), 0x37);
        deferred_unit.await.unwrap().unwrap();
    }

    /// Deferred method on a nested level, answered with the prefixed `plug_vbus_cycle_send_return_blocking`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deferred_on_nested_level() {
        let (device, data) = start("methods/deferred_nested");
        let client = connect(&device).await;
        let pending = tokio::spawn(client.plug().vbus_cycle().call());
        for _ in 0..500 {
            if data.read().unwrap().plug_vbus_cycle.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        client.answer_deferred(0x37).call().await.unwrap();
        assert_eq!(pending.await.unwrap().unwrap(), 0x38);
    }

    /// `MultiCall` over a tuple of different methods (CLT-15), N > 2 (not just 2).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn multi_call_tuple() {
        let (device, _data) = start("methods/multi_call_tuple");
        let client = connect(&device).await;
        let (a, b, c) = (
            client.plain_return(),
            client.request_seq(),
            client.request_medium(),
        )
            .multi_call()
            .await
            .unwrap();
        assert_eq!(a.unwrap(), 0xAA);
        assert_ne!(b.unwrap(), 0);
        assert_eq!(c.unwrap(), Medium::Can as u8);
    }

    /// Fallible methods in a `MultiCall` tuple (CLT-48): each answers its single call's `Result<T, CallError<D>>`,
    /// `Ok` and the device's `Err` mixed, next to an infallible method and a fallible one the server doesn't
    /// implement.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn multi_call_fallible_tuple() {
        let (device, _data) = start("methods/multi_call_fallible_tuple");
        let client = connect(&device).await;
        let (ok, err) = (client.fallible(4), client.listed_errors(2))
            .multi_call()
            .await
            .unwrap();
        assert_eq!(ok.unwrap(), 2);
        assert!(
            matches!(err, Err(CallError::Device(methods_api::ListedError::Nack))),
            "{err:?}"
        );

        let (plain, fallible, absent) = (
            client.plain_return(),
            client.fallible(7),
            client.fallible_absent(),
        )
            .multi_call()
            .await
            .unwrap();
        assert_eq!(plain.unwrap(), 0xAA);
        assert!(matches!(fallible, Err(CallError::Device(MethodError::Odd))));
        assert!(
            matches!(absent, Err(CallError::Unimplemented { .. })),
            "{absent:?}"
        );

        // as a single call answers
        let single = client.fallible(5).call().await;
        assert!(matches!(single, Err(CallError::Device(MethodError::Odd))));
    }

    /// The same method more than once in a `MultiCall` tuple (CLT-49): the method's id repeats in the request's
    /// index list, the answers come back in tuple order, `Ok` and `Err` mixed; at the root and in an array item,
    /// with different and with equal arguments, and infallible too.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn multi_call_same_method_twice() {
        let (device, _data) = start("methods/multi_call_same_method_twice");
        let client = connect(&device).await;
        let (a, b, c) = (client.fallible(4), client.fallible(5), client.fallible(8))
            .multi_call()
            .await
            .unwrap();
        assert_eq!(a.unwrap(), 2);
        assert!(
            matches!(b, Err(CallError::Device(MethodError::Odd))),
            "{b:?}"
        );
        assert_eq!(c.unwrap(), 4);

        // equal arguments (`MultiArgs::Same`)
        let (a, b) = (client.fallible(6), client.fallible(6))
            .multi_call()
            .await
            .unwrap();
        assert_eq!((a.unwrap(), b.unwrap()), (3, 3));

        // in an array item: the path diverges only at the method's own id
        let (a, b) = (client.unit(1).halve(3), client.unit(1).halve(10))
            .multi_call()
            .await
            .unwrap();
        assert!(
            matches!(a, Err(CallError::Device(MethodError::Odd))),
            "{a:?}"
        );
        assert_eq!(b.unwrap(), 5);

        let (a, b) = (client.plain_return(), client.plain_return())
            .multi_call()
            .await
            .unwrap();
        assert_eq!((a.unwrap(), b.unwrap()), (0xAA, 0xAA));
    }

    /// A fallible method across an array with `call_array` (CLT-48): `Ok`, the device's `Err` and an index past the
    /// array's length (`BadIndex`, a [CallError::Client]) mixed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn multi_call_fallible_array() {
        use wire_weaver_client::multi::{call_array, call_array_blocking};
        use ww_client_server::MultiIndexOwned;

        let (device, _data) = start("methods/multi_call_fallible_array");
        let client = connect(&device).await;
        let check = |r: Vec<Result<u8, CallError<MethodError>>>| {
            assert_eq!(r.len(), 3, "{r:?}");
            assert_eq!(r[0].as_ref().unwrap(), &2);
            assert!(
                matches!(&r[1], Err(CallError::Device(MethodError::Odd))),
                "{r:?}"
            );
            assert!(
                matches!(&r[2], Err(CallError::Client(Error::RemoteError(e)))
                    if matches!(e.kind, ErrorKindOwned::BadIndex)),
                "{r:?}"
            );
        };
        let list = || {
            MultiIndexOwned::List(
                ww_client_server::resource_path([0, 1, no_std_sync_server::UNITS]).to_vec(),
            )
        };
        // different args: 4 to unit 0, 5 to unit 1
        let args = |i: u32| if i == 0 { 4 } else { 5 };
        check(
            call_array(list(), |i| client.unit(i).halve(args(i)))
                .await
                .unwrap(),
        );
        let client = Arc::new(client);
        let c = client.clone();
        let r = tokio::task::spawn_blocking(move || {
            call_array_blocking(list(), |i| c.unit(i).halve(args(i)))
        })
        .await
        .unwrap()
        .unwrap();
        check(r);
    }

    /// `call_array` over the `unit[]` array (CLT-15): list, range and mask indices, `Same`/`Different` args, and a
    /// per-item error (`BadIndex` past the array's length).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn multi_call_array() {
        use wire_weaver_client::multi::call_array;
        use ww_client_server::MultiIndexOwned;

        let (device, _data) = start("methods/multi_call_array");
        let client = connect(&device).await;

        // different args: one value per unit, in list order
        let r = call_array(
            MultiIndexOwned::List(ww_client_server::resource_path([0, 1, 2, 3]).to_vec()),
            |i| client.unit(i).double(i as u8 + 1),
        )
        .await
        .unwrap();
        let r: Vec<u8> = r.into_iter().map(Result::unwrap).collect();
        assert_eq!(r, vec![2, 4, 6, 8]);

        // same args for every selected unit (mask32: units 0 and 2)
        let r = call_array(MultiIndexOwned::Mask32(0b101), |i| {
            client.unit(i).double(10)
        })
        .await
        .unwrap();
        let r: Vec<u8> = r.into_iter().map(Result::unwrap).collect();
        assert_eq!(r, vec![20, 20]);

        // per-item error: index 4 is past the array's length (0..4 valid)
        let r = call_array(MultiIndexOwned::Range(UNib32(2)..UNib32(5)), |i| {
            client.unit(i).double(1)
        })
        .await
        .unwrap();
        assert_eq!(r[0].as_ref().unwrap(), &2);
        assert_eq!(r[1].as_ref().unwrap(), &2);
        assert!(
            matches!(&r[2], Err(Error::RemoteError(e)) if matches!(e.kind, ErrorKindOwned::BadIndex)),
            "{r:?}"
        );
    }

    #[test]
    fn deferred_reply_event() {
        use wire_weaver::prelude::DeserializeShrinkWrap;
        let mut args = [0u8; 16];
        let mut scratch_event = [0u8; 16];
        let bytes = no_std_sync_server::NoStdSyncServer::deferred_ser_return_event(
            &mut args,
            &mut scratch_event,
            5,
            0x42,
        )
        .unwrap();
        let event = ww_client_server::Event::from_ww_bytes(bytes).unwrap();
        assert_eq!(event.seq.0, 5);
        let Ok(ww_client_server::EventKind::Value { data }) = event.result else {
            panic!("expected Value");
        };
        assert_eq!(data.0, &[0x42]);

        let bytes = no_std_sync_server::NoStdSyncServer::deferred_unit_ser_return_event(
            &mut args,
            &mut scratch_event,
            6,
            (),
        )
        .unwrap();
        let event = ww_client_server::Event::from_ww_bytes(bytes).unwrap();
        assert_eq!(event.seq.0, 6);
    }
}
