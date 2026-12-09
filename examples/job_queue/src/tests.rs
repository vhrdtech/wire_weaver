//! The queue served to several clients at once: who asked, observing, streams, holds, the policy and the
//! listeners.

use crate::access::{AT_THE_PC, Question};
use crate::client::QueueClient;
use crate::serve::{self, MESSAGE_LEN_MAX};
use crate::*;
use job_queue_api::{QueueError, UserId};
use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use wire_weaver::authorize::{Denied, PayloadText, Resource, Verdict, from_fn};
use wire_weaver::call::ErrorKind;
use wire_weaver::{CallContext, Gid, Peer};
use wire_weaver_client::CallError;
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_server::in_process::InProcessListener;
use ww_self::Effects;

/// Waits for `f`, failing the test after 10 s instead of hanging it.
async fn soon<T>(what: &str, f: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), f)
        .await
        .unwrap_or_else(|_| panic!("{what} never came"))
}

fn user(uid: u32) -> Peer {
    Peer::Unix {
        uid: Uid(uid),
        gid: Gid(100),
        pid: None,
    }
}

fn pages(n: u16) -> Pages {
    Pages::bounded(n)
}

/// A stop signal: the server runs until the sender is dropped.
fn stop() -> (oneshot::Sender<()>, impl Future<Output = ()>) {
    let (tx, rx) = oneshot::channel::<()>();
    (tx, async move {
        let _ = rx.await;
    })
}

/// `queue` served on `path` to clients that all are `peer`.
fn serve_as(queue: &Arc<Queue>, path: &str, peer: Peer) -> oneshot::Sender<()> {
    tests_common::api!(crate::backend::api_impl).seed();
    let (stop, stopped) = stop();
    let listener = InProcessListener::new(path, MESSAGE_LEN_MAX).with_peer(peer);
    tokio::spawn(serve::serve_in_process(queue.clone(), listener, stopped));
    stop
}

async fn connect(path: &str) -> QueueClient {
    QueueClient::config(|c| {
        c.in_process_path(path.to_owned())
            .resolver(tests_common::resolver())
    })
    .connect()
    .await
    .expect("connect")
}

// --8<-- [start:two_users]
/// Two users share one queue: each sees themself, and only a job's owner cancels it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn book_output_two_users_share_one_queue() {
    let queue = Queue::new();
    let _ann = serve_as(&queue, "job_queue/ann", user(1000));
    let _bob = serve_as(&queue, "job_queue/bob", user(1001));
    let ann = connect("job_queue/ann").await;
    let bob = connect("job_queue/bob").await;

    let report = ann.submit("report".into(), pages(12)).call().await.unwrap();
    let photo = bob.submit("photo".into(), pages(1)).call().await.unwrap();
    let bob_cancels_ann = bob.cancel(report).call().await;
    let bob_cancels_his = bob.cancel(photo).call().await;
    let queued = ann.queued().call().await.unwrap();

    assert_eq!(ann.whoami().call().await.unwrap(), UserId(1000));
    assert_eq!(bob.whoami().call().await.unwrap(), UserId(1001));
    assert!(matches!(
        bob_cancels_ann,
        Err(CallError::Device(QueueError::NotYours))
    ));
    assert!(bob_cancels_his.is_ok());
    assert_eq!(queued.jobs.get(), 1);
    // --8<-- [end:two_users]
    book_outputs::check(
        "job_queue/two_users.txt",
        &format!(
            "ann submits report: {report:?}\nbob submits photo:  {photo:?}\n\
             bob cancels report: {:?}\nbob cancels photo:  Ok(())\nqueued: {queued:?}\n",
            QueueError::NotYours
        ),
    );
}

/// A write to `paused` by one client reaches another client's observer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pause_reaches_the_other_clients() {
    use wire_weaver_client::observe::on_change;
    let queue = Queue::new();
    let _stop = serve_as(&queue, "job_queue/observe", user(1000));
    let writer = connect("job_queue/observe").await;
    let watcher = connect("job_queue/observe").await;
    let mut paused = watcher
        .observe_paused(on_change(Duration::from_millis(1)))
        .subscribe()
        .await
        .unwrap();
    assert!(!soon("the first value", paused.recv()).await.unwrap().value);
    writer.write_paused(true).write().await.unwrap();
    assert!(
        soon("the written value", paused.recv())
            .await
            .unwrap()
            .value
    );
    assert_eq!(queue.print_next(), None, "paused");
}

