//! What a reload of the slot means for a program that is in the middle of something (SRV-129): a shared view, an open
//! stream, a slot that counts its loads and one that doesn't.

use super::*;

/// A module whose streams and observations stay open.
struct Endless {
    module: Arc<Module>,
}

/// A stream with one item that never ends.
struct OneThenPending<T>(Option<T>);

impl<T: Unpin> futures_core::Stream for OneThenPending<T> {
    type Item = Result<T, Error>;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.0.take() {
            Some(item) => Poll::Ready(Some(Ok(item))),
            None => Poll::Pending,
        }
    }
}

impl Endless {
    fn new(api: u8) -> Arc<Self> {
        Arc::new(Endless {
            module: Module::new(api),
        })
    }

    fn without_tag() -> Arc<Self> {
        Arc::new(Endless {
            module: Module::with_hash(Vec::new()),
        })
    }
}

impl ByPath for Endless {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        self.module.api()
    }

    fn request<'a>(
        &'a self,
        _cx: &'a CallContext,
        _path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        let item = vec![1];
        let answer = match op {
            PathOp::Open(_) => Ok(PathAnswer::Stream {
                opened: Vec::new(),
                items: Box::pin(OneThenPending(Some(item))),
            }),
            PathOp::Observe(_) => Ok(PathAnswer::Observed(Observation {
                updates: Box::pin(OneThenPending(None)),
                granted: Vec::new(),
                refused: Vec::new(),
            })),
            _ => Err(Error::unimplemented("only streams and observations")),
        };
        Box::pin(core::future::ready(answer))
    }
}

impl MountBackend for Endless {
    fn presence(&self) -> MountPresenceOwned {
        self.module.presence()
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        self.module.presence_changes()
    }
}

/// The next thing `items` answers now, `None` while it waits.
fn now<T>(items: &mut ItemStream<T>) -> Option<Option<Result<T, Error>>> {
    let mut cx = Context::from_waker(core::task::Waker::noop());
    match items.as_mut().poll_next(&mut cx) {
        Poll::Ready(item) => Some(item),
        Poll::Pending => None,
    }
}

fn open(view: &SlotView<'_>) -> ItemStream<Vec<u8>> {
    let answer = run(view.open(&CallContext::local(), &[0], Vec::new())).expect("it opens");
    let PathAnswer::Stream { items, .. } = answer else {
        panic!("a plain stream");
    };
    items
}

fn load(presence: MountPresenceOwned) -> Option<LoadCount> {
    let MountPresenceOwned::Up { load, .. } = presence else {
        panic!("a module is mounted");
    };
    load
}

/// Two tasks share a view: the one that asks after the reload doesn't vouch for the paths of the other.
#[test]
fn a_reload_between_two_tasks_keeps_each_with_its_own_api() {
    let (old, new) = (Module::new(1), Module::new(2));
    let cell = Arc::new(MountCell::new());
    cell.mount(old.clone());
    let view = SlotView::new(cell.clone());
    let cx = CallContext::local();
    let ask = || {
        run(view.api_with_tag(&cx))
            .expect("nobody denies it")
            .and_then(|api| api.tag)
            .expect("the module has a hash")
    };
    let first = ask();
    cell.mount(new.clone());
    let second = ask();
    assert_eq!((first, second), (tag(1), tag(2)));

    let changed = refused(write(&view.clone().for_tag(first)));
    assert_eq!(changed, MountChanged::new(Some(first), Some(second)));
    assert_eq!((old.served(), new.served()), (0, 0));
    write(&view.clone().for_tag(second)).expect("the API it read");
    // the same with the name in the request, as it comes from the slot's parent
    let enter = |tag| run(view.enter(&cx, &[0], PathOp::Write(vec![1]).in_mount(tag)));
    refused(enter(first));
    enter(second).expect("the API it read");
    assert_eq!((old.served(), new.served()), (0, 2));
    assert!(
        new.layers.lock().expect("not poisoned").is_empty(),
        "the view took the name of its own slot off"
    );
}

#[test]
fn a_cell_counts_its_loads_and_tells_each() {
    let cell = MountCell::new();
    let mut changes = cell.presence_changes();
    assert!(matches!(
        now(&mut changes),
        Some(Some(Ok(MountPresenceOwned::Absent)))
    ));
    for expected in 1..=3 {
        cell.mount(Module::new(1));
        let expected = Some(LoadCount(expected));
        assert_eq!(load(cell.presence()), expected);
        let Some(Some(Ok(told))) = now(&mut changes) else {
            panic!("a load is told");
        };
        assert_eq!(load(told), expected, "also of the same API");
        cell.unmount();
        assert!(matches!(
            now(&mut changes),
            Some(Some(Ok(MountPresenceOwned::Absent)))
        ));
    }
}

