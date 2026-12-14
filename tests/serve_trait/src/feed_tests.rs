use crate::feed::{LocalFeed, SESSION, client, server};
use futures_lite::{StreamExt, stream};
use serve_trait_feed_api::{Change, Feed, FeedByPath, FeedDyn, FeedError, Job, Step};
use std::sync::Arc;
use tokio::sync::oneshot;
use wire_weaver::CallContext;
use wire_weaver::authorize::{Access, Authorize, Authorized, PayloadKind, Resource, Verdict};
use wire_weaver::by_path::{ByPath, PathAnswer, PathOp};
use wire_weaver::call::{BoxFuture, Error, ItemStream, item_stream};
use wire_weaver::prelude::*;
use wire_weaver::slot::{MountBackend, SlotView};
use wire_weaver::stream::{Cursor, Positioned, Run, Session};
use wire_weaver::ww_api::mount::MountPresenceOwned;
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_server::in_process::InProcessListener;
use wire_weaver_server::{Connection, Server};
use ww_self::ApiBundleOwned;
use ww_self::compressed::bundle_bytes;

/// `feed` served on `path` until the sender is dropped, and a client connected to it.
async fn served(path: &str, feed: Arc<LocalFeed>) -> (client::Client, oneshot::Sender<()>) {
    served_with(path, feed, |server| server).await
}

/// [served], the server set up by `configure`.
async fn served_with(
    path: &str,
    feed: Arc<LocalFeed>,
    configure: impl FnOnce(Server<TokioClock>) -> Server<TokioClock> + Send + 'static,
) -> (client::Client, oneshot::Sender<()>) {
    tests_common::api!(server::api_impl).seed();
    let listener = InProcessListener::new(path, server::MESSAGE_LEN);
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let make = move |connection: &Connection| server::Server::new(feed.clone(), connection);
        configure(Server::new(TokioClock::new()))
            .serve(server::link_config(), listener, make, async {
                let _ = stopped.await;
            })
            .await
            .expect("serve");
    });
    let path = path.to_owned();
    let client = client::Client::config(|c| {
        c.in_process_path(path.clone())
            .resolver(tests_common::resolver())
    })
    .connect()
    .await
    .expect("connect");
    (client, stop)
}

fn cx() -> CallContext {
    CallContext::local()
}

/// What an item says, without its time: the session's start, an item's position, run and value, the end of the
/// backfill.
#[derive(Debug, PartialEq)]
enum Seen<T> {
    Session(Session),
    Item(u64, Run, T),
    BackfillDone,
}

/// The next item of `items`, which must come.
async fn next<T: std::fmt::Debug>(items: &mut ItemStream<Positioned<T>>) -> Seen<T> {
    match items.next().await.expect("an item").expect("no error") {
        Positioned::Session(session) => Seen::Session(session),
        Positioned::Item {
            pos, run, value, ..
        } => Seen::Item(pos, run, value),
        Positioned::BackfillDone => Seen::BackfillDone,
        other => panic!("unexpected {other:?}"),
    }
}

/// Opens the changes, reads two, resumes from the second: the same through the local feed and the client.
async fn resume_changes(feed: &impl Feed, local: &LocalFeed) {
    let cx = cx();
    let mut items = feed.changes(&cx).await.expect("opens");
    assert_eq!(
        next(&mut items).await,
        Seen::Session(Session::new(SESSION, 2))
    );
    local.push(Change(10));
    local.push(Change(11));
    assert_eq!(next(&mut items).await, Seen::Item(2, Run::Live, Change(10)));
    assert_eq!(next(&mut items).await, Seen::Item(3, Run::Live, Change(11)));
    drop(items);
    local.push(Change(12));

    // from the second on: it and the one made meanwhile again, then live
    let cursor = Cursor {
        session: SESSION,
        pos: 3,
    };
    let mut items = feed.changes_resume(&cx, cursor).await.expect("resumes");
    let session = Session {
        session: SESSION,
        oldest: 0,
        live_from: 5,
        resume_from: Some(3),
        ended: None,
    };
    assert_eq!(next(&mut items).await, Seen::Session(session));
    assert_eq!(
        next(&mut items).await,
        Seen::Item(3, Run::Backfill, Change(11))
    );
    assert_eq!(
        next(&mut items).await,
        Seen::Item(4, Run::Backfill, Change(12))
    );
    assert_eq!(next(&mut items).await, Seen::BackfillDone);
    local.push(Change(13));
    assert_eq!(next(&mut items).await, Seen::Item(5, Run::Live, Change(13)));

    let other = Cursor {
        session: SESSION + 1,
        pos: 0,
    };
    assert!(feed.changes_resume(&cx, other).await.is_err());
}

