//! A request through two slots (SRV-130): the hub is mounted in a TV that is mounted itself. The hook in front gets the
//! items, effects and payload model of the hub's API and is told each slot on the way, over a forwarder and in process.

use super::local_trait::{LocalTvImpl, client_at};
use super::*;
use mounts_api::{LocalTv, TvByPath};
use tokio::sync::Notify;
use wire_weaver::authorize::{Authorized, Pending};
use wire_weaver::by_path::{ByPath, PathAnswer, PathOp};
use wire_weaver::call::{self, BoxFuture, ItemStream};
use wire_weaver::slot::{MountBackend, MountCell, MountChanged};
use wire_weaver::ww_api::mount::LoadCount;
use wire_weaver::ww_version::{ApiHash, ApiHashPairOwned, VersionOwned};

/// The path of `rest` in the API of the inner slot.
fn inner(rest: &[u32]) -> Vec<u32> {
    [HUB_API.as_slice(), HUB_API.as_slice(), rest].concat()
}

fn tv_tag() -> ApiTag {
    ApiTag::of(&tv::api_impl::api_hash()).expect("a generated hash")
}

/// `kind` for the hub's API in the inner slot, in the TV's in the outer one.
fn in_both(kind: RequestKindOwned) -> RequestKindOwned {
    kind.in_mount(hub_tag()).in_mount(tv_tag())
}

/// A slot as the hook is told of it.
#[derive(Clone, Debug, PartialEq)]
struct Slot {
    path: Vec<u32>,
    around: Vec<u32>,
    root: Option<String>,
    tag: Option<ApiTag>,
    counts: bool,
}

/// What the hook is asked.
#[derive(Clone, Debug, PartialEq)]
struct Asked {
    names: Option<Vec<String>>,
    edits: bool,
    slots: Vec<Slot>,
    args: Option<String>,
}

#[derive(Clone, Default)]
struct Seen {
    asked: Arc<Mutex<Vec<Asked>>>,
    loads: Arc<Mutex<Vec<Option<LoadCount>>>>,
}

impl Seen {
    fn note(&self, resource: &Resource<'_>) {
        let slots = resource.mounts.iter().map(|m| Slot {
            path: m.api_path.to_vec(),
            around: m.path_around.to_vec(),
            root: m.api.map(|api| api.root.trait_name.clone()),
            tag: m.tag,
            counts: m.load.is_some(),
        });
        let innermost = resource.mount.map(|m| m.api_path.to_vec());
        assert_eq!(
            innermost,
            resource.mounts.last().map(|m| m.api_path.to_vec()),
            "`mount` is the innermost one"
        );
        if let Some(last) = resource.mounts.last() {
            self.loads.lock().unwrap().push(last.load);
        }
        self.asked.lock().unwrap().push(Asked {
            names: resource
                .items
                .map(|items| items.iter().map(|step| step.ident.to_owned()).collect()),
            edits: resource.effects().contains(ww_self::Effects::EDIT),
            slots: slots.collect(),
            args: resource.payload_text(1024).unwrap().map(|t| t.text),
        });
    }

    fn take(&self) -> Vec<Asked> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }

    /// Notes what is asked, denies what isn't known and what edits.
    fn hook(&self) -> Hook {
        let seen = self.clone();
        hook(move |resource| {
            seen.note(resource);
            if resource.items.is_none() {
                Verdict::Deny(Denied::because("unknown"))
            } else if resource.effects().contains(ww_self::Effects::EDIT) {
                Verdict::Deny(Denied::because("edits need the owner"))
            } else {
                Verdict::Allow
            }
        })
    }
}