/// Every client with `printed` open hears of every printed job.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn printed_jobs_reach_every_listener() {
    let queue = Queue::new();
    let _stop = serve_as(&queue, "job_queue/printed", user(1000));
    let clients = [
        connect("job_queue/printed").await,
        connect("job_queue/printed").await,
    ];
    let mut streams = vec![];
    for client in &clients {
        streams.push(client.printed().call().await.unwrap());
    }
    soon("two listeners", async {
        while queue.printed.subscribers() != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let job = clients[0]
        .submit("memo".into(), pages(2))
        .call()
        .await
        .unwrap();
    assert_eq!(queue.print_next(), Some(job));
    for stream in &mut streams {
        assert_eq!(soon("the printed job", stream.recv()).await.unwrap(), job);
    }
}

/// A hold ends with its client: `end` lets go of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hold_goes_with_its_client() {
    let queue = Queue::new();
    let _stop = serve_as(&queue, "job_queue/hold", user(1000));
    let holder = connect("job_queue/hold").await;
    holder.hold().call().await.unwrap();
    let job = holder
        .submit("draft".into(), pages(3))
        .call()
        .await
        .unwrap();
    assert_eq!(queue.print_next(), None, "held");
    drop(holder);
    soon("the hold to end", async {
        loop {
            if let Some(printed) = queue.print_next() {
                return assert_eq!(printed, job);
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

/// `queue` served with the policy to clients that all are `peer`; the person's questions come out of the receiver.
fn serve_authorized(
    queue: &Arc<Queue>,
    path: &str,
    peer: Peer,
) -> (oneshot::Sender<()>, mpsc::UnboundedReceiver<Question>) {
    tests_common::api!(crate::backend::api_impl).seed();
    let (stop, stopped) = stop();
    let (questions, asked) = mpsc::unbounded_channel();
    let listener = InProcessListener::new(path, MESSAGE_LEN_MAX).with_peer(peer);
    tokio::spawn(serve::serve_authorized(
        queue.clone(),
        listener,
        questions,
        stopped,
    ));
    (stop, asked)
}

/// A caller on the network only reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_network_only_reads() {
    let queue = Queue::new();
    let addr = "192.0.2.7:5000".parse().unwrap();
    let (_stop, _asked) = serve_authorized(&queue, "job_queue/network", Peer::Addr(addr));
    let client = connect("job_queue/network").await;
    assert_eq!(client.queued().call().await.unwrap().jobs.get(), 0);
    assert!(!client.read_paused().read().await.unwrap());
    let denied = client
        .submit("x".into(), pages(1))
        .call()
        .await
        .unwrap_err();
    assert_eq!(denied.call_kind(), ErrorKind::Denied);
    let denied = client.write_paused(true).write().await.unwrap_err();
    assert_eq!(denied.call_kind(), ErrorKind::Denied);
    assert_eq!(denied.deny_reason(), Some("only reads over the network"));
}

// --8<-- [start:approval]
/// Clearing the queue waits for the person at the PC: a no is `Denied` with the hook's reason, a yes clears it for
/// the person who approved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn book_output_clearing_waits_for_the_person() {
    let queue = Queue::new();
    let (_stop, mut asked) = serve_authorized(&queue, "job_queue/clear", user(1000));
    let client = connect("job_queue/clear").await;
    let other = connect("job_queue/clear").await;
    client
        .submit("report".into(), pages(12))
        .call()
        .await
        .unwrap();
    let mut seen = vec![];
    for approve in [false, true] {
        let person = async {
            let question = soon("the question", asked.recv()).await.unwrap();
            // the question is open: it holds this client's later calls, not the other clients'
            assert_eq!(other.queued().call().await.unwrap().jobs.get(), 1);
            seen.push(format!("{} -> {approve}", question.text));
            question.answer.send(approve).unwrap();
        };
        let (cleared, ()) = tokio::join!(client.clear().call(), person);
        match cleared {
            Err(denied) => {
                assert_eq!(denied.call_kind(), ErrorKind::Denied);
                seen.push(format!("  {}", denied.deny_reason().unwrap_or("-")));
            }
            Ok(()) => seen.push(format!("  cleared for {:?}", queue.cleared_by())),
        }
    }
    assert_eq!(queue.queued().jobs.get(), 0);
    assert_eq!(queue.cleared_by(), Some(AT_THE_PC));
    // --8<-- [end:approval]
    book_outputs::check("job_queue/approval.txt", &(seen.join("\n") + "\n"));
}

// --8<-- [start:arguments]
/// A hook that writes down what each edit carries, read by the API's model: a call's arguments, a property's new
/// value. A payload it can't read is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn book_output_the_hook_reads_the_arguments() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let written = log.clone();
    let hook = from_fn(move |_: &CallContext, resource: &Resource<'_>| {
        if !resource.effects().contains(Effects::EDIT) {
            return Verdict::Allow;
        }
        let item = resource.item().map_or("?", |step| step.ident);
        let carries = match resource.payload_text(48) {
            Ok(Some(PayloadText { text, cut: false })) => text,
            Ok(Some(PayloadText { text, cut: true })) => text + "...",
            Ok(None) => String::new(),
            Err(_) => return Verdict::Deny(Denied::new()),
        };
        written.lock().unwrap().push(format!("{item} {carries}"));
        Verdict::Allow
    });
    // --8<-- [end:arguments]
    tests_common::api!(crate::backend::api_impl).seed();
    let (_stop, stopped) = stop();
    let listener =
        InProcessListener::new("job_queue/arguments", MESSAGE_LEN_MAX).with_peer(user(1000));
    let queue = Queue::new();
    tokio::spawn(async move {
        wire_weaver_server::Server::new(TokioClock::new())
            .authorize(hook, Some(crate::backend::api_model()))
            .serve(
                crate::backend::link(),
                listener,
                serve::make(queue),
                stopped,
            )
            .await
    });
    let client = connect("job_queue/arguments").await;
    client
        .submit("report".into(), pages(12))
        .call()
        .await
        .unwrap();
    let long = "the quarterly report with every appendix".to_owned();
    client.submit(long, pages(140)).call().await.unwrap();
    client.write_paused(true).write().await.unwrap();
    let log = log.lock().unwrap().join("\n") + "\n";
    book_outputs::check("job_queue/arguments.txt", &log);
}

/// Connections as tasks serve as `serve` does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connections_as_tasks() {
    tests_common::api!(crate::backend::api_impl).seed();
    let queue = Queue::new();
    let (_stop, stopped) = stop();
    let listener = InProcessListener::new("job_queue/tasks", MESSAGE_LEN_MAX).with_peer(user(1000));
    tokio::spawn(serve::serve_as_tasks(queue.clone(), listener, stopped));
    let a = connect("job_queue/tasks").await;
    let b = connect("job_queue/tasks").await;
    a.submit("a".into(), pages(1)).call().await.unwrap();
    b.submit("b".into(), pages(2)).call().await.unwrap();
    assert_eq!(queue.queued().pages.get(), 3);
}