#[tokio::test]
async fn a_local_counted_stream_resumes_from_its_cursor() {
    let feed = LocalFeed::default();
    feed.push(Change(0));
    feed.push(Change(1));
    resume_changes(&feed, &feed).await;
}

#[tokio::test]
async fn a_served_counted_stream_resumes_from_its_cursor() {
    let feed = Arc::new(LocalFeed::default());
    feed.push(Change(0));
    feed.push(Change(1));
    let (client, _stop) = served("serve_trait_feed_counted", feed.clone()).await;
    resume_changes(&client, &feed).await;
}

/// A job's steps, a refused job and a resume of the steps: the same through the local feed and the client.
async fn job_progress(feed: &impl Feed) {
    let cx = cx();
    let refused = feed.progress(&cx, Job(0)).await.expect("answers");
    assert_eq!(refused.err(), Some(FeedError::NoSuchJob));

    let (job, mut items) = feed
        .progress(&cx, Job(2))
        .await
        .expect("answers")
        .expect("opens");
    assert_eq!(job, Job(2));
    assert_eq!(next(&mut items).await, Seen::Session(Session::new(2, 0)));
    for n in 0..3 {
        assert_eq!(
            next(&mut items).await,
            Seen::Item(u64::from(n), Run::Live, Step(n))
        );
    }
    assert!(items.next().await.is_none(), "the job is done");

    let cursor = Cursor { session: 2, pos: 1 };
    let mut items = feed.progress_resume(&cx, cursor).await.expect("resumes");
    assert!(matches!(next(&mut items).await, Seen::Session(s) if s.resume_from == Some(1)));
    assert_eq!(
        next(&mut items).await,
        Seen::Item(1, Run::Backfill, Step(1))
    );
    assert_eq!(
        next(&mut items).await,
        Seen::Item(2, Run::Backfill, Step(2))
    );
    let rest: Vec<_> = items.collect().await;
    assert!(
        rest.iter()
            .all(|r| matches!(r, Ok(Positioned::BackfillDone))),
        "only the backfill's end after the steps: {rest:?}"
    );
}

#[tokio::test]
async fn a_local_reliable_stream_answers_and_resumes() {
    job_progress(&LocalFeed::default()).await;
}

#[tokio::test]
async fn a_served_reliable_stream_answers_and_resumes() {
    let feed = Arc::new(LocalFeed::default());
    let (client, _stop) = served("serve_trait_feed_reliable", feed).await;
    job_progress(&client).await;
}

#[tokio::test]
async fn the_status_of_a_served_stream_says_where_it_is() {
    let feed = Arc::new(LocalFeed::default());
    feed.push(Change(0));
    let (client, _stop) = served("serve_trait_feed_status", feed.clone()).await;
    let cx = cx();
    let closed = client.changes_status().read().await.expect("reads");
    assert!(!closed.open);
    let mut items = Feed::changes(&client, &cx).await.expect("opens");
    assert_eq!(
        next(&mut items).await,
        Seen::Session(Session::new(SESSION, 1))
    );
    feed.push(Change(1));
    assert_eq!(next(&mut items).await, Seen::Item(1, Run::Live, Change(1)));
    let status = client.changes_status().read().await.expect("reads");
    assert!(status.open);
    assert_eq!(status.session.map(|s| s.0), Some(SESSION));
    assert_eq!(status.next.0, 2);
}

/// What a hook was asked: the access and the payload's kind and bytes.
type Asked = (Access, Option<(PayloadKind, Vec<u8>)>);

/// A hook that records what it is asked and allows it all.
#[derive(Default)]
struct Recorder(std::sync::Mutex<Vec<Asked>>);

impl Authorize for Recorder {
    fn check(&self, _call: &CallContext, resource: &Resource<'_>) -> Verdict {
        let payload = resource
            .payload
            .map(|p| (p.kind(), p.bytes().expect("encodes").into_owned()));
        let mut asked = self.0.lock().expect("not poisoned");
        asked.push((resource.access, payload));
        Verdict::Allow
    }
}

