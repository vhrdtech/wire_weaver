//! Devices with introspection off (INT-22): the device sends only its API hashes, and the host finds the bundle by
//! hash. Each test puts the bundle in exactly one source of its own resolver and connects the dynamic client.

#[cfg(test)]
mod tests {
    use introspect_compressed_api::{
        INTROSPECT_COMPRESSED_FULL_GID, INTROSPECT_COMPRESSED_WIRE_VERSION,
    };
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use wire_weaver::shrink_wrap::SerializeShrinkWrapOwned;
    use wire_weaver_client::snapshots::{Dir, Origin, Resolver, Set, bundles, cache};
    use wire_weaver_client::{ClientConfig, DynClient, DynResource};
    use ww_self::ApiBundleOwned;

    mod server {
        use introspect_compressed_api::ChannelId;
        use wire_weaver::prelude::*;

        #[derive(Default)]
        pub struct Server {
            on: [bool; 4],
            enabled: bool,
        }

        impl Server {
            fn toggle(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                channel: ChannelId,
            ) -> RpcResult<bool> {
                let on = self.on.get_mut(usize::from(channel.0));
                Ready(
                    on.map(|on| {
                        *on = !*on;
                        *on
                    }) == Some(true),
                )
            }

            fn all_off(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
                self.on = [false; 4];
                Ready(())
            }

            fn set_enabled(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: bool,
            ) -> SetResult<CommonError<'_>> {
                self.enabled = value;
                SetResult::Set
            }

            fn get_enabled(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> GetResult<bool, CommonError<'_>> {
                Value(self.enabled)
            }
        }

        impl tests_common::TestProcessEvents for Server {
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

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                introspect_compressed_api :: IntrospectCompressed for super::Server,
                server = true, no_alloc = true, use_async = false,
                method_model = "_=immediate",
                property_model = "_=get_set",
                introspect = "disabled",
            );
        }
    }

    /// The bytes this build would send, which it keeps although it sends nothing, and the hash they go by.
    fn device_bytes() -> (&'static [u8], bundles::Hash) {
        let bytes = &server::api_impl::WW_SELF_BYTES[..];
        let hash = ww_self::signature::api_hash(bytes);
        let reported = server::api_impl::api_hash();
        assert_eq!(
            reported.no_docs.hash.as_slice(),
            &hash[..],
            "the device reports the hash of these bytes"
        );
        (bytes, hash)
    }

    fn file_name() -> String {
        let (_, hash) = device_bytes();
        let version = INTROSPECT_COMPRESSED_FULL_GID.make_owned();
        bundles::file_name(&version, &hash)
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ww_introspect_by_hash_{name}_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A resolver that finds what the device left out (the workspace's snapshots, offline), with `with` added.
    fn resolver(with: impl FnOnce(Resolver) -> Resolver) -> &'static Resolver {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR"));
        Box::leak(Box::new(with(Resolver::offline(workspace))))
    }

    /// The device's API as a host knows it: the bytes it would send, with what they leave out put back.
    fn expected(resolver: &Resolver) -> Vec<u8> {
        let (bytes, _) = device_bytes();
        let bundle = wire_weaver_client::decode_introspection(bytes, resolver)
            .unwrap()
            .unwrap();
        bundle.to_ww_bytes_owned().unwrap()
    }

    /// Connects the dynamic client to a device with introspection off through `resolver`, checks it knows the API
    /// and calls through it, and that `introspect().get()` finds it too.
    async fn connect_and_call(path: &str, resolver: &'static Resolver) {
        let (_, hash) = device_bytes();
        let device = tests_common::start_device(
            path,
            server::Server::default(),
            INTROSPECT_COMPRESSED_FULL_GID,
            INTROSPECT_COMPRESSED_WIRE_VERSION,
            // nothing of it goes into the shared test cache
            tests_common::DeviceApi::reporting(server::api_impl::api_hash()),
        );
        let client = DynClient::from_config(
            ClientConfig::new()
                .in_process_path(device.path())
                .resolver(resolver),
        )
        .connect()
        .await
        .expect("connect");
        let introspect = client
            .device_introspect()
            .expect("the host found the bundle by hash");
        assert_eq!(
            introspect.api_bundle.to_ww_bytes_owned().unwrap(),
            expected(resolver)
        );
        assert_eq!(introspect.sent_size, server::api_impl::WW_SELF_BYTES.len());
        assert!(resolver.device_bundle(None, &hash).is_some());

        let root = DynResource::root(Arc::clone(&introspect.api_bundle));
        let r = root
            .child("all_off")
            .unwrap()
            .call(client.cmd(), &[])
            .await
            .unwrap();
        assert_eq!(r, None);

        let got: ApiBundleOwned = client.cmd().introspect().get().await.unwrap().unwrap();
        assert_eq!(got.to_ww_bytes_owned().unwrap(), expected(resolver));
    }

    /// Nowhere: the connection works, the API is not known.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unknown_without_a_bundle() {
        let device = tests_common::start_device(
            "introspect_by_hash/nowhere",
            server::Server::default(),
            INTROSPECT_COMPRESSED_FULL_GID,
            INTROSPECT_COMPRESSED_WIRE_VERSION,
            tests_common::DeviceApi::reporting(server::api_impl::api_hash()),
        );
        let client = DynClient::from_config(
            ClientConfig::new()
                .in_process_path(device.path())
                .resolver(resolver(|r| r)),
        )
        .connect()
        .await
        .expect("connect");
        assert!(client.device_introspect().is_none());
    }

    /// Embedded in the host, as `snapshot_set!()` embeds every crate's `api_snapshots/bundles/`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn from_an_embedded_set() {
        let (bytes, hash) = device_bytes();
        let name: &'static str = Box::leak(file_name().into_boxed_str());
        let set: &'static Set = Box::leak(Box::new(Set::new(
            &[],
            &[],
            Box::leak(Box::new([(name, bytes)])),
        )));
        let resolver = resolver(|r| r.with_set(set));
        assert!(matches!(
            resolver.device_bundle(None, &hash).unwrap().origin,
            Origin::Set(_)
        ));
        connect_and_call("introspect_by_hash/set", resolver).await;
    }

    /// In the `api_snapshots/bundles/` of a crate the host can read, as a crate carries its devices' bundles; the
    /// hit, after the cache as a host's Cargo sources are, is copied into the cache.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn from_a_crates_bundles_dir() {
        let (bytes, hash) = device_bytes();
        let root = scratch("crate");
        let crate_dir = root.join("introspect_compressed_api");
        let dir = Dir::of_crate(&crate_dir).bundles_dir();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(file_name()), bytes).unwrap();
        let home = root.join("home");
        let resolver = resolver(|r| r.with_cache(&home).with_crate_dirs([&crate_dir]));
        connect_and_call("introspect_by_hash/crate", resolver).await;
        let cached = cache::snapshots_dir(&home).bundles_dir().join(file_name());
        assert_eq!(fs::read(cached).unwrap(), bytes);
        assert!(matches!(
            resolver.device_bundle(None, &hash).unwrap().origin,
            Origin::Dir(_)
        ));
        fs::remove_dir_all(&root).unwrap();
    }

    /// In the cache, where codegen and downloads from devices put it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn from_the_cache() {
        let (bytes, _) = device_bytes();
        let home = scratch("cache");
        let hash = server::api_impl::api_hash().make_owned();
        let resolver = resolver(|r| r.with_cache(&home));
        wire_weaver_client::cache_introspection(resolver, bytes, &hash).unwrap();
        connect_and_call("introspect_by_hash/cache", resolver).await;
        fs::remove_dir_all(&home).unwrap();
    }
}
