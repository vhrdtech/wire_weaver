//! Types of a crate that isn't a wire_weaver API crate (API-60): `standalone_units` has `shrink_wrap` as a plain
//! dependency and no `#[ww_trait]`; `standalone_api` uses its types and re-exports it. This crate doesn't depend
//! on `standalone_units`, so the generated server and client name its types through `standalone_api`'s re-export.

#[cfg(test)]
mod tests {
    use standalone_api::Supply;
    use standalone_api::standalone_units::units::{Ampere, Volt};
    use standalone_api::standalone_units::{Milli, Reading, Source};
    use wire_weaver_client::{ClientConfig, Commander, WwClient};

    mod device {
        use super::*;
        use tests_common::TestProcessEvents;
        use wire_weaver::BlockingEventOut;
        use wire_weaver::prelude::*;

        pub struct Device {
            pub limit: Milli<Ampere>,
        }

        impl Device {
            fn supply(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<Supply> {
                RpcResult::Ready(Supply {
                    voltage: Milli::new(3300),
                    source: Source::Estimated { confidence: 90 },
                })
            }

            fn set_limit(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                current: Milli<Ampere>,
            ) -> RpcResult<()> {
                self.limit = current;
                RpcResult::Ready(())
            }

            fn last_reading(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<Reading> {
                RpcResult::Ready(Reading {
                    value: Milli::new(1200),
                    samples: 4,
                })
            }

            fn get_limit(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<Milli<Ampere>, CommonError<'_>> {
                Value(self.limit)
            }
        }

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                standalone_api :: Standalone for super::Device,
                server = true, no_alloc = true, use_async = false,
                method_model = "_=immediate",
                property_model = "_=get_set",
                introspect = "no_docs",
            );
        }

        impl TestProcessEvents for Device {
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

    pub struct Host {
        cmd: Commander,
    }

    impl WwClient for Host {
        fn default_config() -> ClientConfig {
            ClientConfig::default()
        }

        fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
            Ok(Self { cmd })
        }
    }

    mod api_client {
        wire_weaver::ww_codegen!(
            standalone_api :: Standalone for super::Host,
            client = "std_client",
        );
    }

    async fn connect(path: &str) -> (tests_common::TestDevice, Host) {
        let _ = tracing_subscriber::fmt::try_init();
        let device = tests_common::start_device(
            path,
            device::Device {
                limit: Milli::new(500),
            },
            standalone_api::STANDALONE_FULL_GID,
            standalone_api::STANDALONE_WIRE_VERSION,
            tests_common::api!(device::api_impl),
        );
        let host = Host::config(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
        })
        .connect()
        .await
        .unwrap();
        (device, host)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn standalone_types_are_exchanged() {
        let (_device, host) = connect("standalone/exchange").await;
        let supply = host.supply().call().await.unwrap();
        assert_eq!(supply.voltage, Milli::<Volt>::new(3300));
        assert_eq!(supply.source, Source::Estimated { confidence: 90 });
        assert_eq!(host.read_limit().read().await.unwrap(), Milli::new(500));
        host.set_limit(Milli::new(750)).call().await.unwrap();
        assert_eq!(host.read_limit().read().await.unwrap(), Milli::new(750));
        let reading = host.last_reading().call().await.unwrap();
        assert_eq!(reading.value, Milli::<Volt>::new(1200));
        assert_eq!(reading.samples, 4);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn introspection_names_the_defining_crate() {
        use ww_self::{TypeLocationOwned, TypeOwned};
        let (_device, host) = connect("standalone/introspect").await;
        let bundle = host.cmd.introspect().get().await.unwrap().unwrap();
        let crates: Vec<_> = bundle
            .ext_crates
            .iter()
            .map(|c| c.crate_id.as_str())
            .collect();
        assert!(crates.contains(&"standalone_units"), "{crates:?}");
        let milli = bundle.types.iter().find_map(|l| match l {
            TypeLocationOwned::InLine {
                ty: TypeOwned::Struct(s),
                crate_idx,
            } if s.ident == "Milli" => Some(crate_idx.0),
            _ => None,
        });
        let crate_idx = milli.expect("Milli in the device's API");
        assert_eq!(
            bundle.ext_crates[crate_idx as usize].crate_id,
            "standalone_units"
        );
    }

    /// The directives and field attributes behind `cfg_attr(feature = "shrink_wrap", ..)` are in the model: the
    /// walker read `standalone_units` with the feature `standalone_api` turns on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn introspection_reads_cfg_attr_directives() {
        use wire_weaver::shrink_wrap::ElementSize;
        use ww_self::{FieldsOwned, Repr, TypeLocationOwned, TypeOwned};
        let (_device, host) = connect("standalone/cfg_attr").await;
        let bundle = host.cmd.introspect().get().await.unwrap().unwrap();
        let in_line = |name: &str| {
            bundle
                .types
                .iter()
                .find_map(|l| match l {
                    TypeLocationOwned::InLine { ty, .. } => match ty {
                        TypeOwned::Struct(s) if s.ident == name => Some(ty.clone()),
                        TypeOwned::Enum(e) if e.ident == name => Some(ty.clone()),
                        _ => None,
                    },
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{name} in the device's API"))
        };
        let TypeOwned::Struct(milli) = in_line("Milli") else {
            panic!("Milli is a struct")
        };
        assert!(matches!(milli.size, ElementSize::Sized { .. }), "{milli:?}");
        let TypeOwned::Enum(source) = in_line("Source") else {
            panic!("Source is an enum")
        };
        assert_eq!(source.size, ElementSize::SelfDescribing);
        assert_eq!(source.repr, Repr::BitAligned(4));
        let TypeOwned::Struct(reading) = in_line("Reading") else {
            panic!("Reading is a struct")
        };
        assert_eq!(reading.size, ElementSize::Unsized);
        let FieldsOwned::Named(fields) = &reading.fields else {
            panic!("Reading has named fields")
        };
        let names: Vec<_> = fields.iter().filter_map(|f| f.ident.as_deref()).collect();
        assert_eq!(names, ["value", "samples"]);
    }
}