#[test]
fn a_reload_further_in_counts_too() {
    let (outer, inner) = (MountCell::new(), Arc::new(MountCell::new()));
    outer.mount(inner.clone());
    inner.mount(Module::new(1));
    let before = load(outer.presence());
    inner.mount(Module::new(1));
    assert_ne!(load(outer.presence()), before);
}

/// Whatever the modules count themselves, each load of the cell gets a count of its own, and a stream tells the same.
#[test]
fn no_two_loads_have_the_same_count() {
    let nested = |loads: u8| {
        let inner = Arc::new(MountCell::new());
        for _ in 0..loads {
            inner.mount(Module::new(1));
        }
        inner
    };
    let cell = MountCell::new();
    let mut changes = cell.presence_changes();
    assert!(now(&mut changes).is_some(), "absent");
    let mut told = |cell: &MountCell| {
        let count = load(cell.presence()).expect("a cell counts");
        let Some(Some(Ok(change))) = now(&mut changes) else {
            panic!("a load is told");
        };
        assert_eq!(load(change), Some(count));
        assert!(now(&mut changes).is_none(), "once");
        count.0
    };
    let mut loads = Vec::new();
    // the counts in the modules go down from one to the next, and up while one is there
    for first in [3, 1, 2, 1] {
        let inner = nested(first);
        cell.mount(inner.clone());
        loads.push(told(&cell));
        for _ in 0..2 {
            inner.mount(Module::new(1));
            loads.push(told(&cell));
        }
    }
    assert_eq!(loads, Vec::from_iter(1..=12));
}

/// A module that counts nothing, as a connection to a device, has another API: that is another load too.
#[test]
fn another_api_in_the_same_backend_is_another_load() {
    let backend = Arc::new(Arrives {
        before: Some(Module::new(1)),
        module: Module::new(2),
        is_there: Mutex::new(false),
    });
    let cell = MountCell::new();
    cell.mount(backend.clone());
    assert_eq!(load(cell.presence()), Some(LoadCount(1)));
    assert_eq!(load(cell.presence()), Some(LoadCount(1)), "the same load");
    backend.api();
    assert_eq!(load(cell.presence()), Some(LoadCount(2)));
}

