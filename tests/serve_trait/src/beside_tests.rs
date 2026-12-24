//! A credit sink's items and a reliable stream's Ack, Query and Resend beside a call that waits (SRV-116): the sink
//! and the stream go on, in both forms, asked of the hook and within the server's limits.

use crate::flood::{Service, WAIT, block, client::Client};
use crate::flood_tests::{Form, SETTLED, SMALL_WINDOW, flooded_by};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;
use wire_weaver::CallContext;
use wire_weaver::authorize::{Access, Denied, Pending, Resource, Verdict, from_fn};
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver_client::Sink;
use wire_weaver_server::Limits;

/// Bytes uploaded, many times the credit a sink's session gives.
const UPLOAD_LEN: usize = 1024 * 1024;

/// Bytes of one item uploaded.
const CHUNK_LEN: usize = 1024;

/// Blocks read, many windows of [SMALL_WINDOW].
const BLOCKS: u64 = 512;

/// The most the paused clock moves while the sink and the stream run: a lost Ack's Query comes after half a second,
/// so none of them waited for one.
const AT_FULL_RATE: Duration = Duration::from_millis(400);

/// The path of `blocks`.
const BLOCKS_PATH: &[u32] = &[0];

/// The path of `upload`.
const UPLOAD_PATH: &[u32] = &[4];

/// Longer than [WAIT].
const PATIENT: Duration = Duration::from_secs(600);

/// Bytes whose order shows.
fn upload() -> Vec<u8> {
    (0..UPLOAD_LEN).map(|i| (i % 251) as u8).collect()
}

/// `upload` with its session, which would start with the first item otherwise.
async fn opened_sink(client: &Client) -> Sink<TailBytesOwned> {
    let mut sink = client.upload().await.expect("a sink");
    sink.open().await.expect("opens");
    sink
}

async fn waiting_call(client: &Client) {
    let call = client.wait().with_timeout(PATIENT);
    call.call().await.expect("the waiting call");
}

/// Beside a call that waits for a minute the sink takes data, the stream goes on past its window, both without a
/// pause, and further calls are answered.
async fn all_go_on_beside_a_waiting_call(client: &Client, service: &Service) {
    let open = client.blocks().window(SMALL_WINDOW);
    let mut blocks = open.call().await.expect("opens");
    let mut sink = opened_sink(client).await;
    let start = Instant::now();
    let bytes = upload();
    let uploading = async {
        for chunk in bytes.chunks(CHUNK_LEN) {
            sink.send_bytes(chunk).await.expect("credit");
        }
        sink.flush().await.expect("accepted");
    };
    let reading = async {
        for pos in 0..BLOCKS {
            assert_eq!(blocks.recv().await.expect("a block"), block(pos));
        }
    };
    let beside = async {
        tokio::join!(uploading, reading);
        client.ping().call().await.expect("a second call");
        let took = start.elapsed();
        assert!(took < AT_FULL_RATE, "took {took:?} beside a waiting call");
    };
    tokio::join!(waiting_call(client), beside);
    assert!(start.elapsed() >= WAIT, "the call waited");
    assert!(service.uploaded() == bytes, "every byte, in order");
}

#[tokio::test(start_paused = true)]
async fn sinks_and_streams_go_on_beside_a_waiting_call() {
    let path = "beside/call";
    flooded_by(Form::Send, path, |s| s, all_go_on_beside_a_waiting_call).await;
}

#[tokio::test(start_paused = true)]
async fn sinks_and_streams_of_a_local_server_go_on_beside_a_waiting_call() {
    let path = "beside/call_local";
    flooded_by(Form::Local, path, |s| s, all_go_on_beside_a_waiting_call).await;
}

/// With as many calls as a connection may run, a sink still goes on and a further call waits for its turn.
#[tokio::test(start_paused = true)]
async fn a_sink_goes_on_past_calls_that_have_no_room() {
    let set = |server: wire_weaver_server::Server<_>| {
        server.limits(Limits {
            calls_max: 1,
            ..Limits::default()
        })
    };
    let test = async |client: &Client, service: &Service| {
        let mut sink = opened_sink(client).await;
        let start = Instant::now();
        let second = async {
            let ping = client.ping().with_timeout(PATIENT);
            ping.call().await.expect("a call");
            assert!(start.elapsed() >= WAIT, "two calls ran at once");
        };
        let bytes = upload();
        let uploading = async {
            // behind the call that has no room
            tokio::time::sleep(Duration::from_millis(100)).await;
            for chunk in bytes.chunks(CHUNK_LEN) {
                sink.send_bytes(chunk).await.expect("credit");
            }
            sink.flush().await.expect("accepted");
            assert!(start.elapsed() < WAIT, "waited for the call");
        };
        tokio::join!(waiting_call(client), second, uploading);
        assert!(service.uploaded() == bytes, "every byte, in order");
    };
    flooded_by(Form::Send, "beside/full", set, test).await;
}

