//! The call site against every kind of [DoorLock]: a local struct, the client of a served lock, trait objects of
//! both; the policy by peer; and the book's output of the visit.

use super::*;
use std::sync::Arc;
use tokio::sync::oneshot;
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_server::in_process::InProcessListener;
use wire_weaver_server::{Connection, Server};

fn expected(name: &str) -> Report {
    Report {
        wrong_code: true,
        front_opened: true,
        refused_while_locked: true,
        no_such_door: true,
        status: StatusOwned {
            name: name.to_owned(),
            locked: true,
            auto_lock: AutoLock::bounded(30),
        },
        events: vec![LockEvent::WrongCode, LockEvent::Unlocked, LockEvent::Locked],
    }
}

/// `report` as the book shows it: one line per field.
fn show(who: &str, report: &Report) -> String {
    let Report {
        wrong_code,
        front_opened,
        refused_while_locked,
        no_such_door,
        status,
        events,
    } = report;
    format!(
        "{who}:\n  wrong code refused:   {wrong_code}\n  front door opened:    {front_opened}\n  \
         refused while locked: {refused_while_locked}\n  no door 2:            {no_such_door}\n  \
         status: {status:?}\n  events: {events:?}\n"
    )
}

/// A lock served on `path` until the returned sender is dropped.
fn serve(path: &str) -> oneshot::Sender<()> {
    serve_on(InProcessListener::new(path, 4096))
}

// --8<-- [start:serve]
/// A lock served on `listener` until the returned sender is dropped: one shared lock, a server per connection.
fn serve_on(listener: InProcessListener) -> oneshot::Sender<()> {
    tests_common::api!(server::api_impl).seed();
    let lock = Arc::new(LocalDoorLock::new("served"));
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let make = move |c: &Connection| server::DoorLockServer::new(lock.clone(), c);
        let shutdown = async {
            let _ = stopped.await;
        };
        Server::new(TokioClock::new())
            .serve(server::link_config(), listener, make, shutdown)
            .await
            .expect("serve");
    });
    stop
}
// --8<-- [end:serve]

async fn connect(path: &str) -> client::DoorLockClient {
    client::DoorLockClient::config(|c| {
        c.in_process_path(path.to_owned())
            .resolver(tests_common::resolver())
    })
    .connect()
    .await
    .expect("connect")
}

// --8<-- [start:both]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn book_output_one_call_site_local_and_remote() {
    let cx = CallContext::local();
    let local = visit(&LocalDoorLock::new("local"), &cx).await.unwrap();

    let _stop = serve("door_lock/both");
    let client = connect("door_lock/both").await;
    let remote = visit(&client, &cx).await.unwrap();

    assert_eq!(local, expected("local"));
    assert_eq!(remote, expected("served"));
    book_outputs::check(
        "door_lock/visit.txt",
        &format!("{}{}", show("local", &local), show("remote", &remote)),
    );
}
// --8<-- [end:both]

/// Picked at run time: a trait object of either kind goes through the same call site.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_call_site_on_trait_objects() {
    let local = pick(None);
    assert_eq!(
        visit(&local, &CallContext::local()).await.unwrap(),
        expected("local")
    );

    let _stop = serve("door_lock/dyn");
    let remote = pick(Some(connect("door_lock/dyn").await));
    assert_eq!(
        visit(&remote, &CallContext::local()).await.unwrap(),
        expected("served")
    );
}

/// A generic caller can run on another task: the trait's futures are `Send`.
async fn lock_on_a_task<L: DoorLock + 'static>(lock: Arc<L>) {
    tokio::spawn(async move { lock_now(&*lock).await.unwrap() })
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn futures_are_send() {
    lock_on_a_task(Arc::new(LocalDoorLock::new("local"))).await;
    let _stop = serve("door_lock/send");
    lock_on_a_task(Arc::new(connect("door_lock/send").await)).await;
}

#[tokio::test]
async fn try_unlock_sorts_the_errors() {
    let lock = LocalDoorLock::new("local");
    let cx = CallContext::local();
    assert_eq!(
        try_unlock(&lock, &cx, PinCode(1)).await.unwrap(),
        Outcome::WrongCode
    );
    assert_eq!(
        try_unlock(&lock, &cx, CODE).await.unwrap(),
        Outcome::Unlocked
    );
    let addr = "192.0.2.1:4000".parse().unwrap();
    let remote = CallContext::new(7).with_peer(Peer::Addr(addr));
    let err = try_unlock(&lock, &remote, CODE).await.unwrap_err();
    assert_eq!(err.kind(), Some(ErrorKind::Denied));
}

