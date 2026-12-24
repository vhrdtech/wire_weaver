//! Cross-version calls (API-20, CLT-10): a device running an old version of its API (`cross_version_old_api`,
//! reported as `cross_version_api` 0.3.0) is rebooted by a host built against the new version 0.4.0. The new
//! generated client can't connect (the user API check refuses it), but a `traits_only` connection can, and its
//! `global_boot_api::Boot` calls reach the trait through a global trait path, wherever the old API put it.
//!
//! The trait clients send `GlobalCompact` paths (the trait's `ww_global` id): served like `GlobalFull`, and a
//! device built before the trait had an id (it answers `TraitNotFound` to every compact path) is asked again with
//! `GlobalFull`, and only that way from then on.
//!
//! The same firmware built with introspection resolves no global path itself (SRV-53): it answers them with
//! `TraitNotFound`, and the client finds the trait in its introspection data and asks again with the absolute path.

#[cfg(test)]
mod generations;

#[cfg(test)]
mod tests {
    use global_boot_api::{BootState, BootTarget};
    use std::sync::{Arc, RwLock};
    use wire_weaver::prelude::*;
    use wire_weaver::ww_version::{CompactVersion, FullVersion, GlobalTypeId, Version};
    use wire_weaver_client::{Attachment, Commander, DynClient, Error};
    use ww_client_server::ErrorKindOwned;

    /// `#[ww_api_root(wire = ..)]` (EVO-24): each version of the API has its wire version as a const next to its
    /// full version, on different lines here since the tree changed shape.
    #[test]
    fn wire_versions_of_both_apis() {
        use wire_weaver::ww_version::WireVersion;

        let old = cross_version_old_api::CROSS_VERSION_WIRE_VERSION;
        let new = cross_version_api::CROSS_VERSION_WIRE_VERSION;
        assert_eq!(old, WireVersion::new(1, 0));
        assert_eq!(new, WireVersion::new(2, 0));
        assert!(!old.same_line(&new));
        assert_eq!(new.to_string(), "w2.0");
        assert_eq!(
            cross_version_api::CROSS_VERSION_FULL_GID.crate_id,
            "cross_version_api"
        );
    }

    /// What the old device was asked to do.
    #[derive(Default)]
    struct Calls {
        rebooted_into: Option<BootTarget>,
        led_on: bool,
        /// Path kind of every request: `compact <id>`, `full <crate>::<trait>` or `absolute`
        paths: Vec<String>,
        /// Answer every `GlobalCompact` path with `TraitNotFound`, as firmware built before API-20 did
        pre_compact: bool,
    }

    /// Firmware already in the field: built from the 0.3.0 API.
    mod old_device {
        use super::*;

        pub struct OldDevice {
            pub calls: Arc<RwLock<Calls>>,
        }

        impl OldDevice {
            pub(super) fn led_on(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<()> {
                self.calls.write().unwrap().led_on = true;
                RpcResult::Ready(())
            }

            pub(super) fn led_off(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<()> {
                Unimplemented.into()
            }

            pub(super) fn device_uptime_s(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<u32> {
                RpcResult::Ready(42)
            }

            pub(super) fn device_boot_boot_state(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<BootState> {
                RpcResult::Ready(BootState::Confirmed)
            }

            pub(super) fn device_boot_confirm(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<Result<(), wire_weaver::Error<'_, global_boot_api::Error>>> {
                RpcResult::Ready(Ok(()))
            }

            pub(super) fn device_boot_revert(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<Result<(), wire_weaver::Error<'_, global_boot_api::Error>>> {
                RpcResult::Ready(Err(global_boot_api::Error::Unsupported.into()))
            }

            pub(super) fn device_boot_reboot(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                into: BootTarget,
            ) -> RpcResult<Result<(), wire_weaver::Error<'_, global_boot_api::Error>>> {
                self.calls.write().unwrap().rebooted_into = Some(into);
                RpcResult::Ready(Ok(()))
            }
        }

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                cross_version_old_api :: CrossVersion for super::OldDevice,
                server = true, no_alloc = true, use_async = false,
                method_model = "_=immediate",
                // firmware that resolves GlobalFull paths itself, by hash (SRV-53)
                global_paths = "full",
                property_model = "_=get_set",
            );
        }

