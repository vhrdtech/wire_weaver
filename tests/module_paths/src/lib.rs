//! Types in modules (API-46), through generated server and client code: each is named by the path other crates see
//! (`module_paths_api::geometry::shapes::Label`, a root re-export, a re-export under another name), equal definitions
//! in different modules stay apart.

#[cfg(test)]
mod tests {
    use module_paths_api::geometry::Point;
    use module_paths_api::geometry::shapes::{Label, LabelOwned};
    use module_paths_api::{Hidden, LampLevel, Quantity, Renamed, Volt, limits, other, units};
    use std::sync::{Arc, Mutex};
    use tests_common::TestDevice;
    use wire_weaver::prelude::*;

    #[derive(Default)]
    struct SharedTestData {
        hidden: Option<Hidden>,
        renamed: Option<Renamed>,
    }

    mod server {
        use super::*;
        use tests_common::TestProcessEvents;
        use wire_weaver::{GetResult, SetResult};

        pub struct Server {
            pub data: Arc<Mutex<SharedTestData>>,
        }

        impl Server {
            fn mirror(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                p: Point,
            ) -> RpcResult<Point> {
                Ready(Point { x: -p.x, y: -p.y })
            }

            fn lift(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                p: other::Point,
            ) -> RpcResult<other::Point> {
                Ready(other::Point { x: p.x, y: p.y + 1 })
            }

            fn measure(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                label: Label<'_>,
            ) -> RpcResult<u32> {
                Ready(label.text.len() as u32)
            }

            fn name(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<Label<'_>> {
                Ready(Label { text: "probe" })
            }

            fn convert(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                q: Quantity<units::Volt>,
            ) -> RpcResult<Volt> {
                Ready(Volt { mv: q.value * 1000 })
            }

            fn clamp(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                shift: core::ops::Range<i32>,
                x: limits::Range<0, 10>,
            ) -> RpcResult<limits::Range<0, 10>> {
                Ready(limits::Range {
                    value: (x.value.clamp(0, 10) + shift.start).clamp(0, 10),
                })
            }

            fn lamp_light(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                level: LampLevel,
            ) -> RpcResult<LampLevel> {
                Ready(LampLevel {
                    step: level.step.min(3),
                })
            }

            fn set_hidden(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Hidden,
            ) -> SetResult<CommonError<'_>> {
                self.data.lock().unwrap().hidden = Some(value);
                SetResult::Set
            }

            fn get_hidden(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Hidden, CommonError<'_>> {
                match self.data.lock().unwrap().hidden {
                    Some(v) => GetResult::Value(v),
                    None => GetResult::GetError(CommonError::WrongState {
                        reason: Detail::none(),
                    }),
                }
            }

            fn set_renamed(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Renamed,
            ) -> SetResult<CommonError<'_>> {
                self.data.lock().unwrap().renamed = Some(value);
                SetResult::Set
            }

            fn get_renamed(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Renamed, CommonError<'_>> {
                match self.data.lock().unwrap().renamed {
                    Some(v) => GetResult::Value(v),
                    None => GetResult::GetError(CommonError::WrongState {
                        reason: Detail::none(),
                    }),
                }
            }
        }

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                module_paths_api :: ModulePaths for super::Server,
                server = true, no_alloc = true, use_async = false,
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
                module_paths_api :: ModulePaths for super::StdClient,
                client = "std_client",
            );
        }
    }

    use server::api_impl;
    use std_client::StdClient;

    fn start(path: &str) -> (TestDevice, Arc<Mutex<SharedTestData>>) {
        let _ = tracing_subscriber::fmt::try_init();
        let data = Arc::new(Mutex::new(SharedTestData::default()));
        let server = server::Server { data: data.clone() };
        let device = tests_common::start_device(
            path,
            server,
            module_paths_api::MODULE_PATHS_FULL_GID,
            module_paths_api::MODULE_PATHS_WIRE_VERSION,
            tests_common::api!(api_impl),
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn types_in_modules() {
        let (device, _data) = start("module_paths/methods");
        let client = connect(&device).await;
        let mirrored = client.mirror(Point { x: 3, y: -4 }).call().await.unwrap();
        assert_eq!(mirrored, Point { x: -3, y: 4 });
        let lifted = client
            .lift(other::Point { x: 3, y: -4 })
            .call()
            .await
            .unwrap();
        assert_eq!(lifted, other::Point { x: 3, y: -3 });
        let label = LabelOwned {
            text: "hello".into(),
        };
        assert_eq!(client.measure(label).call().await.unwrap(), 5);
        let v = client
            .convert(Quantity::<units::Volt>::new(3))
            .call()
            .await
            .unwrap();
        assert_eq!(v, Volt { mv: 3000 });
        assert_eq!(
            client.name().call().await.unwrap(),
            LabelOwned {
                text: "probe".into()
            }
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn re_exports() {
        let (device, data) = start("module_paths/properties");
        let client = connect(&device).await;
        client.write_hidden(Hidden { id: 7 }).write().await.unwrap();
        assert_eq!(client.read_hidden().read().await.unwrap(), Hidden { id: 7 });
        client
            .write_renamed(Renamed { id: 70_000 })
            .write()
            .await
            .unwrap();
        assert_eq!(
            client.read_renamed().read().await.unwrap(),
            Renamed { id: 70_000 }
        );
        assert_eq!(data.lock().unwrap().renamed, Some(Renamed { id: 70_000 }));
    }

    /// A trait in a private module is named by its re-export, by the server and by the client (API-88).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn trait_of_a_private_module() {
        let (device, _data) = start("module_paths/lamp");
        let client = connect(&device).await;
        let level = client.lamp().light(LampLevel { step: 9 }).call().await;
        assert_eq!(level.unwrap(), LampLevel { step: 3 });
    }

    /// A user type named `Range` is not `core::ops::Range`, and a module re-exported by `pub use` is named by it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn user_range_in_reexported_module() {
        let (device, _data) = start("module_paths/range");
        let client = connect(&device).await;
        let got = client
            .clamp(2..5, limits::Range { value: 7 })
            .call()
            .await
            .unwrap();
        assert_eq!(got, limits::Range { value: 9 });
    }

    /// Each definition is known by its path and name (`units::Volt` and `Volt` are two), a type re-exported under
    /// another name by that name.
    #[test]
    fn definitions_have_their_paths() {
        use wire_weaver_client::ww_self::{TypeLocationOwned, TypeOwned};
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../module_paths_api");
        let bundle = wire_weaver_core::load(&path, None, false).unwrap();
        let mut names: Vec<String> = bundle
            .types
            .iter()
            .filter_map(|l| match l {
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Struct(s),
                    ..
                } => Some(s.qualified_name()),
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Enum(e),
                    ..
                } => Some(e.qualified_name()),
                _ => None,
            })
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "Hidden",
                "LampLevel",
                "Quantity",
                "Renamed",
                "Volt",
                "geometry::Point",
                "geometry::shapes::Label",
                "limits::Range",
                "other::Point",
                "units::Volt",
            ]
        );
    }
}
