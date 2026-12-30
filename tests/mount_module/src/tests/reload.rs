//! A request built for a module that is gone never reaches the one in its place (SRV-129).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::either_any_vec::EitherAnyVec;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::ww_api::mount::{LoadCount, MountPresence};
use wire_weaver::ww_version::{ApiHash, ApiHashPair};
use ww_client_server::mount::ApiTag;
use ww_client_server::observe::ObserveRequestOwned;
use ww_client_server::{
    ErrorKindOwned, ErrorOwned, EventKindOwned, EventOwned, MultiArgsOwned, MultiIndexOwned,
    PathKindOwned, RequestKindOwned, RequestOwned, StreamSideband,
};
use ww_device::mount::Module;
use ww_registry::{Cell, Instant, Registry, Storage};
use ww_si::Bytes;

use super::{ADD, API, HUB, PRESENCE, add_args, connect, hub_module, kind_of, path, raw};
use crate::modules::{Counted, Loaded, TvModule};
use crate::tv::{Control, Tv, start};

/// The id of the one property of a [supply].
pub(super) const LEVEL: u32 = 0;

/// An API of one property, `name` at id 0, and the count of the requests that reach it.
pub(super) fn supply(name: &'static str, value: &'static Cell<u16>) -> (Loaded, Arc<AtomicU32>) {
    let storage: &'static mut Storage<4, 2048> = Box::leak(Box::new(Storage::new()));
    let mut app = Registry::new(storage, "supply");
    app.property(name, value);
    let app = app.freeze_module(|| Instant::from_micros(0));
    assert_eq!(app.api().error(), None);
    counted(Loaded::Registry(Box::new(app)))
}

pub(super) fn counted(module: Loaded) -> (Loaded, Arc<AtomicU32>) {
    let requests = Arc::new(AtomicU32::new(0));
    let module = Counted {
        module,
        requests: requests.clone(),
        value_len: None,
    };
    (Loaded::Counted(Box::new(module)), requests)
}

pub(super) fn cell(value: u16) -> &'static Cell<u16> {
    Box::leak(Box::new(Cell::new(value)))
}

pub(super) fn write(value: u16) -> RequestKindOwned {
    RequestKindOwned::Write {
        data: TailBytesOwned(value.to_ww_bytes_owned().unwrap()),
    }
}

/// The tag of the API `module` serves.
pub(super) fn tag_of(module: &Loaded) -> ApiTag {
    let hash = ww_self::hash::api_hash(module.model());
    let hash = ApiHashPair {
        no_docs: ApiHash {
            hash: RefVec::Slice { slice: &hash },
        },
        with_docs: ApiHash::new(&[]),
    };
    ApiTag::of(&hash).expect("a hash of 8 bytes")
}