/// The opens and the resume of [authorized_streams_ask_what_a_server_asks].
async fn open_and_resume(feed: &impl Feed) {
    let cx = cx();
    let cursor = Cursor {
        session: SESSION,
        pos: 0,
    };
    let mut items = feed.changes_resume(&cx, cursor).await.expect("resumes");
    assert!(matches!(next(&mut items).await, Seen::Session(_)));
    let (_, mut steps) = feed
        .progress(&cx, Job(2))
        .await
        .expect("answers")
        .expect("opens");
    assert!(matches!(next(&mut steps).await, Seen::Session(_)));
}

/// `Authorized` asks the hook before a stream's open and its resume what a server asks for the same requests: a
/// resume carries no arguments, an open its own (CLT-77, SRV-93).
#[tokio::test]
async fn authorized_streams_ask_what_a_server_asks() {
    let local = Arc::new(Recorder::default());
    open_and_resume(&Authorized::new(LocalFeed::default(), local.clone())).await;
    let remote = Arc::new(Recorder::default());
    let hook = remote.clone();
    let feed = Arc::new(LocalFeed::default());
    let (client, _stop) = served_with("serve_trait_feed_authorized", feed, move |server| {
        server.authorize(hook, None)
    })
    .await;
    open_and_resume(&client).await;
    let local = local.0.lock().expect("not poisoned").clone();
    let remote = remote.0.lock().expect("not poisoned").clone();
    // the server is also asked for the closes of the streams the client drops, which carry nothing
    let remote: Vec<_> = remote.into_iter().filter(|a| a.1.is_some()).collect();
    assert_eq!(local, remote);
    let args = |a: &Asked| a.1.as_ref().map(|(kind, bytes)| (*kind, bytes.is_empty()));
    let asked: Vec<_> = local.iter().map(|a| (a.0, args(a))).collect();
    assert_eq!(
        asked,
        [
            (Access::Stream, Some((PayloadKind::Args, true))),
            (Access::Stream, Some((PayloadKind::Args, false))),
        ]
    );
}

/// The arguments of `progress`.
#[derive_shrink_wrap(owned)]
struct ProgressArgs {
    job: Job,
}

/// A feed reached by path through a slot's view, whose items this decodes: every typed check of a [Feed] runs on it.
struct OverSlot {
    view: SlotView<'static>,
    api: Arc<ApiBundleOwned>,
}

impl OverSlot {
    fn new(feed: impl ByPath + 'static) -> Self {
        let bytes = bundle_bytes(&server::api_impl::WW_SELF_BYTES).expect("unpacks");
        let api = ApiBundleOwned::from_ww_bytes_owned(&bytes).expect("decodes");
        OverSlot {
            view: SlotView::new(Arc::new(Slot(feed))),
            api: Arc::new(api),
        }
    }

    fn path(&self, name: &str) -> [u32; 1] {
        let mut items = self.api.root.items.iter();
        [items.find(|i| i.ident == name).expect("an item").id.0]
    }
}

/// `items` with their values decoded.
fn decoded<T: DeserializeShrinkWrapOwned + Send + 'static>(
    items: ItemStream<Positioned<Vec<u8>>>,
) -> ItemStream<Positioned<T>> {
    item_stream(items.map(|item| {
        item?
            .try_map(|bytes| T::from_ww_bytes_owned(&bytes))
            .map_err(|e| Error::internal(format!("{e:?}")))
    }))
}

impl Feed for OverSlot {
    async fn changes(&self, cx: &CallContext) -> Result<ItemStream<Positioned<Change>>, Error> {
        let answer = self.view.open(cx, &self.path("changes"), vec![]).await?;
        assert!(format!("{answer:?}").starts_with("Positioned"));
        Ok(decoded(answer.into_positioned()?))
    }

