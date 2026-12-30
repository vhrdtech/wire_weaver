//! The TV's local trait (CLT-87): a slot is a view of whatever fills it. The generated client's view reaches the
//! hub mounted in the TV process; a local TV fills its own slot with that view, and `Authorized` asks its hook
//! with the mounted API's items. `TvByPath` reaches the slot by path with bytes (CLT-90).

use super::*;
use futures_lite::StreamExt;
use mounts_api::{LocalTv, TvByPath};
use wire_weaver::ValidIndicesOwned;
use wire_weaver::authorize::{Authorized, PayloadKind};
use wire_weaver::by_path::{ByPath, PathAnswer, PathOp};
use wire_weaver::call::{self, ErrorKind, ItemStream};
use wire_weaver::slot::{BuiltFor, MountBackend, MountCell, MountChanged, SlotView};
use wire_weaver::ww_api::mount::MountNameOwned;
use ww_keyed::KeyEvent;

use crate::tests::std_client::Client;

// --8<-- [start:slot_impl]
/// A TV whose hub slot is a cell the program fills; it has no extensions.
pub(super) struct LocalTvImpl {
    pub(super) hub: Arc<MountCell>,
}

impl LocalTv for LocalTvImpl {
    async fn hub(&self, _: &CallContext) -> Result<SlotView<'_>, call::Error> {
        Ok(SlotView::new(self.hub.clone()))
    }
    // --8<-- [end:slot_impl]

    async fn ext(&self, _: &CallContext, _: u32) -> Result<SlotView<'_>, call::Error> {
        Err(call::Error::unimplemented("no extensions"))
    }

    async fn ext_valid_indices(&self, _: &CallContext) -> Result<ValidIndicesOwned, call::Error> {
        Err(call::Error::unimplemented("no extensions"))
    }

    async fn ext_index_of(
        &self,
        _: &CallContext,
        _: MountNameOwned,
    ) -> Result<Option<u32>, call::Error> {
        Ok(None)
    }

    async fn ext_key(&self, _: &CallContext, _: u32) -> Result<MountNameOwned, call::Error> {
        Err(call::Error::unimplemented("no extensions"))
    }

    async fn ext_keys(
        &self,
        _: &CallContext,
    ) -> Result<ItemStream<KeyEvent<u32, MountNameOwned>>, call::Error> {
        Err(call::Error::unimplemented("no extensions"))
    }

    async fn mute(&self, _: &CallContext) -> Result<(), call::Error> {
        Ok(())
    }
}

pub(super) async fn client(tv: &TvProcess) -> Client {
    client_at(&tv.path).await
}

/// A client of the TV that serves at `path`.
pub(super) async fn client_at(path: &str) -> Client {
    Client::config(|c| {
        c.in_process_path(path.to_owned())
            .resolver(tests_common::resolver())
    })
    .connect()
    .await
    .expect("connect")
}

fn is_up(presence: &MountPresenceOwned) -> bool {
    matches!(presence, MountPresenceOwned::Up { .. })
}

/// The client's `hub(cx)` is a view of the hub the TV mounts: its presence, its model and requests by path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_clients_slot_view_reaches_the_mounted_hub() {
    let socket = socket_path("local-view");
    let hub = HubProcess::start(&socket);
    let tv = TvProcess::start("mounts/forwarder/local-view");
    tv.mount_hub(&socket);
    tv.hub_up(true).await;
    let client = client(&tv).await;
    let cx = CallContext::default();

    // --8<-- [start:slot_view]
    let view = LocalTv::hub(&client, &cx).await.expect("the slot's view");
    assert!(is_up(&view.presence(&cx).await.unwrap()));
    let api = view.api(&cx).await.unwrap().expect("the hub's model");
    assert!(api.root.items.iter().any(|item| item.ident == "add"));
    let sum = view.call(&cx, &[ADD], add_args(1, 2)).await.unwrap();
    assert_eq!(u32::from_ww_bytes(&sum).unwrap(), 3);
    // --8<-- [end:slot_view]
    let toggled = view.call(&cx, &[LAMP, TOGGLE], vec![]).await.unwrap();
    assert!(bool::from_ww_bytes(&toggled).unwrap());
    let on = view.read(&cx, &[LAMP, ON]).await.unwrap();
    assert!(bool::from_ww_bytes(&on).unwrap());
    let PathAnswer::Stream { opened, .. } = view.open(&cx, &[TICKS], vec![]).await.unwrap() else {
        panic!("the ticks stream opens");
    };
    assert!(opened.is_empty(), "a `stream!` has no result");
    let refused = view
        .read(&cx, &[LAMP, TOGGLE])
        .await
        .expect_err("a method isn't read");
    assert_ne!(refused.kind(), ErrorKind::Denied);

    hub.stop().await;
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}