        impl tests_common::TestProcessEvents for OldDevice {
            type Medium = ();

            fn process_request_from<'a>(
                &mut self,
                origin: &wire_weaver::CallContext,
                bytes: &[u8],
                scratch: &'a mut [u8],
                out: &mut impl BlockingEventOut,
                medium: (),
            ) -> Result<&'a [u8], ShrinkWrapError> {
                use ww_client_server::{PathKind, PathKindOwned, Request};
                let request = Request::from_ww_bytes(bytes)?;
                let mut calls = self.calls.write().unwrap();
                calls.paths.push(path_kind(&request));
                if calls.pre_compact && matches!(request.path_kind, PathKind::GlobalCompact { .. })
                {
                    drop(calls);
                    // an id no server knows: the generated code answers TraitNotFound, as an old one did to any id
                    let mut old = request.make_owned()?;
                    if let PathKindOwned::GlobalCompact { gid, .. } = &mut old.path_kind {
                        gid.gid = wire_weaver::ww_version::GlobalTypeId::new(4000);
                    }
                    let mut old = old.to_ww_bytes_owned()?;
                    let seq = Request::peek_seq(bytes)?;
                    let len = Request::set_seq(&mut old, seq)?.len();
                    let old = old.split_off(old.len() - len);
                    return self.process_request_from(origin, &old, scratch, out, medium);
                }
                drop(calls);
                self.process_request_from(origin, bytes, scratch, out, medium)
            }
        }
    }

    /// How a request names its resource: `compact <id>`, `full <crate>::<trait>` or `absolute`.
    fn path_kind(request: &ww_client_server::Request<'_>) -> String {
        use ww_client_server::PathKind;
        match &request.path_kind {
            PathKind::Absolute { .. } => "absolute".into(),
            PathKind::GlobalCompact { gid, .. } => format!("compact {}", gid.gid.id.0),
            PathKind::GlobalFull {
                gid, trait_name, ..
            } => {
                format!("full {}::{trait_name}", gid.crate_id)
            }
        }
    }

    /// The old firmware built with introspection: it resolves no global trait path itself (SRV-53).
    mod introspecting_device {
        use super::old_device::OldDevice;
        use super::*;

        /// [OldDevice]'s handlers, another dispatcher.
        pub struct IntrospectingDevice(pub OldDevice);

        impl std::ops::Deref for IntrospectingDevice {
            type Target = OldDevice;
            fn deref(&self) -> &OldDevice {
                &self.0
            }
        }

        impl std::ops::DerefMut for IntrospectingDevice {
            fn deref_mut(&mut self) -> &mut OldDevice {
                &mut self.0
            }
        }

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                cross_version_old_api :: CrossVersion for super::IntrospectingDevice,
                server = true, no_alloc = true, use_async = false,
                method_model = "_=immediate",
                property_model = "_=get_set",
                introspect = "no_docs",
            );
        }

        impl tests_common::TestProcessEvents for IntrospectingDevice {
            type Medium = ();

            fn process_request_from<'a>(
                &mut self,
                origin: &wire_weaver::CallContext,
                bytes: &[u8],
                scratch: &'a mut [u8],
                out: &mut impl BlockingEventOut,
                medium: (),
            ) -> Result<&'a [u8], ShrinkWrapError> {
                use ww_client_server::{Request, RequestKind};
                let request = Request::from_ww_bytes(bytes)?;
                // whether the client had the introspection data in its cache or asked for it doesn't matter here
                if !matches!(request.kind, RequestKind::Introspect) {
                    self.calls.write().unwrap().paths.push(path_kind(&request));
                }
                self.process_request_from(origin, bytes, scratch, out, medium)
            }
        }
    }

    /// The old firmware built with the defaults: no introspection, `GlobalCompact` paths only (SRV-97). A host
    /// reaches a trait without a compact id through the device's bundle, found by its API hash (INT-22).
    mod compact_device {
        use super::old_device::OldDevice;
        use super::*;

        /// [OldDevice]'s handlers, another dispatcher.
        pub struct CompactDevice(pub OldDevice);

        impl std::ops::Deref for CompactDevice {
            type Target = OldDevice;
            fn deref(&self) -> &OldDevice {
                &self.0
            }
        }

        impl std::ops::DerefMut for CompactDevice {
            fn deref_mut(&mut self) -> &mut OldDevice {
                &mut self.0
            }
        }

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                cross_version_old_api :: CrossVersion for super::CompactDevice,
                server = true, no_alloc = true, use_async = false,
                method_model = "_=immediate",
                property_model = "_=get_set",
            );
        }

        impl tests_common::TestProcessEvents for CompactDevice {
            type Medium = ();

            /// Answers a compact path as for a trait without an id: an id no server knows, `TraitNotFound`.
            fn process_request_from<'a>(
                &mut self,
                origin: &wire_weaver::CallContext,
                bytes: &[u8],
                scratch: &'a mut [u8],
                out: &mut impl BlockingEventOut,
                medium: (),
            ) -> Result<&'a [u8], ShrinkWrapError> {
                use ww_client_server::{PathKind, PathKindOwned, Request};
                let request = Request::from_ww_bytes(bytes)?;
                self.calls.write().unwrap().paths.push(path_kind(&request));
                if matches!(request.path_kind, PathKind::GlobalCompact { .. }) {
                    let mut unknown = request.make_owned()?;
                    if let PathKindOwned::GlobalCompact { gid, .. } = &mut unknown.path_kind {
                        gid.gid = wire_weaver::ww_version::GlobalTypeId::new(4000);
                    }
                    let mut unknown = unknown.to_ww_bytes_owned()?;
                    let seq = Request::peek_seq(bytes)?;
                    let len = Request::set_seq(&mut unknown, seq)?.len();
                    let unknown = unknown.split_off(unknown.len() - len);
                    return self.process_request_from(origin, &unknown, scratch, out, medium);
                }
                self.process_request_from(origin, bytes, scratch, out, medium)
            }
        }
    }

    /// Host built against the new 0.4.0 API.
    mod new_client {
        use wire_weaver_client::{ClientConfig, Commander, WwClient};

        pub struct NewClient {
            #[allow(dead_code, reason = "the commander is never connected in this test")]
            pub cmd: Commander,
        }

        impl WwClient for NewClient {
            fn default_config() -> ClientConfig {
                ClientConfig::default()
            }

            fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
                Ok(Self { cmd })
            }
        }

        mod api_client {
            wire_weaver::ww_codegen!(
                cross_version_api :: CrossVersion for super::NewClient,
                client = "std_client",
            );
        }
    }

    /// Generic `global_boot_api::Boot` client, knows nothing about the device's API.
    struct BootControl {
        cmd: Commander,
    }

    impl BootControl {
        fn new(attachment: Attachment) -> Self {
            assert_eq!(attachment.trait_name(), "Boot");
            Self {
                cmd: attachment.cmd_tx_take(),
            }
        }
    }

    mod boot_control_client {
        use super::*;
        wire_weaver::ww_codegen!(
            global_boot_api :: Boot for BootControl,
            client = "trait_client",
            no_alloc = false,
            use_async = true,
        );
    }

    /// `global_boot_api::Missing` client: the old device doesn't implement it.
    struct Inventory {
        cmd: Commander,
    }

    mod inventory_client {
        use super::*;
        wire_weaver::ww_codegen!(
            global_boot_api :: Missing for Inventory,
            client = "trait_client",
            no_alloc = false,
            use_async = true,
        );
    }

    fn start_old_device(path: &str) -> (Arc<RwLock<Calls>>, tests_common::TestDevice) {
        start_device(path, false)
    }

    fn start_device(
        path: &str,
        pre_compact: bool,
    ) -> (Arc<RwLock<Calls>>, tests_common::TestDevice) {
        let _ = tracing_subscriber::fmt::try_init();
        let calls = Arc::new(RwLock::new(Calls {
            pre_compact,
            ..Calls::default()
        }));
        let server = old_device::OldDevice {
            calls: calls.clone(),
        };
        let device = tests_common::start_device(
            path,
            server,
            // what the old firmware reports: the same API crate as the host's, an older version on another wire line
            FullVersion::new("cross_version_api", Version::new(0, 3, 0)),
            cross_version_old_api::CROSS_VERSION_WIRE_VERSION,
            tests_common::api!(old_device::api_impl),
        );
        (calls, device)
    }

    /// [start_old_device], built with introspection.
    fn start_introspecting_device(path: &str) -> (Arc<RwLock<Calls>>, tests_common::TestDevice) {
        let _ = tracing_subscriber::fmt::try_init();
        let calls = Arc::new(RwLock::new(Calls::default()));
        let server = introspecting_device::IntrospectingDevice(old_device::OldDevice {
            calls: calls.clone(),
        });
        let device = tests_common::start_device(
            path,
            server,
            FullVersion::new("cross_version_api", Version::new(0, 3, 0)),
            cross_version_old_api::CROSS_VERSION_WIRE_VERSION,
            tests_common::api!(introspecting_device::api_impl),
        );
        (calls, device)
    }

    /// [start_old_device], built with the defaults: no introspection, compact paths only.
    fn start_compact_device(path: &str) -> (Arc<RwLock<Calls>>, tests_common::TestDevice) {
        let _ = tracing_subscriber::fmt::try_init();
        let calls = Arc::new(RwLock::new(Calls::default()));
        let server = compact_device::CompactDevice(old_device::OldDevice {
            calls: calls.clone(),
        });
        let device = tests_common::start_device(
            path,
            server,
            FullVersion::new("cross_version_api", Version::new(0, 3, 0)),
            cross_version_old_api::CROSS_VERSION_WIRE_VERSION,
            tests_common::api!(compact_device::api_impl),
        );
        (calls, device)
    }

    /// Without the connection's own clock steering (CLT-46): its `Clock::now()` try would be in the recorded calls.
    async fn connect_traits_only(device: &tests_common::TestDevice) -> DynClient {
        DynClient::traits_only(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
                .clock_sync(false)
        })
        .connect()
        .await
        .expect("connect")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn new_api_client_is_refused() {
        let (_calls, device) = start_old_device("cross_version/refused");
        let r = new_client::NewClient::config(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
        })
        .connect()
        .await;
        let e = r
            .err()
            .expect("a client of another wire line must not connect");
        assert!(
            // another wire line (EVO-25), named both ways
            matches!(e.downcast_ref::<Error>(), Some(e @ Error::IncompatibleDeviceProtocol { .. })
                if e.to_string().contains("at wire w1.0") && e.to_string().contains("at wire w2.0")),
            "{e:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn old_device_rebooted_by_new_client() {
        let (calls, device) = start_old_device("cross_version/reboot");
        let client = connect_traits_only(&device).await;
        assert_eq!(
            client.device_api_info().user_api_version.crate_id,
            "cross_version_api"
        );

        // --8<-- [start:global_attachment]
        let boot =
            BootControl::new(client.global_attachment(global_boot_api::BOOT_FULL_GID, "Boot"));
        // --8<-- [end:global_attachment]
        let state = boot.boot_state().call().await.unwrap();
        assert_eq!(state, BootState::Confirmed);
        boot.reboot(BootTarget::Updater).call().await.unwrap();
        assert_eq!(
            calls.read().unwrap().rebooted_into,
            Some(BootTarget::Updater)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn trait_not_implemented() {
        let (_calls, device) = start_old_device("cross_version/not_found");
        let client = connect_traits_only(&device).await;
        let inventory = Inventory {
            cmd: client.cmd().clone(),
        };
        let r = inventory.ping().call().await;
        assert!(
            matches!(&r, Err(Error::RemoteError(e)) if matches!(e.kind, ErrorKindOwned::TraitNotFound)),
            "{r:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn incompatible_trait_version_not_found() {
        let (_calls, device) = start_old_device("cross_version/trait_version");
        let client = connect_traits_only(&device).await;
        // a global_boot_api 0.2 host: same trait, a version the device doesn't have
        let gid = FullVersion::new("global_boot_api", Version::new(0, 2, 0));
        let path = ww_client_server::resource_path([0]); // boot_state
        let r = client
            .cmd()
            .prepare_call::<BootState, Error>(
                ww_client_server::PathKind::global(gid, None, "Boot", &path),
                Ok(vec![]),
                "Boot::boot_state",
            )
            .call()
            .await;
        assert!(
            matches!(&r, Err(Error::RemoteError(e)) if matches!(e.kind, ErrorKindOwned::TraitNotFound)),
            "{r:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn absolute_paths_refused_when_traits_only() {
        let (calls, device) = start_old_device("cross_version/absolute");
        let client = connect_traits_only(&device).await;
        // led_on of the old API, at [0]: the host can't know that is still what [0] means
        let path = ww_client_server::resource_path([0]);
        let r = client
            .cmd()
            .prepare_call::<(), Error>(
                ww_client_server::PathKind::absolute(&path),
                Ok(vec![]),
                "Old::led_on",
            )
            .call()
            .await;
        assert!(
            matches!(r, Err(Error::AbsolutePathInTraitsOnly(_))),
            "{r:?}"
        );
        assert!(!calls.read().unwrap().led_on);
    }

    fn paths(calls: &RwLock<Calls>) -> Vec<String> {
        calls.read().unwrap().paths.clone()
    }

    fn is_trait_not_found<T: std::fmt::Debug>(r: &Result<T, Error>) -> bool {
        matches!(r, Err(Error::RemoteError(e)) if matches!(e.kind, ErrorKindOwned::TraitNotFound))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn compact_trait_path_served() {
        let (calls, device) = start_old_device("cross_version/compact");
        let client = connect_traits_only(&device).await;
        let id = global_boot_api::BOOT_COMPACT_GID
            .expect("BootControl has a ww_global id")
            .gid
            .id
            .0;
        let boot =
            BootControl::new(client.global_attachment(global_boot_api::BOOT_FULL_GID, "Boot"));
        assert_eq!(
            boot.boot_state().call().await.unwrap(),
            BootState::Confirmed
        );
        boot.reboot(BootTarget::Updater).call().await.unwrap();
        assert_eq!(
            calls.read().unwrap().rebooted_into,
            Some(BootTarget::Updater)
        );
        assert_eq!(
            paths(&calls),
            [format!("compact {id}"), format!("compact {id}")]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn compact_trait_path_not_found() {
        let (calls, device) = start_old_device("cross_version/compact_not_found");
        let client = connect_traits_only(&device).await;
        let boot = global_boot_api::BOOT_COMPACT_GID.unwrap();
        let call = |gid: CompactVersion| {
            let path = ww_client_server::resource_path([0]); // boot_state
            client
                .cmd()
                .prepare_call::<BootState, Error>(
                    ww_client_server::PathKind::GlobalCompact {
                        gid,
                        path_from_trait: RefVec::Slice { slice: &path },
                    },
                    Ok(vec![]),
                    "BootControl::boot_state",
                )
                .call()
        };
        assert_eq!(call(boot).await.unwrap(), BootState::Confirmed);
        // an id the registry doesn't have, a crate's id (ww_log), Boot of an incompatible global_boot_api version
        let unknown = CompactVersion::new(GlobalTypeId::new(4000), 0, 1, 0);
        let crate_id = CompactVersion::new(ww_global::WW_LOG, 0, 1, 0);
        let old_version = CompactVersion::new(boot.gid, 0, 2, 0);
        for gid in [unknown, crate_id, old_version] {
            let r = call(gid).await;
            assert!(is_trait_not_found(&r), "{gid:?}: {r:?}");
        }
        // the compatible version goes compact; the incompatible one is asked again with GlobalFull (it could be a
        // device from before the id), the others have no trait to name. After the GlobalFull TraitNotFound the
        // client looks for the trait in the device's API (SRV-53, none here: an incompatible version), and from
        // then on would resolve the connection's global paths itself if it had the API, so that comes last.
        let id = boot.gid.id.0;
        assert_eq!(
            paths(&calls),
            [
                format!("compact {id}"),
                "compact 4000".into(),
                "compact 0".into(),
                format!("compact {id}"),
                "full global_boot_api::Boot".into(),
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn device_without_compact_ids_asked_again_with_full_path() {
        let (calls, device) = start_device("cross_version/pre_compact", true);
        let client = connect_traits_only(&device).await;
        let id = global_boot_api::BOOT_COMPACT_GID.unwrap().gid.id.0;
        let boot =
            BootControl::new(client.global_attachment(global_boot_api::BOOT_FULL_GID, "Boot"));
        assert_eq!(
            boot.boot_state().call().await.unwrap(),
            BootState::Confirmed
        );
        boot.reboot(BootTarget::Updater).call().await.unwrap();
        assert_eq!(
            calls.read().unwrap().rebooted_into,
            Some(BootTarget::Updater)
        );
        // one TraitNotFound, then the connection remembers the trait goes by its full path
        assert_eq!(
            paths(&calls),
            [
                format!("compact {id}"),
                "full global_boot_api::Boot".into(),
                "full global_boot_api::Boot".into(),
            ]
        );
        // a new connection tries the compact path again
        client.cmd().disconnect().asynch().await.unwrap();
        let client = connect_traits_only(&device).await;
        let boot =
            BootControl::new(client.global_attachment(global_boot_api::BOOT_FULL_GID, "Boot"));
        boot.boot_state().call().await.unwrap();
        assert_eq!(
            paths(&calls)[3..],
            [format!("compact {id}"), "full global_boot_api::Boot".into()]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn global_path_resolved_from_introspection_after_trait_not_found() {
        let (calls, device) = start_introspecting_device("cross_version/srv53_traits_only");
        let client = connect_traits_only(&device).await;
        let id = global_boot_api::BOOT_COMPACT_GID.unwrap().gid.id.0;
        let boot =
            BootControl::new(client.global_attachment(global_boot_api::BOOT_FULL_GID, "Boot"));
        assert_eq!(
            boot.boot_state().call().await.unwrap(),
            BootState::Confirmed
        );
        boot.reboot(BootTarget::Updater).call().await.unwrap();
        assert_eq!(
            calls.read().unwrap().rebooted_into,
            Some(BootTarget::Updater)
        );
        // the device resolves no global path: TraitNotFound to the compact one, then to the full one, then the
        // client asks with the absolute path from the introspection data, and the next call does that right away
        assert_eq!(
            paths(&calls),
            [
                format!("compact {id}"),
                "full global_boot_api::Boot".into(),
                "absolute".into(),
                "absolute".into(),
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn full_path_resolved_from_the_bundle_by_hash() {
        let (calls, device) = start_compact_device("cross_version/srv97_by_hash");
        let client = connect_traits_only(&device).await;
        let id = global_boot_api::BOOT_COMPACT_GID.unwrap().gid.id.0;
        let boot =
            BootControl::new(client.global_attachment(global_boot_api::BOOT_FULL_GID, "Boot"));
        assert_eq!(
            boot.boot_state().call().await.unwrap(),
            BootState::Confirmed
        );
        boot.reboot(BootTarget::Updater).call().await.unwrap();
        // the device serves no GlobalFull path and sends no introspection data: the client finds the bundle by the
        // API hash the device reported (seeded into the cache by `tests_common::api!`) and asks with the absolute path
        assert_eq!(
            paths(&calls),
            [
                format!("compact {id}"),
                "full global_boot_api::Boot".into(),
                "absolute".into(),
                "absolute".into(),
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn global_path_resolved_at_once_with_introspection_known() {
        let (calls, device) = start_introspecting_device("cross_version/srv53_dynamic");
        // a dynamic client gets the device's introspection data when it connects
        let client = DynClient::from_config(
            wire_weaver_client::ClientConfig::new()
                .in_process_path(device.path())
                .resolver(tests_common::resolver())
                .clock_sync(false),
        )
        .connect()
        .await
        .expect("connect");
        let boot =
            BootControl::new(client.global_attachment(global_boot_api::BOOT_FULL_GID, "Boot"));
        assert_eq!(
            boot.boot_state().call().await.unwrap(),
            BootState::Confirmed
        );
        assert_eq!(paths(&calls), ["absolute"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn trait_missing_from_introspection_not_found() {
        let (calls, device) = start_introspecting_device("cross_version/srv53_missing");
        let client = connect_traits_only(&device).await;
        let inventory = Inventory {
            cmd: client.cmd().clone(),
        };
        let r = inventory.ping().call().await;
        assert!(
            matches!(&r, Err(Error::RemoteError(e)) if matches!(e.kind, ErrorKindOwned::TraitNotFound)),
            "{r:?}"
        );
        // asked once by id and once by name, the introspection data has no such trait either
        let id = ww_global::trait_id("global_boot_api", "Missing")
            .unwrap()
            .id
            .0;
        assert_eq!(
            paths(&calls),
            [
                format!("compact {id}"),
                "full global_boot_api::Missing".into()
            ]
        );
    }
}