/// A program of this user on a local socket is served with its process.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_on_the_local_socket() {
    tests_common::api!(crate::backend::api_impl).seed();
    let dir = std::env::temp_dir().join(format!("ww-job-queue-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("queue.sock");
    let queue = Queue::new();
    let (_stop, stopped) = stop();
    let serving = path.clone();
    tokio::spawn(async move { serve::serve_local_socket(queue, &serving, stopped).await });
    let client = soon("the socket", async {
        loop {
            let path = path.to_str().unwrap().to_owned();
            let connect = QueueClient::config(|c| {
                c.ipc_path(path.clone()).resolver(tests_common::resolver())
            })
            .connect();
            match connect.await {
                Ok(client) => return client,
                Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    })
    .await;
    assert_ne!(
        client.whoami().call().await.unwrap(),
        UserId(0),
        "a Unix peer"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A TCP client the program accepted itself is served with the address it came from.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_the_program_accepted() {
    tests_common::api!(crate::backend::api_impl).seed();
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap().to_string();
    let queue = Queue::new();
    let (_stop, stopped) = stop();
    tokio::spawn(serve::serve_handed_in(queue.clone(), socket, stopped));
    let client = QueueClient::config(|c| c.tcp(addr.clone()).resolver(tests_common::resolver()))
        .connect()
        .await
        .expect("connect");
    client.submit("memo".into(), pages(4)).call().await.unwrap();
    // no user on the network: the job is nobody's
    assert_eq!(client.whoami().call().await.unwrap(), UserId(0));
    assert_eq!(queue.queued().pages.get(), 4);
}