fn hook(check: impl Fn(&Resource<'_>) -> Verdict + Send + Sync + 'static) -> Hook {
    from_fn(Box::new(move |_: &CallContext, r: &Resource<'_>| check(r)))
}

/// The slots of a request into the hub; whether each counts its loads.
fn slots(counts: [bool; 2]) -> Vec<Slot> {
    vec![
        Slot {
            path: HUB_API.to_vec(),
            around: HUB_API.to_vec(),
            root: Some("Tv".into()),
            tag: Some(tv_tag()),
            counts: counts[0],
        },
        Slot {
            path: inner(&[]),
            around: HUB_API.to_vec(),
            root: Some("Hub".into()),
            tag: Some(hub_tag()),
            counts: counts[1],
        },
    ]
}

fn asked(counts: [bool; 2], names: &[&str], edits: bool, args: Option<&str>) -> Asked {
    let on_the_way = ["hub", "api", "hub", "api"];
    Asked {
        names: Some(
            on_the_way
                .iter()
                .chain(names)
                .map(|n| n.to_string())
                .collect(),
        ),
        edits,
        slots: slots(counts),
        args: args.map(str::to_owned),
    }
}

/// The front, the TV mounted in it and the hub mounted in that one.
struct Chain {
    front: TvProcess,
    middle: TvProcess,
    hub: HubProcess,
    hub_socket: PathBuf,
}

impl Chain {
    async fn start(name: &str, hook: Hook) -> Self {
        let hub_socket = socket_path(&format!("inner-{name}"));
        let hub = HubProcess::start(&hub_socket);
        let middle_socket = hub_socket.with_file_name("tv.sock");
        let middle = TvProcess::start_backend(&middle_socket);
        middle.mount_hub(&hub_socket);
        middle.hub_up(true).await;
        let path = format!("mounts/forwarder/inner-{name}");
        let front = TvProcess::start_with(&path, phone(), Some(hook));
        front.mount_hub(&middle_socket);
        front.hub_up(true).await;
        Chain {
            front,
            middle,
            hub,
            hub_socket,
        }
    }

    async fn stop(self) {
        self.hub.stop().await;
        std::fs::remove_dir_all(self.hub_socket.parent().unwrap()).unwrap();
    }
}

async fn send(cmd: &Commander, rest: &[u32], kind: RequestKindOwned) -> Result<Vec<u8>, Error> {
    raw(cmd, absolute(&inner(rest)), kind).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_fronts_hook_sees_through_two_slots() {
    let seen = Seen::default();
    let chain = Chain::start("effects", seen.hook()).await;
    let client = chain.front.client().await;
    let cmd = client.cmd();
    seen.take();

    let add = in_both(call(add_args(1, 2)));
    let denied = send(cmd, &[ADD], add).await.expect_err("edits are refused");
    assert_eq!(denied.deny_reason(), Some("edits need the owner"));
    let on = send(cmd, &[LAMP, ON], in_both(RequestKindOwned::Read)).await;
    assert!(!bool::from_ww_bytes(&on.expect("a read goes through")).unwrap());
    let entry = ObserveEntry {
        index: ResourceIndex::new(UNib32(ON)),
        mode: ObserveMode::OnChange {
            min: Micros::new(UNib32(0)),
        },
    };
    let observe = RequestKindOwned::Observe {
        cfg: Box::new(ObserveRequestOwned {
            entries: vec![entry],
            patch: false,
            budget: None,
        }),
    };
    send(cmd, &[LAMP], in_both(observe))
        .await
        .expect("observed");
    let counts = [true, true];
    assert_eq!(
        seen.take(),
        [
            asked(counts, &["add"], true, Some(r#"{"a":1,"b":2}"#)),
            asked(counts, &["lamp", "on"], false, None),
            asked(counts, &["lamp"], false, None),
            asked(counts, &["lamp", "on"], false, None),
        ]
    );
    assert!(chain.hub.hung.2.lock().unwrap().is_empty(), "no add ran");

    // a request that doesn't say which API it was built for, or names another one: the hook isn't asked
    for kind in [
        RequestKindOwned::Read.in_mount(tv_tag()),
        RequestKindOwned::Read.in_mount(tv_tag()).in_mount(tv_tag()),
    ] {
        let changed = send(cmd, &[LAMP, ON], kind).await;
        assert_refused(changed, ErrorKindOwned::MountChanged);
    }
    assert_eq!(seen.take(), []);
    chain.stop().await;
}

/// An inner slot with nothing in it: the hook is asked, and sees that nothing is known.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_inner_api_stays_unknown() {
    let seen = Seen::default();
    let chain = Chain::start("unknown", seen.hook()).await;
    chain.middle.mounts.unmount(&hub_api_path());
    chain.middle.hub_up(false).await;
    let client = chain.front.client().await;
    seen.take();
    let on = send(client.cmd(), &[LAMP, ON], in_both(RequestKindOwned::Read)).await;
    let denied = on.expect_err("nothing is known of it");
    assert_eq!(denied.deny_reason(), Some("unknown"));
    let [tv, mut hub] = slots([true, false]).try_into().unwrap();
    (hub.root, hub.tag) = (None, None);
    assert_eq!(
        seen.take(),
        [Asked {
            names: None,
            edits: false,
            slots: vec![tv, hub],
            args: None
        }]
    );

    // the hub comes back: the same request is known again, as another load of the slot
    let before = seen.loads.lock().unwrap().len();
    chain.middle.mount_hub(&chain.hub_socket);
    chain.middle.hub_up(true).await;
    let on = send(client.cmd(), &[LAMP, ON], in_both(RequestKindOwned::Read)).await;
    on.expect("a read goes through");
    let loads = seen.loads.lock().unwrap().split_off(before);
    let MountPresenceOwned::Up { load, .. } = chain.middle.mounts.backend_presence(&hub_api_path())
    else {
        panic!("the hub is up");
    };
    assert_eq!(loads, [load]);
    chain.stop().await;
}

/// The inner module is replaced while the hook decides: what it allowed doesn't run in the next one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_inner_module_replaced_while_the_hook_decides_serves_nothing() {
    let (is_asked, decide) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let (ask, decided) = (is_asked.clone(), decide.clone());
    let hook = hook(move |resource| {
        if resource.mounts.len() < 2 {
            return Verdict::Allow;
        }
        ask.notify_one();
        let decided = decided.clone();
        Verdict::Pending(Pending::new(async move {
            decided.notified().await;
            Verdict::Allow
        }))
    });
    let chain = Chain::start("replaced", hook).await;
    let client = chain.front.client().await;
    let cmd = client.cmd();
    let add = send(cmd, &[ADD], in_both(call(add_args(1, 2))));
    let other = ApiHash {
        hash: RefVec::new_bytes(&[7; 8]),
    };
    let other_socket = chain.hub_socket.with_file_name("other.sock");
    let next = HubProcess::start_as(
        &other_socket,
        ApiHashPair {
            no_docs: other,
            with_docs: other,
        },
    );
    let replace = async {
        soon("the hook is asked", is_asked.notified()).await;
        chain.middle.mounts.unmount(&hub_api_path());
        chain.middle.hub_up(false).await;
        chain.middle.mount_hub(&other_socket);
        chain.middle.hub_up(true).await;
        decide.notify_one();
    };
    let (answer, ()) = tokio::join!(add, replace);
    assert_refused(answer, ErrorKindOwned::MountChanged);
    for hub in [&chain.hub, &next] {
        assert!(hub.hung.2.lock().unwrap().is_empty(), "no add ran");
    }
    next.stop().await;
    chain.stop().await;
}

/// A TV as what fills a slot. It counts no loads.
struct Module(TvByPath<LocalTvImpl>);

impl ByPath for Module {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        self.0.api()
    }

    fn request<'a>(
        &'a self,
        cx: &'a CallContext,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, call::Error>> {
        self.0.request(cx, path, op)
    }
}

impl MountBackend for Module {
    fn presence(&self) -> MountPresenceOwned {
        let mut buf = [0; 128];
        let hash = tv::api_impl::api_hash();
        let hash = hash.to_ww_bytes(&mut buf).expect("a hash serializes");
        MountPresenceOwned::Up {
            api: FullVersionOwned::new("mounts_api".into(), VersionOwned::new(0, 1, 0)),
            hash: ApiHashPairOwned::from_ww_bytes_owned(hash).expect("the same hash"),
            wire: None,
            load: None,
        }
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        Box::pin(futures_lite::stream::once(Ok(self.presence())))
    }
}

/// The same in one process, the hub reached by a client at the inner end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_hook_sees_through_two_slots() {
    let socket = socket_path("inner-local");
    let hub = HubProcess::start(&socket);
    let tv = TvProcess::start("mounts/forwarder/inner-local");
    tv.mount_hub(&socket);
    tv.hub_up(true).await;
    let client = client_at(&tv.path).await;
    let view = client.hub().unwrap().view().await.expect("the view");

    let inner_cell = Arc::new(MountCell::new());
    inner_cell.mount(Arc::new(view));
    let of_tv = client.cmd.api().expect("the TV's model");
    let in_module = LocalTvImpl {
        hub: inner_cell.clone(),
    };
    let module = Module(TvByPath::new(in_module).with_api(of_tv));
    let cell = Arc::new(MountCell::new());
    cell.mount(Arc::new(module));
    let seen = Seen::default();
    let local = Authorized::new(LocalTvImpl { hub: cell }, seen.hook());
    let by_path = TvByPath::new(&local);
    let cx = CallContext::default();
    let both = |op: PathOp| op.in_mount(hub_tag()).in_mount(tv_tag());

    let add = both(PathOp::Call(add_args(1, 2)));
    let denied = by_path.request(&cx, &inner(&[ADD]), add).await;
    assert_eq!(
        denied.err().map(|e| e.kind()),
        Some(call::ErrorKind::Denied)
    );
    let lamp_on = inner(&[LAMP, ON]);
    let on = by_path.request(&cx, &lamp_on, both(PathOp::Read)).await;
    let on = on.expect("a read goes through").into_bytes().unwrap();
    assert!(!bool::from_ww_bytes(&on).unwrap());
    // a cell counts the loads of its module
    let counts = [true, true];
    assert_eq!(
        seen.take(),
        [
            asked(counts, &["add"], true, Some(r#"{"a":1,"b":2}"#)),
            asked(counts, &["lamp", "on"], false, None),
        ]
    );

    // with nothing in the inner slot the hook is asked and nothing is known, with another API there it isn't asked
    inner_cell.unmount();
    let gone = by_path.request(&cx, &lamp_on, both(PathOp::Read)).await;
    assert_eq!(gone.err().map(|e| e.kind()), Some(call::ErrorKind::Denied));
    let unknown = seen.take();
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown[0].names, None);
    let roots: Vec<_> = unknown[0].slots.iter().map(|s| s.root.as_deref()).collect();
    assert_eq!(roots, [Some("Tv"), None]);
    inner_cell.mount(Arc::new(client.cmd.clone()));
    let changed = by_path.request(&cx, &lamp_on, both(PathOp::Read)).await;
    let changed = changed.expect_err("the inner slot has the TV's API");
    assert_eq!(
        MountChanged::of(&changed),
        Some(&MountChanged::new(Some(hub_tag()), Some(tv_tag())))
    );
    assert_eq!(seen.take(), []);
    assert!(hub.hung.2.lock().unwrap().is_empty(), "no add ran");

    // the slot's own trait gives the same view
    assert!(LocalTv::hub(&local, &cx).await.is_ok());
    hub.stop().await;
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}
