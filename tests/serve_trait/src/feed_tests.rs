use crate::feed::{LocalFeed, SESSION, client, server};
use futures_lite::StreamExt;
use serve_trait_feed_api::{Change, Feed, FeedByPath, FeedError, Job, Step};
use std::sync::Arc;
use tokio::sync::oneshot;
use wire_weaver::CallContext;
use wire_weaver::authorize::{Access, Authorize, Authorized, PayloadKind, Resource, Verdict};
use wire_weaver::by_path::{ByPath, PathOp};
use wire_weaver::call::{ErrorKind, ItemStream};
use wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned;
use wire_weaver::stream::{Cursor, Positioned, Run, Session};
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_server::in_process::InProcessListener;
use wire_weaver_server::{Connection, Server};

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

/// By path, a counted or a reliable stream is refused `Unimplemented`: a `PathAnswer` has no place for positions
/// (CLT-88).
#[tokio::test]
async fn by_path_refuses_counted_and_reliable_streams() {
    let bytes = ww_self::compressed::bundle_bytes(&server::api_impl::WW_SELF_BYTES).unwrap();
    let api = ww_self::ApiBundleOwned::from_ww_bytes_owned(&bytes).unwrap();
    let local = FeedByPath::new(LocalFeed::default());
    let cx = &CallContext::local();
    for name in ["changes", "progress"] {
        let item = api.root.items.iter().find(|i| i.ident == name).unwrap();
        let refused = local
            .request(cx, &[item.id.0], PathOp::Open(vec![]))
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Unimplemented, "{name}");
    }
}