/// A local TV fills its slot with the client's view; behind `Authorized`, the view asks the hook before each
/// request, with the mounted API's items and effects, as the TV's own front does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_authorized_local_slot_asks_the_hook() {
    let socket = socket_path("local-hook");
    let hub = HubProcess::start(&socket);
    let tv = TvProcess::start("mounts/forwarder/local-hook");
    tv.mount_hub(&socket);
    tv.hub_up(true).await;
    let client = client(&tv).await;
    let mounted = client.hub().unwrap().view().await.expect("the view");
    let mounted: Arc<dyn MountBackend> = Arc::new(mounted);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let policy = move |_: &CallContext, resource: &Resource<'_>| {
        let names: Vec<String> = resource
            .items
            .unwrap_or_default()
            .iter()
            .map(|step: &Step<'_>| step.ident.to_owned())
            .collect();
        let mount = resource
            .mount
            .map(|m| (m.api_path.to_vec(), m.api.is_some()));
        let payload = resource
            .payload
            .as_ref()
            .map(|p| (p.kind(), p.bytes().unwrap().into_owned()));
        record.lock().unwrap().push((names, mount, payload));
        if resource.effects().contains(ww_self::Effects::EDIT) {
            Err(Denied::new())
        } else {
            Ok(())
        }
    };
    let hook = from_fn(Box::new(policy)
        as Box<
            dyn Fn(&CallContext, &Resource<'_>) -> Result<(), Denied> + Send + Sync,
        >);
    // --8<-- [start:slot_fill]
    let cell = Arc::new(MountCell::new());
    let local = Authorized::new(LocalTvImpl { hub: cell.clone() }, hook);
    // --8<-- [end:slot_fill]
    let cx = CallContext::default();

    let view = LocalTv::hub(&local, &cx).await.expect("the slot's view");
    let mut changes = view.presence_changes(&cx).await.unwrap();
    let first = soon("the first presence", changes.next()).await;
    assert!(!is_up(&first.unwrap().unwrap()), "the cell starts empty");
    let empty = view.read(&cx, &[LAMP, ON]).await.unwrap_err();
    assert_eq!(empty.kind(), ErrorKind::Unavailable);
    // --8<-- [start:slot_mount]
    cell.mount(mounted.clone());
    // --8<-- [end:slot_mount]
    let up = soon("the hub's presence", changes.next()).await;
    assert!(is_up(&up.unwrap().unwrap()));
    // --8<-- [start:slot_named]
    let read = view.api_with_tag(&cx).await.unwrap();
    let read = read.expect("the hub's model");
    // `read.model` tells the paths, `hub_api` which API they are of
    let hub_api = read.tag.expect("the hub has a hash");
    let view = view.for_tag(hub_api);
    // --8<-- [end:slot_named]

    seen.lock().unwrap().clear();
    let denied = view.call(&cx, &[ADD], add_args(1, 2)).await.unwrap_err();
    assert_eq!(denied.kind(), ErrorKind::Denied);
    let on = view.read(&cx, &[LAMP, ON]).await.unwrap();
    assert!(!bool::from_ww_bytes(&on).unwrap());
    assert!(is_up(&view.presence(&cx).await.unwrap()));
    let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    let api = Some((HUB_API.to_vec(), true));
    // the hook sees a request's arguments as the server's hook does (SRV-93)
    let args = Some((PayloadKind::Args, add_args(1, 2)));
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            (names(&["hub", "api", "add"]), api.clone(), args.clone()),
            (names(&["hub", "api", "lamp", "on"]), api.clone(), None),
            (names(&["hub", "presence"]), None, None),
        ]
    );
    assert!(
        hub.hung.2.lock().unwrap().is_empty(),
        "the denied add never ran"
    );

    // by path: the slot's presence, then a request into the mounted API, the hook asked the same way
    seen.lock().unwrap().clear();
    let by_path = TvByPath::new(&local);
    let presence = [HUB, ww_self::mount::PRESENCE];
    let up = by_path.request(&cx, &presence, PathOp::Read).await.unwrap();
    let up = MountPresenceOwned::from_ww_bytes_owned(&up.into_bytes().unwrap()).unwrap();
    assert!(is_up(&up));
    let lamp_on = [HUB_API.as_slice(), &[LAMP, ON]].concat();
    // --8<-- [start:in_mount]
    let read = PathOp::Read.in_mount(hub_api);
    let on = by_path.request(&cx, &lamp_on, read).await.unwrap();
    // --8<-- [end:in_mount]
    assert!(!bool::from_ww_bytes(&on.into_bytes().unwrap()).unwrap());
    let add = [HUB_API.as_slice(), &[ADD]].concat();
    let call = PathOp::Call(add_args(1, 2)).in_mount(hub_api);
    let denied = by_path.request(&cx, &add, call).await;
    assert_eq!(denied.err().map(|e| e.kind()), Some(ErrorKind::Denied));
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            (names(&["hub", "presence"]), None, None),
            (names(&["hub", "api", "lamp", "on"]), api.clone(), None),
            (names(&["hub", "api", "add"]), api, args),
        ]
    );

    cell.unmount();
    let gone = soon("the empty slot", changes.next()).await;
    assert!(!is_up(&gone.unwrap().unwrap()));
    hub.stop().await;
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}