/// A request that runs alone and came first holds a sink's items, as it holds every request after it.
#[tokio::test(start_paused = true)]
async fn an_earlier_request_that_runs_alone_holds_a_sinks_items() {
    let test = async |client: &Client, service: &Service| {
        let mut sink = opened_sink(client).await;
        let opening = async {
            let open = client.readings().with_timeout(PATIENT);
            open.call().await.expect("opens");
        };
        let uploading = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            sink.send_bytes(&[7]).await.expect("credit");
            tokio::time::sleep(SETTLED).await;
            assert!(service.uploaded().is_empty(), "passed the open before it");
            tokio::time::sleep(WAIT).await;
            assert_eq!(service.uploaded(), [7]);
        };
        tokio::join!(waiting_call(client), opening, uploading);
    };
    flooded_by(Form::Send, "beside/alone", |s| s, test).await;
}

/// The hook is asked for every item and every Ack, one at a time: while its answer to an item is pending nothing
/// that came later runs, so a client gets no more served at once than before. An item it denies isn't written.
#[tokio::test(start_paused = true)]
async fn the_hook_sees_items_and_acks_beside_a_call() {
    /// How long the hook takes for an item.
    const ASKING: Duration = Duration::from_millis(1);
    /// The first byte of an item the hook denies.
    const DENIED: u8 = 200;
    #[derive(Default)]
    struct Asked {
        /// The first byte of each item asked for.
        items: Mutex<Vec<u8>>,
        sidebands: AtomicUsize,
        asking: AtomicUsize,
    }
    let asked = Arc::new(Asked::default());
    let seen = asked.clone();
    let hook = from_fn(move |_: &CallContext, resource: &Resource<'_>| {
        match (resource.access, resource.path) {
            (Access::Write, Some(UPLOAD_PATH)) => {
                let payload = resource.payload.expect("an item carries bytes");
                let first = payload.bytes().expect("bytes")[0];
                asked.items.lock().unwrap().push(first);
                let before = asked.asking.fetch_add(1, Ordering::Relaxed);
                assert_eq!(before, 0, "two items asked for at once");
                let asked = asked.clone();
                Verdict::Pending(Pending::new(async move {
                    tokio::time::sleep(ASKING).await;
                    asked.asking.fetch_sub(1, Ordering::Relaxed);
                    if first == DENIED {
                        Err(Denied::new())
                    } else {
                        Ok(())
                    }
                }))
            }
            (Access::Stream, Some(BLOCKS_PATH)) => {
                asked.sidebands.fetch_add(1, Ordering::Relaxed);
                Verdict::Allow
            }
            _ => Verdict::Allow,
        }
    });
    let set = move |server: wire_weaver_server::Server<_>| server.authorize(hook, None);
    let test = async |client: &Client, service: &Service| {
        let open = client.blocks().window(SMALL_WINDOW);
        let mut blocks = open.call().await.expect("opens");
        let mut sink = opened_sink(client).await;
        let opened = seen.sidebands.load(Ordering::Relaxed);
        let start = Instant::now();
        let beside = async {
            for pos in 0..BLOCKS {
                assert_eq!(blocks.recv().await.expect("a block"), block(pos));
            }
            let windows = BLOCKS as usize * crate::flood::BLOCK_DATA_LEN / SMALL_WINDOW as usize;
            let acks = seen.sidebands.load(Ordering::Relaxed) - opened;
            // each window but the last needs an Ack to go on
            assert!(acks >= windows - 1, "{acks} Acks asked for");
            for n in 0..100 {
                sink.send_bytes(&[n]).await.expect("credit");
            }
            sink.flush().await.expect("accepted");
            let items: Vec<u8> = (0..100).collect();
            assert_eq!(*seen.items.lock().unwrap(), items);
            assert_eq!(service.uploaded(), items);
            sink.send_bytes(&[DENIED]).await.expect("credit");
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(seen.items.lock().unwrap().last(), Some(&DENIED));
            assert_eq!(service.uploaded(), items, "a denied item was written");
            assert!(start.elapsed() < WAIT, "waited for the call");
        };
        tokio::join!(waiting_call(client), beside);
    };
    flooded_by(Form::Send, "beside/hook", set, test).await;
}