    async fn changes_resume(
        &self,
        cx: &CallContext,
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<Change>>, Error> {
        let path = self.path("changes");
        Ok(decoded(self.view.resume(cx, &path, cursor).await?))
    }

    async fn progress(
        &self,
        cx: &CallContext,
        job: Job,
    ) -> Result<Result<(Job, ItemStream<Positioned<Step>>), FeedError>, Error> {
        let args = ProgressArgs { job }.to_ww_bytes_owned().expect("encodes");
        let (opened, items) = match self.view.open(cx, &self.path("progress"), args).await? {
            PathAnswer::Positioned { opened, items } => (opened, Some(items)),
            PathAnswer::Bytes(opened) => (opened, None),
            answer => panic!("unexpected {answer:?}"),
        };
        let opened = Result::<Job, FeedError>::from_ww_bytes_owned(&opened).expect("decodes");
        Ok(opened.map(|job| (job, decoded(items.expect("an `Ok` comes with items")))))
    }

    async fn progress_resume(
        &self,
        cx: &CallContext,
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<Step>>, Error> {
        let path = self.path("progress");
        Ok(decoded(self.view.resume(cx, &path, cursor).await?))
    }
}

/// A slot with a feed in it; its presence is never read here.
struct Slot<B>(B);

impl<B: ByPath> ByPath for Slot<B> {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        self.0.api()
    }

    fn request<'a>(
        &'a self,
        cx: &'a CallContext,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        self.0.request(cx, path, op)
    }
}

impl<B: ByPath> MountBackend for Slot<B> {
    fn presence(&self) -> MountPresenceOwned {
        MountPresenceOwned::Absent
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        item_stream(stream::pending())
    }
}

/// `feed` by path, the test keeping its own handle of it.
fn by_path(feed: &Arc<LocalFeed>) -> impl ByPath + use<> {
    let feed: Arc<dyn FeedDyn> = feed.clone();
    FeedByPath::new(feed)
}

/// By path a counted stream gives the positions, the session and the resume that the typed calls give, locally and
/// over the wire (CLT-88).
#[tokio::test]
async fn a_counted_stream_by_path_resumes_from_its_cursor() {
    let feed = Arc::new(LocalFeed::default());
    feed.push(Change(0));
    feed.push(Change(1));
    resume_changes(&OverSlot::new(by_path(&feed)), &feed).await;

    let feed = Arc::new(LocalFeed::default());
    feed.push(Change(0));
    feed.push(Change(1));
    let (client, _stop) = served("serve_trait_feed_path_counted", feed.clone()).await;
    resume_changes(&OverSlot::new(client.cmd.clone()), &feed).await;
}

/// By path a reliable stream answers its function's result, the `Err` without items, and resumes (CLT-88).
#[tokio::test]
async fn a_reliable_stream_by_path_answers_and_resumes() {
    job_progress(&OverSlot::new(FeedByPath::new(LocalFeed::default()))).await;

    let feed = Arc::new(LocalFeed::default());
    let (client, _stop) = served("serve_trait_feed_path_reliable", feed).await;
    job_progress(&OverSlot::new(client.cmd.clone())).await;
}

/// An open and a resume by path ask the hook what the typed calls ask it (CLT-88).
#[tokio::test]
async fn streams_by_path_ask_what_typed_streams_ask() {
    let typed = Arc::new(Recorder::default());
    open_and_resume(&Authorized::new(LocalFeed::default(), typed.clone())).await;
    let by_path = Arc::new(Recorder::default());
    let feed = Authorized::new(LocalFeed::default(), by_path.clone());
    open_and_resume(&OverSlot::new(FeedByPath::new(feed))).await;
    let asked = |recorder: &Recorder| recorder.0.lock().expect("not poisoned").clone();
    assert_eq!(asked(&typed), asked(&by_path));
    assert_eq!(asked(&typed).len(), 2);
}

/// A stream with positions refuses what is neither its open nor its resume, and a longer path.
#[tokio::test]
async fn a_counted_stream_by_path_refuses_other_requests() {
    let feed = Arc::new(LocalFeed::default());
    let (client, _stop) = served("serve_trait_feed_path_refused", feed.clone()).await;
    let cursor = Cursor {
        session: SESSION,
        pos: 0,
    };
    for over in [
        OverSlot::new(by_path(&feed)),
        OverSlot::new(client.cmd.clone()),
    ] {
        let cx = cx();
        let path = over.path("changes");
        assert!(over.view.write(&cx, &path, vec![]).await.is_err());
        let longer = [path[0], 0];
        assert!(over.view.resume(&cx, &longer, cursor).await.is_err());
    }
}