/// A slot's view and what fills the slot refuse a request built for another API (SRV-129): the TV's own connection
/// replaces the hub in a cell, and the hub's paths reach neither.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_for_the_api_before_is_refused() {
    let socket = socket_path("local-changed");
    let hub = HubProcess::start(&socket);
    let tv = TvProcess::start("mounts/forwarder/local-changed");
    tv.mount_hub(&socket);
    tv.hub_up(true).await;
    let client = client(&tv).await;
    let mounted = client.hub().unwrap().view().await.expect("the view");
    let mounted: Arc<dyn MountBackend> = Arc::new(mounted);
    let connection: Arc<dyn MountBackend> = Arc::new(client.cmd.clone());
    let hub_api = mounted.api_tag().expect("the hub's tag");
    let tv_api = connection.api_tag().expect("the TV's tag");
    assert_ne!(hub_api, tv_api);
    let cx = CallContext::default();

    let cell = Arc::new(MountCell::new());
    cell.mount(mounted.clone());
    let view = SlotView::new(cell.clone());
    assert!(view.api(&cx).await.unwrap().is_some());
    let on = view.read(&cx, &[LAMP, ON]).await.unwrap();
    assert!(!bool::from_ww_bytes(&on).unwrap());

    cell.mount(connection.clone());
    let changed = |error: &call::Error| MountChanged::of(error).cloned();
    let late = view.call(&cx, &[ADD], add_args(1, 2)).await.unwrap_err();
    assert_eq!(late.kind(), ErrorKind::Unavailable);
    let now = MountChanged::new(Some(hub_api), Some(tv_api));
    assert_eq!(changed(&late), Some(now));

    // the TV's API is read: its paths work
    assert!(view.api(&cx).await.unwrap().is_some());
    let presence = view.read(&cx, &[HUB, PRESENCE]).await.unwrap();
    assert!(is_up(
        &MountPresenceOwned::from_ww_bytes_owned(&presence).unwrap()
    ));

    // the view of the device's slot compares too
    let add = || PathOp::Call(add_args(1, 2));
    let other = mounted
        .request_for(&cx, BuiltFor::Api(tv_api), &[ADD], add())
        .await;
    let now = MountChanged::new(Some(tv_api), Some(hub_api));
    assert_eq!(changed(&other.unwrap_err()), Some(now));
    assert!(
        hub.hung.2.lock().unwrap().is_empty(),
        "no refused add reached the hub"
    );
    let sum = mounted
        .request_for(&cx, BuiltFor::Api(hub_api), &[ADD], add())
        .await;
    let sum = sum.unwrap().into_bytes().unwrap();
    assert_eq!(u32::from_ww_bytes(&sum).unwrap(), 3);

    hub.stop().await;
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}
