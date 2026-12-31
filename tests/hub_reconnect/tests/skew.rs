//! A program and a hub of wire_weaver 0.30 with a newer hub and program: the hold requests (SRV-118) are gone from the
//! hub's API, and everything else goes on.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tests_common::TestProcessEventsAsync;
use tests_common::locked::Locked;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::SerializeShrinkWrapOwned;
use wire_weaver_client::hub::HubClient;
use wire_weaver_client::{CallError, Error};
use ww_client_server::{PathKind, resource_path};
use ww_hub::{Bound, Exit, HubConfig};
use ww_hub_api::HandoverError;

/// The hub API's item that had the hold requests.
const HOLDS: u32 = 11;

struct OlderHub {
    /// What it was told to do.
    told: Arc<Mutex<Vec<String>>>,
}

mod api_impl {
    wire_weaver::ww_codegen!(
        hub_reconnect_api :: hub_0_30::OlderHub for super::OlderHub,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
    );
}

impl OlderHub {
    async fn info(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> RpcResult<hub_reconnect_api::hub_0_30::OlderHubInfo<'_>> {
        RpcResult::Ready(hub_reconnect_api::hub_0_30::OlderHubInfo {
            hub_version: "0.0.1",
            ww_version: "0.30.0",
            pid: 4711,
            exe: "ww",
            started_ms: 7,
            socket: "hub.sock",
        })
    }

    async fn handover(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        socket: &'_ str,
    ) -> RpcResult<
        Result<(), wire_weaver::Error<'_, hub_reconnect_api::hub_0_30::OlderHandoverError>>,
    > {
        self.told.locked().push(format!("handover {socket}"));
        RpcResult::Ready(match socket {
            "nobody" => Err(hub_reconnect_api::hub_0_30::OlderHandoverError::Unreachable.into()),
            _ => Ok(()),
        })
    }

    async fn shutdown(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        self.told.locked().push("shutdown".into());
        RpcResult::Ready(())
    }

    async fn holds_list(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _key: &'_ str,
    ) -> RpcResult<wire_weaver::shrink_wrap::RefVec<'_, u8>> {
        Unimplemented.into()
    }
}

impl TestProcessEventsAsync for OlderHub {
    type Medium = ();

    async fn process_request_from<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        bytes: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl EventOut,
        medium: (),
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, bytes, scratch, out, medium)
            .await
    }
}

fn runtime_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ww-skew-{name}-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// What `ww hub replace`, `ww hub stop` and the replacing of an older hub need of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_program_replaces_and_stops_an_older_hub() {
    let socket = runtime_dir("older").join("api.sock");
    let told = Arc::<Mutex<Vec<String>>>::default();
    let _older = tests_common::start_device_async_ipc(
        &socket,
        OlderHub { told: told.clone() },
        ww_hub_api::HUB_FULL_GID,
        // the line of that hub, not the current one's
        wire_weaver::ww_version::WireVersion::new(1, 0),
        tests_common::api!(api_impl),
    );
    let hub = HubClient::config(|c| c.ipc_path(socket.display().to_string()))
        .connect()
        .await
        .expect("its wire line is served");
    let info = hub.info().call().await.unwrap();
    assert_eq!(
        (info.hub_version.as_str(), info.ww_version.as_str()),
        ("0.0.1", "0.30.0")
    );
    assert_eq!((info.pid, info.started_ms), (4711, 7));
    assert_eq!(
        (info.exe.as_str(), info.socket.as_str()),
        ("ww", "hub.sock")
    );
    hub.handover("next.sock".into()).call().await.unwrap();
    let refused = hub.handover("nobody".into()).call().await;
    assert!(
        matches!(refused, Err(CallError::Device(HandoverError::Unreachable))),
        "{refused:?}"
    );
    hub.shutdown().call().await.unwrap();
    assert_eq!(
        *told.locked(),
        ["handover next.sock", "handover nobody", "shutdown"]
    );
}

/// `ww hub holds` and `ww hub end-hold` of 0.30 are told that the hub has no such thing, and the rest goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_older_program_is_told_that_the_hub_has_no_holds() {
    let dir = runtime_dir("newer");
    let bound = Bound::bind(HubConfig {
        runtime_dir: dir.clone(),
        idle_exit: Duration::from_secs(60),
        linger: Duration::from_secs(30),
        version: ww_hub::HUB_VERSION.into(),
        sync: false,
        sync_linger: None,
        sync_options: Default::default(),
        adopt_attach: Duration::from_secs(5),
        state_dir: None,
        resolver: tests_common::resolver(),
        captures: None,
        saves_exit_wait: ww_hub::SAVES_EXIT_WAIT,
    })
    .unwrap()
    .expect("no other hub runs");
    let running = tokio::spawn(bound.run());
    let socket = dir.join(ww_local_socket::files::HUB_SOCKET);
    let hub = HubClient::config(|c| {
        c.hub_api_at(socket.display().to_string())
            .hub_reconnect(None)
    })
    .connect()
    .await
    .unwrap();
    let key = "ipc:nothing".to_string();
    let list = key.to_ww_bytes_owned().unwrap();
    let end = [&list[..], &[1, 0, 0, 0]].concat();
    for (method, args) in [(0, list), (1, end)] {
        let path = resource_path([HOLDS, method]);
        let path = PathKind::Absolute {
            path: wire_weaver::shrink_wrap::RefVec::Slice { slice: &path },
        };
        let asked = hub.cmd().prepare_call::<(), Error>(path, Ok(args), "holds");
        let answer = asked.call().await.expect_err("no such item").to_string();
        assert!(answer.contains("no such item"), "{method}: {answer}");
    }
    let armed = hub.armed().list(key).call().await.unwrap();
    assert!(armed.is_empty(), "the item behind it is where it was");
    hub.shutdown().call().await.unwrap();
    assert_eq!(running.await.unwrap(), Exit::Shutdown);
}