/// Hands `module` to the TV and waits until it is in the slot.
pub(super) async fn load(control: &Mutex<Control>, module: Loaded) {
    control.lock().unwrap().next = Some(Some(module));
    while control.lock().unwrap().next.is_some() {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

/// A TV without a link: a request goes to its dispatcher at once.
struct Direct {
    tv: Tv,
    /// The last request sent something besides its reply.
    has_events: bool,
}

/// What came back for a request.
pub(super) type Answer = Option<Result<EventKindOwned, ErrorKindOwned>>;

impl Direct {
    fn new() -> Self {
        Direct {
            tv: crate::tv::tv(Arc::default()),
            has_events: false,
        }
    }

    fn load(&mut self, module: Loaded) {
        assert!(self.tv.hub.load(module).is_ok(), "the module loads");
    }

    fn loads(&self) -> u8 {
        match self.tv.hub.presence() {
            MountPresence::Up {
                load: Some(load), ..
            } => load.0,
            other => panic!("counted: {other:?}"),
        }
    }

    fn stale(&self) -> u32 {
        self.tv.hub.counters().stale
    }

    async fn ask(&mut self, seq: u32, ids: &[u32], kind: RequestKindOwned) -> Answer {
        let mut request = RequestOwned {
            seq: UVlq32Backfill(0),
            priority: Priority::NORMAL.to_wire(),
            context: None,
            path_kind: PathKindOwned::Absolute { path: path(ids) },
            kind,
        }
        .to_ww_bytes_owned()
        .unwrap();
        ww_client_server::Request::set_seq(&mut request, seq).unwrap();
        let mut events = [0u8; 256];
        let buffer = wire_weaver::EventBuffer::<wire_weaver::NoopRawMutex>::in_band(&mut events);
        let mut scratch = [0u8; 256];
        let reply = self
            .tv
            .process_request_bytes(&request, &mut scratch, &mut buffer.queue(), ())
            .await
            .expect("answered");
        self.has_events = false;
        if reply.is_empty() {
            self.has_events = !buffer.is_empty();
            return None;
        }
        let event = EventOwned::from_ww_bytes_owned(reply).unwrap();
        assert_eq!(event.seq.0, seq);
        Some(event.result.map_err(|error| error.kind))
    }

    async fn api(&mut self, below: &[u32], kind: RequestKindOwned) -> Answer {
        self.ask(1, &[&[HUB, API], below].concat(), kind).await
    }
}

pub(super) fn is_changed(answer: &Answer) -> bool {
    matches!(answer, Some(Err(ErrorKindOwned::MountChanged)))
}

pub(super) fn is_written(answer: &Answer) -> bool {
    matches!(answer, Some(Ok(EventKindOwned::Written)))
}

fn is_not_supported(answer: &Answer) -> bool {
    matches!(answer, Some(Err(ErrorKindOwned::OperationNotSupported)))
}

fn now(kind: RequestKindOwned) -> RequestKindOwned {
    RequestKindOwned::At {
        t: ww_client_server::timed::AT_ONCE,
        kind: Box::new(kind),
    }
}

/// `limit` and `power` are both a `u16` at id 0: a write built for the one, arriving after the reload, must not set
/// the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_for_the_old_module_never_sets_the_new_one() {
    let (limit, power) = (cell(1), cell(2));
    let control = Arc::new(Mutex::new(Control::default()));
    let device = start("mount_module/old_write", control.clone());
    let tv = connect(&device).await;
    let (old, _) = supply("limit", limit);
    let old_api = tag_of(&old);
    load(&control, old).await;

    let (module, requests) = supply("power", power);
    load(&control, module).await;
    // as a client sends it, and as one from before the tags did
    for held_back in [write(500).in_mount(old_api), write(500)] {
        let answer = raw(&tv.cmd, &[HUB, API, LEVEL], held_back).await;
        assert_eq!(power.get(), 2, "a write of `limit` set `power`");
        assert!(
            matches!(kind_of(answer), Some(ErrorKindOwned::MountChanged)),
            "refused with an error of its own"
        );
    }
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    assert_eq!(limit.get(), 1);
}

#[tokio::test]
async fn a_write_runs_after_a_reload_of_the_same_api() {
    let (before, after) = (cell(1), cell(2));
    let mut device = Direct::new();
    let (module, _) = supply("limit", before);
    let api = tag_of(&module);
    device.load(module);
    assert_eq!(device.loads(), 1);

    let (module, requests) = supply("limit", after);
    device.load(module);
    assert_eq!(device.loads(), 2, "the reload shows");
    let answer = device.api(&[LEVEL], write(500).in_mount(api)).await;
    assert!(is_written(&answer), "{answer:?}");
    assert_eq!((before.get(), after.get()), (1, 500));
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    assert_eq!(device.stale(), 0);
}

/// The count wraps, and never ends the slot's service.
#[tokio::test]
async fn the_load_counter_wraps() {
    let mut device = Direct::new();
    for _ in 0..257 {
        device.load(hub_module().0);
    }
    assert_eq!(device.loads(), 1);
}

/// Each kind of request that reaches into a module.
fn kinds() -> Vec<(&'static str, RequestKindOwned)> {
    let sideband = |sideband| RequestKindOwned::StreamSideband { sideband };
    vec![
        ("call", add_args(1, 2)),
        ("read", RequestKindOwned::Read),
        ("write", write(500)),
        (
            "stream open",
            RequestKindOwned::StreamOpen {
                resume: None,
                max_age: None,
                raw: false,
                args: TailBytesOwned(vec![]),
            },
        ),
        ("stream open by sideband", sideband(StreamSideband::Open)),
        ("stream close", sideband(StreamSideband::Close)),
        (
            "sink item",
            RequestKindOwned::SinkWrite {
                pos: UVlq32(0),
                data: TailBytesOwned(vec![1]),
            },
        ),
        (
            "sink item of several units",
            RequestKindOwned::SinkWriteUnits {
                units: UVlq64(3),
                pos: UVlq32(0),
                data: TailBytesOwned(vec![1]),
            },
        ),
        ("frame sync", sideband(StreamSideband::FrameSync)),
        ("size hint", sideband(StreamSideband::SizeHint(UNib32(4)))),
        ("user sideband", sideband(StreamSideband::User(UNib32(1)))),
        (
            "ack",
            sideband(StreamSideband::Ack {
                backfill: None,
                have: UVlq64(1),
                grant: Bytes::new(UVlq32(64)),
            }),
        ),
        (
            "resend",
            sideband(StreamSideband::Resend {
                from: UVlq64(1),
                grant: Bytes::new(UVlq32(64)),
            }),
        ),
        (
            "query",
            sideband(StreamSideband::Query {
                backfill: None,
                sent: UVlq64(1),
            }),
        ),
        (
            "observe",
            RequestKindOwned::Observe {
                cfg: Box::new(ObserveRequestOwned {
                    entries: vec![],
                    patch: true,
                    budget: None,
                }),
            },
        ),
        ("commit", RequestKindOwned::Commit),
        ("introspect", RequestKindOwned::Introspect),
    ]
}

/// A new request ran in the new module already: the old one behind it is refused all the same, whatever it does. One
/// that expects no answer gets none, and is counted.
#[tokio::test]
async fn no_kind_of_request_reaches_another_api() {
    let mut device = Direct::new();
    let (old, _) = supply("limit", cell(1));
    let old_api = tag_of(&old);
    device.load(old);
    let (module, requests) = supply("power", cell(2));
    let api = tag_of(&module);
    device.load(module);
    let answer = device
        .api(&[LEVEL], RequestKindOwned::Read.in_mount(api))
        .await;
    assert!(matches!(answer, Some(Ok(_))), "{answer:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    let mut stale = 0;
    for (name, kind) in kinds() {
        let tagged = kind.clone().in_mount(old_api);
        // the kinds that may wait for a time
        let timed = matches!(
            kind,
            RequestKindOwned::Call { .. }
                | RequestKindOwned::Read
                | RequestKindOwned::Write { .. }
                | RequestKindOwned::Commit
        );
        let timed = timed.then(|| ("old tag, timed", now(tagged.clone())));
        let requests = [("old tag", tagged), ("no tag", kind)];
        for (how, request) in requests.into_iter().chain(timed) {
            for seq in [1, 0] {
                let answer = device.ask(seq, &[HUB, API, LEVEL], request.clone()).await;
                match seq {
                    0 => assert!(answer.is_none(), "{name}, {how}: {answer:?}"),
                    _ => assert!(is_changed(&answer), "{name}, {how}: {answer:?}"),
                }
                assert!(!device.has_events, "{name}, {how}");
                stale += 1;
                assert_eq!(device.stale(), stale, "{name}, {how}, seq {seq}");
            }
        }
    }
    // each element of a multi request is refused at the slot, whatever API it names
    let multi_idx = MultiIndexOwned::List(path(&[LEVEL]));
    let multi = RequestKindOwned::MultiWrite {
        multi_idx: multi_idx.clone(),
        in_each_array_id: None,
        multi_data: MultiArgsOwned::Same(vec![1, 0]),
    };
    let multi_read = RequestKindOwned::MultiRead {
        multi_idx,
        in_each_array_id: None,
    };
    for kind in [multi, multi_read] {
        for request in [
            kind.clone(),
            kind.clone().in_mount(old_api),
            kind.in_mount(api),
        ] {
            let answer = device.ask(1, &[HUB, API], request).await;
            let Some(Ok(EventKindOwned::Value { data })) = answer else {
                panic!("{answer:?}");
            };
            let items = EitherAnyVec::des_shrink_wrap(&mut BufReader::new(&data.0)).unwrap();
            let item: Result<(), ErrorOwned> =
                items.iter().next_owned::<ErrorOwned, ()>().unwrap().into();
            let refused = item.map_err(|error| error.kind);
            assert!(
                matches!(refused, Err(ErrorKindOwned::OperationNotSupported)),
                "{refused:?}"
            );
        }
    }
    assert_eq!(requests.load(Ordering::SeqCst), 1, "none of them arrived");
}

/// A program that names no API is refused from the start, also while another one uses the slot. It can still ask what
/// the API is.
#[tokio::test]
async fn a_request_without_an_api_is_refused() {
    let level = cell(7);
    let mut device = Direct::new();
    let (module, requests) = supply("limit", level);
    let api = tag_of(&module);
    device.load(module);
    for value in [500, 501] {
        let answer = device.api(&[LEVEL], write(9)).await;
        assert!(is_changed(&answer), "{answer:?}");
        device.api(&[LEVEL], write(value).in_mount(api)).await;
        assert_eq!(level.get(), value);
    }
    let answer = device.api(&[LEVEL], RequestKindOwned::Introspect).await;
    assert!(is_changed(&answer), "only at the root: {answer:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 2);

    let answer = device.api(&[], RequestKindOwned::Introspect).await;
    assert!(!is_changed(&answer), "{answer:?}");
    assert!(answer.is_some() || device.has_events, "the module answers");
    assert_eq!(requests.load(Ordering::SeqCst), 3);
}

/// A tag is a mount slot's: with it, a request for anything else is refused as by a server without slots.
#[tokio::test]
async fn a_tag_outside_of_a_slot_is_refused() {
    let mut device = Direct::new();
    let (module, requests) = supply("limit", cell(1));
    let api = tag_of(&module);
    device.load(module);
    for ids in [&[][..], &[HUB, PRESENCE], &[2]] {
        for (name, kind) in kinds() {
            let answer = device.ask(1, ids, kind.in_mount(api)).await;
            assert!(is_not_supported(&answer), "{name} at {ids:?}: {answer:?}");
        }
    }
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}

/// Each slot takes one layer off: the inner one gets a tag of its own, and a wrong outer one stops the request.
#[tokio::test]
async fn a_slot_inside_a_module_gets_its_own_layer() {
    let mut device = Direct::new();
    let (module, requests) = counted(Loaded::Tv(Box::new(TvModule::linked())));
    let (outer, inner) = (tag_of(&module), tag_of(&hub_module().0));
    device.load(module);
    let in_inner = [HUB, API, ADD];
    let request = add_args(1, 2).in_mount(inner);
    // nothing is in the inner slot: its own answer
    let answer = device.api(&in_inner, request.clone().in_mount(outer)).await;
    assert!(
        matches!(answer, Some(Err(ErrorKindOwned::Unavailable))),
        "{answer:?}"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    let answer = device.api(&in_inner, request.in_mount(inner)).await;
    assert!(is_changed(&answer), "{answer:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

/// What was staged is gone with the module, so a commit after it can't say `Written`.
#[tokio::test]
async fn a_commit_after_a_reload_needs_a_write() {
    let mut device = Direct::new();
    let (module, before) = supply("limit", cell(1));
    let api = tag_of(&module);
    device.load(module);
    device.api(&[LEVEL], write(5).in_mount(api)).await;
    let commit = || RequestKindOwned::Commit.in_mount(api);
    let answer = device.api(&[], commit()).await;
    assert!(!is_changed(&answer), "{answer:?}");
    assert_eq!(before.load(Ordering::SeqCst), 2);

    let (module, after) = supply("limit", cell(1));
    device.load(module);
    let answer = device.api(&[], commit()).await;
    assert!(is_changed(&answer), "{answer:?}");
    // a write that the slot refuses stages nothing
    device.api(&[LEVEL], write(5)).await;
    let answer = device.api(&[], commit()).await;
    assert!(is_changed(&answer), "{answer:?}");
    assert_eq!((after.load(Ordering::SeqCst), device.stale()), (0, 3));

    device.api(&[LEVEL], write(5).in_mount(api)).await;
    let answer = device.api(&[], commit()).await;
    assert!(!is_changed(&answer), "{answer:?}");
    assert_eq!(after.load(Ordering::SeqCst), 2);
}

/// Values staged on both sides of a reload: a commit that names its load can't say `Written` for the ones that are gone.
#[tokio::test]
async fn a_commit_runs_only_in_the_load_it_names() {
    let mut device = Direct::new();
    let (module, _) = supply("limit", cell(1));
    let api = tag_of(&module);
    device.load(module);
    device.api(&[LEVEL], write(5).in_mount(api)).await;
    let old = LoadCount(device.loads());
    let (module, requests) = supply("limit", cell(1));
    device.load(module);
    device.api(&[LEVEL], write(6).in_mount(api)).await;
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    let commit = |load| RequestKindOwned::Commit.in_load(load).in_mount(api);
    for request in [commit(old), now(commit(old)), commit(old.next().next())] {
        let answer = device.api(&[], request).await;
        assert!(is_changed(&answer), "{answer:?}");
    }
    let ids = [HUB, API];
    assert!(device.ask(0, &ids, commit(old)).await.is_none());
    assert_eq!((requests.load(Ordering::SeqCst), device.stale()), (1, 4));

    // the module gets a plain commit, as without a load
    let plain = device
        .api(&[], RequestKindOwned::Commit.in_mount(api))
        .await;
    for request in [commit(old.next()), now(commit(old.next()))] {
        let answer = device.api(&[], request).await;
        assert_eq!(format!("{answer:?}"), format!("{plain:?}"));
    }
    assert!(!is_changed(&plain), "{plain:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 4);

    // nothing but a commit names a load
    let other = write(7).in_load(old.next()).in_mount(api);
    let answer = device.api(&[LEVEL], other).await;
    assert!(is_not_supported(&answer), "{answer:?}");
    assert_eq!(device.stale(), 4);
}

/// A write the module refuses leaves nothing to commit after a reload.
#[tokio::test]
async fn a_refused_write_is_nothing_to_commit() {
    let mut device = Direct::new();
    let (module, requests) = supply("limit", cell(1));
    let api = tag_of(&module);
    device.load(module);
    // no value at all
    let empty = RequestKindOwned::Write {
        data: TailBytesOwned(vec![]),
    };
    let answer = device.api(&[LEVEL], empty.in_mount(api)).await;
    assert!(
        matches!(answer, Some(Err(_))) && !is_changed(&answer),
        "{answer:?}"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    for commit in [
        RequestKindOwned::Commit,
        RequestKindOwned::Commit.in_load(LoadCount(1)),
    ] {
        let answer = device.api(&[], commit.in_mount(api)).await;
        assert!(is_changed(&answer), "{answer:?}");
    }
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    device.api(&[LEVEL], write(5).in_mount(api)).await;
    let answer = device
        .api(&[], RequestKindOwned::Commit.in_mount(api))
        .await;
    assert!(!is_changed(&answer), "{answer:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 3);
}

/// The count starts again with the device: a commit from before a restart can name the load of now, and what it is for
/// is gone all the same.
#[tokio::test]
async fn a_commit_from_before_a_restart_is_refused() {
    let commit = |api| RequestKindOwned::Commit.in_load(LoadCount(1)).in_mount(api);
    let load = |device: &mut Direct| {
        let (module, requests) = supply("limit", cell(1));
        let api = tag_of(&module);
        device.load(module);
        assert_eq!(device.loads(), 1);
        (api, requests)
    };
    let mut before = Direct::new();
    let (api, requests) = load(&mut before);
    before.api(&[LEVEL], write(5).in_mount(api)).await;
    let answer = before.api(&[], commit(api)).await;
    assert!(!is_changed(&answer), "{answer:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 2);

    let mut after = Direct::new();
    let (api, requests) = load(&mut after);
    let answer = after.api(&[], commit(api)).await;
    assert!(is_changed(&answer), "{answer:?}");
    assert_eq!((requests.load(Ordering::SeqCst), after.stale()), (0, 1));
}

/// A commit for a slot further in names the load of each slot on its way.
#[tokio::test]
async fn a_commit_names_the_load_of_each_slot() {
    let mut device = Direct::new();
    let (module, requests) = counted(Loaded::Tv(Box::new(TvModule::linked())));
    let (outer, inner) = (tag_of(&module), tag_of(&hub_module().0));
    device.load(module);
    let load = LoadCount(device.loads());
    // the outer module has to have been written to, and nobody hears whether it took the write
    let write = write(1).in_mount(inner).in_mount(outer);
    device.ask(0, &[HUB, API, HUB, API, LEVEL], write).await;
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    let commit = |load: LoadCount| {
        let inside = RequestKindOwned::Commit
            .in_load(LoadCount(1))
            .in_mount(inner);
        inside.in_load(load).in_mount(outer)
    };
    let answer = device.api(&[HUB, API], commit(load.next())).await;
    assert!(is_changed(&answer), "{answer:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    // it reaches the inner slot, where nothing is loaded
    let answer = device.api(&[HUB, API], commit(load)).await;
    assert!(
        matches!(answer, Some(Err(ErrorKindOwned::Unavailable))),
        "{answer:?}"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 2);
}

/// Modules of each sort in place of each other: a linked server, a registry, a model built at run time.
#[tokio::test]
async fn every_sort_of_module_is_checked() {
    let sorts: [fn() -> Loaded; 3] = [
        || hub_module().0,
        || supply("limit", cell(1)).0,
        || Loaded::Model(Box::new(super::model::module().0)),
    ];
    let mut device = Direct::new();
    for old in sorts {
        for new in sorts {
            let old_api = tag_of(&old());
            device.load(old());
            let (module, requests) = counted(new());
            let api = tag_of(&module);
            device.load(module);
            let read = RequestKindOwned::Read;
            let is_same = old_api == api;
            let answer = device.api(&[0], read.clone().in_mount(old_api)).await;
            assert_eq!(is_changed(&answer), !is_same, "{answer:?}");
            assert_eq!(requests.load(Ordering::SeqCst), u32::from(is_same));
            let answer = device.api(&[0], read.in_mount(api)).await;
            assert!(!is_changed(&answer), "{answer:?}");
        }
    }
}
