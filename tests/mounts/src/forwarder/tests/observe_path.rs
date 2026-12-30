//! Observing the mounted hub's properties by path (CLT-111): through views of the TV's slot, and through a local TV
//! whose slot is filled with such a view.

use super::local_trait::{LocalTvImpl, client};
use super::*;
use futures_lite::StreamExt;
use mounts_api::{LocalTv, TvByPath};
use wire_weaver::authorize::{Access, Authorized};
use wire_weaver::by_path::{ByPath, PathOp, observable};
use wire_weaver::call::{self, ErrorKind, ItemStream};
use wire_weaver::observe::{ObserveEnd, ObserveMode as ByPathMode, ObserveProperty, Observed};
use wire_weaver::slot::{MountBackend, MountCell, MountChanged};
use wire_weaver::ww_api::mount::{ApiTag, MountPresenceOwned};
use wire_weaver_client::ConnectionState;

fn lamp_on() -> Vec<ObserveProperty> {
    vec![ObserveProperty {
        index: ON,
        mode: ByPathMode::OnChange {
            min: Micros::new(0),
        },
    }]
}

async fn observe(slot: &dyn ByPath, path: &[u32]) -> Result<ItemStream<Observed>, call::Error> {
    observe_as(slot, path, PathOp::Observe(lamp_on())).await
}

/// `op`, an observe of the lamp with the APIs of the slots on the way.
async fn observe_as(
    slot: &dyn ByPath,
    path: &[u32],
    op: PathOp,
) -> Result<ItemStream<Observed>, call::Error> {
    let cx = CallContext::default();
    let answer = slot.request(&cx, path, op).await?;
    let observation = answer.into_observation()?;
    assert_eq!(observation.granted.len(), 1, "{observation:?}");
    assert_eq!(observation.granted[0].index, ON);
    Ok(observation.updates)
}

/// Waits until the lamp's `on` is `value`: a value may come again when another observer joins.
async fn lamp_is(updates: &mut ItemStream<Observed>, value: bool) {
    soon("the lamp's value", async {
        loop {
            match updates.next().await {
                Some(Ok(Observed::Value {
                    index: ON,
                    value: got,
                    ..
                })) => {
                    if bool::from_ww_bytes(&got).unwrap() == value {
                        return;
                    }
                }
                other => panic!("{other:?}"),
            }
        }
    })
    .await;
}

async fn ends(updates: &mut ItemStream<Observed>) {
    soon("the end", async {
        loop {
            match updates.next().await {
                Some(Ok(Observed::Value { .. })) => {}
                Some(Ok(Observed::Ended(ObserveEnd::LevelGone))) => break,
                other => panic!("{other:?}"),
            }
        }
        assert!(updates.next().await.is_none(), "the end is the last item");
    })
    .await;
}

async fn toggle(slot: &dyn ByPath) {
    let cx = CallContext::default();
    slot.request(&cx, &[LAMP, TOGGLE], PathOp::Call(vec![]))
        .await
        .expect("toggled");
}

/// Two views of one slot observe the same level: each gets every change, also after the other stopped. The hub
/// leaving ends the observation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn views_of_a_slot_share_a_level() {
    let socket = socket_path("observe-views");
    let hub = HubProcess::start(&socket);
    let tv = TvProcess::start("mounts/forwarder/observe-views");
    tv.mount_hub(&socket);
    tv.hub_up(true).await;
    let client = client(&tv).await;
    let first = client.hub().unwrap().view().await.expect("a view");
    let second = client.hub().unwrap().view().await.expect("another view");
    let api = first.api().expect("the hub's model");
    let found = observable(&api, &[LAMP]).expect("the lamp's level");
    assert_eq!(found.iter().map(|p| p.index).collect::<Vec<_>>(), [ON]);

    let mut one = observe(&first, &[LAMP]).await.expect("observed");
    lamp_is(&mut one, false).await;
    let mut two = observe(&second, &[LAMP]).await.expect("observed");
    lamp_is(&mut two, false).await;
    toggle(&first).await;
    lamp_is(&mut one, true).await;
    lamp_is(&mut two, true).await;
    drop(two);
    drop(second);
    toggle(&first).await;
    lamp_is(&mut one, false).await;

    hub.stop().await;
    ends(&mut one).await;
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}

type Asked = Arc<Mutex<Vec<(Access, Vec<String>)>>>;