/// The served lock's policy reads the peer the server forwards: a client on the network may not unlock, and its
/// call answers `Denied`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_peer_reaches_the_service() {
    let addr = "192.0.2.1:4000".parse().unwrap();
    let _stop =
        serve_on(InProcessListener::new("door_lock/peer", 4096).with_peer(Peer::Addr(addr)));
    let client = connect("door_lock/peer").await;
    let cx = CallContext::local();
    let err = DoorLock::unlock(&client, &cx, CODE).await.unwrap_err();
    assert_eq!(err.kind(), Some(ErrorKind::Denied));
    assert!(DoorLock::status(&client, &cx).await.unwrap().locked);
}

/// `DoorLockPromises`, run on a tokio runtime, for an immediate mode UI (CLT-102): no client, no server; a door
/// through the sub-client of the level `door[]`.
#[test]
fn promises_over_a_local_lock() {
    use door_lock_api::DoorLockPromises;
    use im_promise::{Runtime, Settings, Wake};

    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let (woken_tx, woken_rx) = std::sync::mpsc::sync_channel(8);
    // wake: Wake::egui(ctx) asks for a frame; this test wakes a channel instead
    let wake = Wake::from_fn(move || {
        woken_tx.try_send(()).ok();
    });
    // --8<-- [start:promise_client]
    let locks = DoorLockPromises::new(
        Arc::new(LocalDoorLock::new("local")),
        Runtime::tokio(rt.handle().clone(), wake, Settings::default()),
        CallContext::local(), // the caller's context: every call of these promises runs in it
    );
    let mut unlocking = locks.unlock(CODE);
    // --8<-- [end:promise_client]
    woken_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the answer wakes");
    // --8<-- [start:promise_client_ready]
    // each frame:
    if let Some(unlocked) = unlocking.take() {
        assert!(unlocked.is_ok());
    }
    // the nested level `door[]` is a client of its own, here for door 0
    let mut opening = locks.door(0).open();
    // --8<-- [end:promise_client_ready]
    woken_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the answer wakes");
    assert!(
        opening.take().expect("answered").is_ok(),
        "the lock is unlocked"
    );
}

/// Only [DoorLock] in scope here: with `DoorLockDyn` too, the calls are ambiguous.
mod policy {
    use crate::{CODE, LocalDoorLock};
    use door_lock_api::DoorLock;
    use wire_weaver::call::ErrorKind;
    use wire_weaver::{CallContext, Peer};

    /// A local implementation decides by who asked: the same `CallContext` a server forwards with `cx.call()`.
    #[tokio::test]
    async fn policy_reads_the_peer() {
        let lock = LocalDoorLock::new("local");
        let addr = "192.0.2.1:4000".parse().unwrap();
        let remote = CallContext::new(7).with_peer(Peer::Addr(addr));
        let err = lock.unlock(&remote, CODE).await.unwrap_err();
        assert_eq!(err.kind(), Some(ErrorKind::Denied));
        assert!(lock.status(&remote).await.unwrap().locked);
        lock.unlock(&CallContext::local(), CODE).await.unwrap();
        assert!(!lock.status(&CallContext::local()).await.unwrap().locked);
    }
}

/// One hook in front of the local lock: reads pass, everything else is denied before the lock sees it.
mod authorized {
    use crate::{CODE, LocalDoorLock};
    use door_lock_api::DoorLock;
    use std::sync::Arc;
    use wire_weaver::CallContext;
    use wire_weaver::authorize::{Access, Authorized, Denied, Resource, from_fn};
    use wire_weaver::call::ErrorKind;

    #[tokio::test]
    async fn the_hook_guards_local_calls() {
        // --8<-- [start:authorized]
        let reads_only = Arc::new(from_fn(|_: &CallContext, resource: &Resource<'_>| {
            if resource.access == Access::Read || resource.effects().is_read() {
                Ok(())
            } else {
                Err(Denied::new())
            }
        }));
        let lock = Authorized::new(LocalDoorLock::new("guarded"), reads_only.clone());
        let cx = CallContext::local();
        // `status` is `#[effect(read)]`: it runs
        assert!(lock.status(&cx).await.unwrap().locked);
        // `unlock` is `#[effect(edit)]`: denied, and the lock never runs it
        let denied = lock.unlock(&cx, CODE).await.unwrap_err();
        assert_eq!(denied.kind(), Some(ErrorKind::Denied));
        // --8<-- [end:authorized]
        assert!(lock.inner().status(&cx).await.unwrap().locked);
    }
}