/// Its presence tells clients to name nothing, so it takes what they send.
#[test]
fn a_slot_without_a_count_serves_a_request_that_names_no_api() {
    let hook = from_fn(|_: &CallContext, _: &Resource<'_>| Ok::<(), Denied>(()));
    let module = Module::new(1);
    assert_eq!(load(module.presence()), None);
    let view = SlotView::new(module.clone());
    write(&view).expect("it promised no check");
    write(&view.clone().__gated(&hook, Vec::new())).expect("nor behind a hook");
    assert_eq!(module.served(), 2);
    refused(write(&view.for_tag(tag(2))));
    assert_eq!(module.served(), 2, "a name is compared all the same");
}

#[test]
fn a_stream_ends_when_its_module_is_replaced() {
    let cell = Arc::new(MountCell::new());
    cell.mount(Endless::new(1));
    let view = SlotView::new(cell.clone());
    run(view.api(&CallContext::local())).expect("nobody denies it");

    let mut items = open(&view);
    assert!(matches!(now(&mut items), Some(Some(Ok(item))) if item == [1]));
    assert!(now(&mut items).is_none(), "open");
    cell.mount(Module::new(2));
    let last = now(&mut items).flatten().expect("it tells why it ends");
    assert_eq!(refused(last), MountChanged::new(Some(tag(1)), Some(tag(2))));
    assert!(matches!(now(&mut items), Some(None)), "ended");
}

/// The new module knows nothing of the stream, whatever its API.
#[test]
fn a_stream_ends_when_the_same_api_is_loaded_again_or_leaves() {
    for next in [Some(Endless::new(1)), None] {
        let cell = Arc::new(MountCell::new());
        cell.mount(Endless::new(1));
        let mut items = open(&SlotView::new(cell.clone()).for_tag(tag(1)));
        match next {
            Some(next) => cell.mount(next),
            None => cell.unmount(),
        }
        let last = now(&mut items).flatten().expect("it tells why it ends");
        let error = last.expect_err("not an item of the module that left");
        assert_eq!(error.kind(), ErrorKind::Unavailable);
        assert_eq!(MountChanged::of(&error), None);
        assert!(matches!(now(&mut items), Some(None)), "ended");
    }
}

/// A module without a tag is served past the comparison of tags, and its streams end as any other's.
#[test]
fn a_stream_of_an_unnamed_api_ends_behind_a_hook() {
    let hook = from_fn(|_: &CallContext, _: &Resource<'_>| Ok::<(), Denied>(()));
    let cell = Arc::new(MountCell::new());
    cell.mount(Endless::without_tag());
    let mut items = open(&SlotView::new(cell.clone()).__gated(&hook, Vec::new()));
    cell.unmount();
    let last = now(&mut items).flatten().expect("it tells why it ends");
    last.expect_err("not an item of the module that left");
    assert!(matches!(now(&mut items), Some(None)), "ended");
}

#[test]
fn an_observation_ends_when_its_module_is_replaced() {
    let cell = Arc::new(MountCell::new());
    cell.mount(Endless::new(1));
    let view = SlotView::new(cell.clone()).for_tag(tag(1));
    let answer = run(view.request(&CallContext::local(), &[], PathOp::Observe(Vec::new())));
    let PathAnswer::Observed(mut observation) = answer.expect("it observes") else {
        panic!("an observation");
    };
    assert!(now(&mut observation.updates).is_none(), "open");
    cell.mount(Endless::new(2));
    assert!(matches!(
        now(&mut observation.updates),
        Some(Some(Ok(Observed::Ended(ObserveEnd::LevelGone))))
    ));
    assert!(matches!(now(&mut observation.updates), Some(None)), "ended");
}

/// What came and went while nobody read a stream isn't kept alive by it: it tells the newest load, once.
#[test]
fn unread_streams_keep_no_module_that_left() {
    let cell = Arc::new(MountCell::new());
    let mut changes = cell.presence_changes();
    let first = Endless::new(1);
    cell.mount(first.clone());
    let mut unread_from_first = cell.presence_changes();
    let mut items = open(&SlotView::new(cell.clone()).for_tag(tag(1)));
    let modules = [2, 3, 4].map(Module::new);
    for module in &modules {
        cell.mount(module.clone());
    }
    assert_eq!(Arc::strong_count(&first), 1, "only the test has it");
    for left in &modules[..2] {
        assert_eq!(Arc::strong_count(left), 1, "only the test has it");
    }
    for changes in [&mut changes, &mut unread_from_first] {
        let Some(Some(Ok(told))) = now(changes) else {
            panic!("the newest load is told");
        };
        assert_eq!(load(told), Some(LoadCount(4)));
        assert!(now(changes).is_none(), "once");
    }
    let last = now(&mut items).flatten().expect("it tells why it ends");
    assert_eq!(refused(last), MountChanged::new(Some(tag(1)), Some(tag(4))));

    drop(cell);
    assert!(matches!(now(&mut changes), Some(None)), "the cell is gone");
}

/// Who waits for a change is woken by it, and by the end of the cell.
#[test]
fn a_change_wakes_who_waits_for_it() {
    #[derive(Default)]
    struct Woken(Mutex<usize>);
    impl std::task::Wake for Woken {
        fn wake(self: Arc<Self>) {
            *self.0.lock().expect("not poisoned") += 1;
        }
    }
    let woken = Arc::new(Woken::default());
    let waker = core::task::Waker::from(woken.clone());
    let cell = MountCell::new();
    let mut changes = cell.presence_changes();
    let mut poll = || {
        let mut cx = Context::from_waker(&waker);
        changes.as_mut().poll_next(&mut cx).map(drop)
    };
    assert_eq!(poll(), Poll::Ready(()), "absent");
    assert_eq!(poll(), Poll::Pending);
    cell.mount(Module::new(1));
    assert_eq!(*woken.0.lock().expect("not poisoned"), 1);
    assert_eq!(poll(), Poll::Ready(()), "the load");
    assert_eq!(poll(), Poll::Pending);
    drop(cell);
    assert_eq!(*woken.0.lock().expect("not poisoned"), 2);
    assert_eq!(poll(), Poll::Ready(()), "the end");
}

/// A stream goes on when the program drops the cell and keeps the stream.
#[test]
fn a_dropped_cell_leaves_its_streams_open() {
    let cell = Arc::new(MountCell::new());
    cell.mount(Endless::new(1));
    let mut items = open(&SlotView::new(cell.clone()).for_tag(tag(1)));
    drop(cell);
    assert!(matches!(now(&mut items), Some(Some(Ok(_)))));
    assert!(now(&mut items).is_none(), "open");
}
