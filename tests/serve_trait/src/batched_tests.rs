use crate::batched::{LocalBatched, SESSION, client, server};
use futures_lite::StreamExt;
use std::sync::Arc;
use std::time::Duration;
use streams_batched_api::{Batched, BatchedByPath, BatchedDyn, Frame, Sample, SampleError};
use tokio::sync::oneshot;
use tokio::time::Instant;
use wire_weaver::CallContext;
use wire_weaver::by_path::{ByPath, PathOp};
use wire_weaver::call::ItemStream;
use wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned;
use wire_weaver::stream::{Cursor, Positioned, Run, Timed};
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_server::batch::BatchLimits;
use wire_weaver_server::in_process::InProcessListener;
use wire_weaver_server::{Connection, Server};
use ww_self::ApiBundleOwned;
use ww_self::compressed::bundle_bytes;
use ww_si::origins::{DeviceMicros, DeviceMillis};

/// The max age a host gets without asking: what seals a batch that doesn't fill.
const MAX_AGE: Duration = Duration::from_millis(100);

/// `batched` served on `path` until the sender is dropped, its batches sealed as `limits` say, and a client
/// connected to it.
async fn served(
    path: &str,
    batched: Arc<LocalBatched>,
    limits: BatchLimits,
) -> (client::Client, oneshot::Sender<()>) {
    tests_common::api!(server::api_impl).seed();
    let listener = InProcessListener::new(path, server::MESSAGE_LEN);
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let make =
            move |connection: &Connection| server::Server::new(batched.clone(), connection, limits);
        Server::new(TokioClock::new())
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

fn us(t: u64) -> DeviceMicros<u64> {
    DeviceMicros::from_raw(t)
}

/// The next item of `items` and when it came.
async fn next_at<T>(items: &mut ItemStream<T>) -> (T, Instant) {
    let item = items.next().await.expect("an item").expect("no error");
    (item, Instant::now())
}

/// What a positioned item says: the session's start, an item's position, run, time and value, the end of the
/// backfill.
#[derive(Debug, PartialEq)]
enum Seen<T, Tf> {
    Session {
        live_from: u64,
        resume_from: Option<u64>,
    },
    Item(u64, Run, Option<Tf>, T),
    BackfillDone,
}

async fn next<T: std::fmt::Debug, Tf: std::fmt::Debug>(
    items: &mut ItemStream<Positioned<T, Tf>>,
) -> Seen<T, Tf> {
    match items.next().await.expect("an item").expect("no error") {
        Positioned::Session(session) => Seen::Session {
            live_from: session.live_from,
            resume_from: session.resume_from,
        },
        Positioned::Item {
            pos, run, t, value, ..
        } => Seen::Item(pos, run, t, value),
        Positioned::BackfillDone => Seen::BackfillDone,
        other => panic!("unexpected {other:?}"),
    }
}

fn sample(value: i32) -> Sample {
    Sample { value }
}

// --8<-- [start:sealed_by_age]
#[tokio::test(start_paused = true)]
async fn items_under_max_age_apart_come_as_one_batch_sealed_by_its_age() {
    let batched = Arc::new(LocalBatched::default());
    let (client, _stop) = served(
        "serve_trait/batched_age",
        batched.clone(),
        BatchLimits::DEFAULT,
    )
    .await;
    let mut items = Batched::plain(&client, &cx()).await.expect("opened");
    let start = Instant::now();
    // 0, 30, 60 and 90 ms after the open
    for i in 0..4 {
        if i > 0 {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        batched.push_sample(us(1_000 + 30_000 * i), i32::try_from(i).expect("small"));
    }
    for i in 0..4 {
        let (item, at) = next_at(&mut items).await;
        assert_eq!(
            item,
            Timed::new(
                us(1_000 + 30_000 * i),
                sample(i32::try_from(i).expect("small"))
            ),
            "item {i}"
        );
        // all in the batch the first item opened, sent when it got as old as the max age
        assert_eq!(at - start, MAX_AGE, "item {i} came at the batch's age");
    }
}
// --8<-- [end:sealed_by_age]

#[tokio::test(start_paused = true)]
async fn a_full_batch_goes_out_at_once_and_the_rest_at_its_age() {
    let batched = Arc::new(LocalBatched::default());
    let limits = BatchLimits::new(3, BatchLimits::DEFAULT.max_age);
    let (client, _stop) = served("serve_trait/batched_full", batched.clone(), limits).await;
    let mut items = Batched::plain(&client, &cx()).await.expect("opened");
    let start = Instant::now();
    for i in 0..4 {
        batched.push_sample(us(10 * i), i32::try_from(i).expect("small"));
    }
    for i in 0..4 {
        let (item, at) = next_at(&mut items).await;
        assert_eq!(item.value, sample(i), "item {i}");
        let expected = if i < 3 { Duration::ZERO } else { MAX_AGE };
        assert_eq!(at - start, expected, "item {i}");
    }
}

#[tokio::test(start_paused = true)]
async fn counted_items_come_with_their_positions_and_times() {
    let batched = Arc::new(LocalBatched::default());
    batched.push_sample(us(5), 100);
    let (client, _stop) = served(
        "serve_trait/batched_counted",
        batched.clone(),
        BatchLimits::DEFAULT,
    )
    .await;
    let mut items = Batched::counted(&client, &cx()).await.expect("opened");
    assert_eq!(
        next(&mut items).await,
        Seen::Session {
            live_from: 1,
            resume_from: None
        }
    );
    for i in 1..4 {
        batched.push_sample(us(1_000 * i), i32::try_from(i).expect("small"));
    }
    for i in 1..4 {
        assert_eq!(
            next(&mut items).await,
            Seen::Item(
                i,
                Run::Live,
                Some(us(1_000 * i)),
                sample(i32::try_from(i).expect("small"))
            )
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_counted_batched_stream_resumes_from_its_cursor() {
    let batched = Arc::new(LocalBatched::default());
    let (client, _stop) = served(
        "serve_trait/batched_resume",
        batched.clone(),
        BatchLimits::DEFAULT,
    )
    .await;
    let mut items = Batched::counted(&client, &cx()).await.expect("opened");
    assert!(matches!(
        next(&mut items).await,
        Seen::Session { live_from: 0, .. }
    ));
    for i in 0..3 {
        batched.push_sample(us(i), i32::try_from(i).expect("small"));
    }
    for i in 0..3 {
        assert!(matches!(next(&mut items).await, Seen::Item(pos, ..) if pos == i));
    }
    drop(items);
    let cursor = Cursor {
        session: SESSION,
        pos: 1,
    };
    let mut items = Batched::counted_resume(&client, &cx(), cursor)
        .await
        .expect("resumed");
    assert_eq!(
        next(&mut items).await,
        Seen::Session {
            live_from: 3,
            resume_from: Some(1)
        }
    );
    assert_eq!(
        next(&mut items).await,
        Seen::Item(1, Run::Backfill, Some(us(1)), sample(1))
    );
    assert_eq!(
        next(&mut items).await,
        Seen::Item(2, Run::Backfill, Some(us(2)), sample(2))
    );
    assert_eq!(next(&mut items).await, Seen::BackfillDone);
    batched.push_sample(us(3), 3);
    assert_eq!(
        next(&mut items).await,
        Seen::Item(3, Run::Live, Some(us(3)), sample(3))
    );
}

#[tokio::test(start_paused = true)]
async fn a_reliable_batched_stream_takes_its_argument_and_refuses_a_zero_gain() {
    let batched = Arc::new(LocalBatched::default());
    let (client, _stop) = served(
        "serve_trait/batched_reliable",
        batched.clone(),
        BatchLimits::DEFAULT,
    )
    .await;
    let refused = Batched::reliable(&client, &cx(), 0)
        .await
        .expect("answered");
    assert!(
        matches!(refused, Err(SampleError::ZeroGain)),
        "{:?}",
        refused.map(|_| ())
    );
    let ((), mut items) = Batched::reliable(&client, &cx(), 3)
        .await
        .expect("answered")
        .expect("opened");
    assert!(matches!(next(&mut items).await, Seen::Session { .. }));
    batched.push_sample(us(7), 2);
    assert_eq!(
        next(&mut items).await,
        Seen::Item(0, Run::Live, Some(us(7)), sample(6))
    );
}

#[tokio::test(start_paused = true)]
async fn untimed_frames_come_with_positions_and_no_time() {
    let batched = Arc::new(LocalBatched::default());
    let (client, _stop) = served(
        "serve_trait/batched_frames",
        batched.clone(),
        BatchLimits::DEFAULT,
    )
    .await;
    let mut items = Batched::frames(&client, &cx()).await.expect("opened");
    assert!(matches!(next(&mut items).await, Seen::Session { .. }));
    let frames = [
        Frame {
            number: 9,
            ok: true,
        },
        Frame {
            number: 4,
            ok: false,
        },
    ];
    for frame in frames {
        batched.push_frame(frame);
    }
    for (pos, frame) in frames.into_iter().enumerate() {
        assert_eq!(
            next(&mut items).await,
            Seen::Item(pos as u64, Run::Live, None, frame)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_stream_timed_in_ms_keeps_its_times() {
    let batched = Arc::new(LocalBatched::default());
    let (client, _stop) = served(
        "serve_trait/batched_slow",
        batched.clone(),
        BatchLimits::DEFAULT,
    )
    .await;
    let mut items = Batched::slow(&client, &cx()).await.expect("opened");
    Batched::produce_slow(&client, &cx(), 3, DeviceMillis::from_raw(40_000))
        .await
        .expect("produced");
    for i in 0..3 {
        let (item, _) = next_at(&mut items).await;
        assert_eq!(
            item,
            Timed::new(
                DeviceMillis::from_raw(40_000 + i),
                sample(i32::try_from(i).expect("small"))
            )
        );
    }
}

/// The path of the item `name` of the API.
fn path(name: &str) -> [u32; 1] {
    let bytes = bundle_bytes(&server::api_impl::WW_SELF_BYTES).expect("unpacks");
    let api = ApiBundleOwned::from_ww_bytes_owned(&bytes).expect("decodes");
    let mut items = api.root.items.iter();
    [items.find(|i| i.ident == name).expect("an item").id.0]
}

/// What an item by path says, its value decoded as `T`.
#[derive(Debug, PartialEq)]
enum Entry<T> {
    Session,
    Item(u64, T),
    Gap { at: u64, units: u64 },
}

async fn next_entry<T: DeserializeShrinkWrapOwned>(
    items: &mut ItemStream<Positioned<Vec<u8>>>,
) -> Entry<T> {
    match items.next().await.expect("an item").expect("no error") {
        Positioned::Session(_) => Entry::Session,
        Positioned::Item {
            pos,
            t: None,
            value,
            ..
        } => Entry::Item(pos, T::from_ww_bytes_owned(&value).expect("decodes")),
        Positioned::Gap { at, units, .. } => Entry::Gap { at, units },
        other => panic!("unexpected {other:?}"),
    }
}

/// Batched streams by path give each entry on its own, a timed one as its `Timed` value: 0 and 1, a lost sample,
/// 3, one batch over the wire.
async fn entries_by_path(over: &impl ByPath, batched: &LocalBatched) {
    let cx = cx();
    let (plain, counted) = (path("plain"), path("counted"));
    let plain = over.request(&cx, &plain, PathOp::Open(vec![])).await;
    let mut plain = plain.expect("opened").into_stream().expect("a stream");
    let counted = over.request(&cx, &counted, PathOp::Open(vec![])).await;
    let counted = counted.expect("opened");
    let mut counted = counted.into_positioned().expect("positioned");
    assert_eq!(
        next_entry::<Timed<Sample, DeviceMicros<u64>>>(&mut counted).await,
        Entry::Session
    );
    batched.push_sample(us(10), 0);
    batched.push_sample(us(20), 1);
    batched.lose_sample();
    batched.push_sample(us(40), 3);
    for (t, value) in [(10, 0), (20, 1), (40, 3)] {
        let bytes = plain.next().await.expect("an item").expect("no error");
        let item =
            Timed::<Sample, DeviceMicros<u64>>::from_ww_bytes_owned(&bytes).expect("decodes");
        assert_eq!(item, Timed::new(us(t), sample(value)));
    }
    let item = |pos, t, value| Entry::Item(pos, Timed::new(us(t), sample(value)));
    let expected = [
        item(0, 10, 0),
        item(1, 20, 1),
        Entry::Gap { at: 2, units: 1 },
        item(3, 40, 3),
    ];
    for expected in expected {
        assert_eq!(next_entry(&mut counted).await, expected);
    }
}

/// By path a batched stream gives the entries of its batches one by one, each with its time, plain and counted,
/// locally and over the wire (CLT-89).
#[tokio::test(start_paused = true)]
async fn batched_streams_by_path_give_each_entry_with_its_time() {
    let batched = Arc::new(LocalBatched::default());
    let local: Arc<dyn BatchedDyn> = batched.clone();
    entries_by_path(&BatchedByPath::new(local), &batched).await;

    let batched = Arc::new(LocalBatched::default());
    let (client, _stop) = served(
        "serve_trait/batched_path",
        batched.clone(),
        BatchLimits::DEFAULT,
    )
    .await;
    entries_by_path(&client.cmd, &batched).await;
}

/// By path an untimed batched stream gives its entries as they are, and resumes from its cursor (CLT-89).
#[tokio::test(start_paused = true)]
async fn an_untimed_batched_stream_by_path_resumes() {
    let batched = Arc::new(LocalBatched::default());
    let (client, _stop) = served(
        "serve_trait/batched_path_frames",
        batched.clone(),
        BatchLimits::DEFAULT,
    )
    .await;
    let local: Arc<dyn BatchedDyn> = batched.clone();
    let local = BatchedByPath::new(local);
    let frames = [
        Frame {
            number: 9,
            ok: true,
        },
        Frame {
            number: 4,
            ok: false,
        },
    ];
    for frame in frames {
        batched.push_frame(frame);
    }
    let cursor = Cursor {
        session: SESSION,
        pos: 0,
    };
    let backends: [&dyn ByPath; 2] = [&local, &client.cmd];
    for over in backends {
        let cx = cx();
        let resumed = over
            .request(&cx, &path("frames"), PathOp::Resume(cursor))
            .await;
        let mut items = resumed
            .expect("resumed")
            .into_positioned()
            .expect("positioned");
        assert_eq!(next_entry::<Frame>(&mut items).await, Entry::Session);
        for (pos, frame) in frames.into_iter().enumerate() {
            assert_eq!(next_entry(&mut items).await, Entry::Item(pos as u64, frame));
        }
    }
}