/// A hook that notes what it is asked and, once `refuse` is set, denies every read.
fn hook(asked: Asked, refuse: Arc<Mutex<bool>>) -> Hook {
    from_fn(Box::new(move |_: &CallContext, resource: &Resource<'_>| {
        let steps = resource.items.unwrap_or_default().iter();
        let names = steps.map(|step: &Step<'_>| step.ident.to_owned()).collect();
        asked.lock().unwrap().push((resource.access, names));
        if resource.access == Access::Read && *refuse.lock().unwrap() {
            Verdict::Deny(Denied::new())
        } else {
            Verdict::Allow
        }
    }))
}

fn asks_of_an_observe() -> Vec<(Access, Vec<String>)> {
    let names = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    vec![
        (Access::Observe, names(&["hub", "api", "lamp"])),
        (Access::Read, names(&["hub", "api", "lamp", "on"])),
    ]
}

/// A local TV forwards to the client's view: the lamp is observed at the slot's path in the TV, the hook is asked
/// for the level and the property's read, and a refused read refuses the observation. Emptying the slot ends it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_forwarding_slot_observes_by_path() {
    let socket = socket_path("observe-slot");
    let hub = HubProcess::start(&socket);
    let tv = TvProcess::start("mounts/forwarder/observe-slot");
    tv.mount_hub(&socket);
    tv.hub_up(true).await;
    let client = client(&tv).await;
    let mounted = client.hub().unwrap().view().await.expect("the view");
    let mounted: Arc<dyn MountBackend> = Arc::new(mounted);
    let cell = Arc::new(MountCell::new());
    cell.mount(mounted.clone());
    let asked = Asked::default();
    let refuse = Arc::new(Mutex::new(false));
    let local = Authorized::new(
        LocalTvImpl { hub: cell.clone() },
        hook(asked.clone(), refuse.clone()),
    );
    let by_path = TvByPath::new(&local);
    let lamp = [HUB_API.as_slice(), &[LAMP]].concat();

    let hub_api = mounted.api_tag().expect("the hub's tag");
    let of_lamp = || PathOp::Observe(lamp_on()).in_mount(hub_api);

    let mut updates = observe_as(&by_path, &lamp, of_lamp())
        .await
        .expect("observed");
    assert_eq!(*asked.lock().unwrap(), asks_of_an_observe());
    lamp_is(&mut updates, false).await;
    toggle(&*mounted).await;
    lamp_is(&mut updates, true).await;

    *refuse.lock().unwrap() = true;
    asked.lock().unwrap().clear();
    let denied = observe_as(&by_path, &lamp, of_lamp()).await;
    let denied = denied.err().expect("refused");
    assert_eq!(denied.kind(), ErrorKind::Denied);
    assert_eq!(*asked.lock().unwrap(), asks_of_an_observe());
    let cx = CallContext::default();
    let view = LocalTv::hub(&local, &cx).await.expect("the slot's view");
    let view = view.for_tag(hub_api);
    let denied = view.observe(&cx, &[LAMP], lamp_on()).await.unwrap_err();
    assert_eq!(denied.kind(), ErrorKind::Denied);

    hub.stop().await;
    ends(&mut updates).await;
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}

/// The slot of a local TV holds a connection to the TV process, whose own slot holds the hub: a path through both names
/// the API of each. The connection opens a view of the process's slot for the inner one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_into_a_slot_of_a_device_names_both_apis() {
    let socket = socket_path("observe-nested");
    let hub = HubProcess::start(&socket);
    let tv = TvProcess::start("mounts/forwarder/observe-nested");
    tv.mount_hub(&socket);
    tv.hub_up(true).await;
    let client = client(&tv).await;
    let mounted = client.hub().unwrap().view().await.expect("the view");
    let connection: Arc<dyn MountBackend> = Arc::new(client.cmd.clone());
    let hub_api = mounted.api_tag().expect("the hub's tag");
    let tv_api = connection.api_tag().expect("the TV's tag");
    let cell = Arc::new(MountCell::new());
    cell.mount(connection);
    let by_path = TvByPath::new(LocalTvImpl { hub: cell });
    let cx = CallContext::default();
    let at = |rest: &[u32]| [HUB_API.as_slice(), &HUB_API, rest].concat();
    let named = |op: PathOp| op.in_mount(hub_api).in_mount(tv_api);

    let of_lamp = named(PathOp::Observe(lamp_on()));
    let mut updates = observe_as(&by_path, &at(&[LAMP]), of_lamp)
        .await
        .expect("observed");
    lamp_is(&mut updates, false).await;
    let toggle = at(&[LAMP, TOGGLE]);
    let call = || PathOp::Call(vec![]);
    by_path
        .request(&cx, &toggle, named(call()))
        .await
        .expect("toggled");
    lamp_is(&mut updates, true).await;

    // the inner slot has the hub, not the API named: the lamp stays on
    let wrong = call().in_mount(tv_api).in_mount(tv_api);
    let refused = by_path.request(&cx, &toggle, wrong).await.unwrap_err();
    let changed = MountChanged::new(Some(tv_api), Some(hub_api));
    assert_eq!(MountChanged::of(&refused), Some(&changed));
    let on = named(PathOp::Read);
    let on = by_path.request(&cx, &at(&[LAMP, ON]), on).await.unwrap();
    assert!(bool::from_ww_bytes(&on.into_bytes().unwrap()).unwrap());
    // a layer for a slot at an item of the TV itself
    let mute = [HUB_API.as_slice(), &[MUTE]].concat();
    let none = by_path.request(&cx, &mute, named(call())).await;
    assert_eq!(none.unwrap_err().kind(), ErrorKind::Unimplemented);

    hub.stop().await;
    ends(&mut updates).await;
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}

/// Polling an item in a device's slot by path: the client learns what is mounted once, not at each request. The kept view
/// doesn't keep the connection open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn polling_through_a_slot_of_a_device_learns_it_once() {
    let socket = socket_path("poll-nested");
    let hub = HubProcess::start(&socket);
    let asked = Asked::default();
    let guard = hook(asked.clone(), Arc::default());
    let tv = TvProcess::start_with("mounts/forwarder/poll-nested", Peer::Local, Some(guard));
    tv.mount_hub(&socket);
    tv.hub_up(true).await;
    let client = client(&tv).await;
    let hub_api = ApiTag::of(&hub::api_impl::api_hash()).expect("the hub's hash");
    let connection = client.cmd.clone();
    let mut state = connection.connection_state().expect("it is kept up");
    drop(client);

    let cx = CallContext::default();
    let on = [HUB_API.as_slice(), &[LAMP, ON]].concat();
    let poll = async || {
        let read = PathOp::Read.in_mount(hub_api);
        let value = connection.request(&cx, &on, read).await.expect("read");
        assert!(!bool::from_ww_bytes(&value.into_bytes().unwrap()).unwrap());
    };
    for _ in 0..6 {
        poll().await;
    }
    // each view of the slot starts with observing its presence
    let of_slot = (Access::Observe, vec!["hub".to_owned()]);
    let views = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|a| **a == of_slot)
        .count();
    assert_eq!(views, 1);

    drop(connection);
    soon("the disconnect", async {
        while matches!(
            *state.borrow_and_update(),
            ConnectionState::Connected { .. }
        ) {
            if state.changed().await.is_err() {
                break;
            }
        }
    })
    .await;
    hub.stop().await;
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}

/// The TV's own hook guards what a client observes in the mounted hub: a refused read refuses observing it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_servers_hook_refuses_observing_through_a_mount() {
    let socket = socket_path("observe-hook");
    let hub = HubProcess::start(&socket);
    let asked = Asked::default();
    let refuse = Arc::new(Mutex::new(false));
    let guard = hook(asked.clone(), refuse.clone());
    let tv = TvProcess::start_with("mounts/forwarder/observe-hook", Peer::Local, Some(guard));
    tv.mount_hub(&socket);
    tv.hub_up(true).await;
    let client = client(&tv).await;
    let view = client.hub().unwrap().view().await.expect("the view");
    assert!(matches!(view.presence(), MountPresenceOwned::Up { .. }));

    asked.lock().unwrap().clear();
    *refuse.lock().unwrap() = true;
    let denied = observe(&view, &[LAMP]).await.err().expect("refused");
    assert_eq!(denied.kind(), ErrorKind::Denied);
    // the refused observer's drop then clears the level on the device: an observe of nothing, asked at the level only
    let asks = asked.lock().unwrap().clone();
    let (refused, cleared) = asks.split_at(2);
    assert_eq!(refused, asks_of_an_observe());
    assert!(cleared.iter().all(|ask| *ask == asks_of_an_observe()[0]));

    *refuse.lock().unwrap() = false;
    let mut updates = observe(&view, &[LAMP]).await.expect("observed");
    lamp_is(&mut updates, false).await;
    hub.stop().await;
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}
