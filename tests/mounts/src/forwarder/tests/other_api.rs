//! Requests built for another API than the hub's (SRV-129): refused by the TV, never served by the hub that took the
//! place of the one they were meant for. The other hub is the same server under another hash, so a request that got
//! through would run there and show in its list of callers.

use super::*;
use wire_weaver::authorize::Pending;
use wire_weaver::ww_version::ApiHash;

/// Requests of one client that wait for a link, `WAITING_MAX` of the forwarder.
const WAITING: u64 = 64;

/// The hash of the API that takes the hub's place.
fn other_hash() -> ApiHashPair<'static> {
    ApiHashPair {
        no_docs: ApiHash::new(&[0xee; 8]),
        with_docs: ApiHash::new(&[]),
    }
}

fn other_tag() -> ApiTag {
    ApiTag::of(&other_hash()).expect("8 bytes")
}

impl TvProcess {
    /// The tag of the hash the hub slot announces and its load counter, once a hub is up there.
    fn announced(&self) -> Option<(ApiTag, u8)> {
        match self.mounts.backend_presence(&hub_api_path()) {
            MountPresenceOwned::Up { hash, load, .. } => Some((
                ApiTag::of_owned(&hash).expect("a slot always announces a hash"),
                load.expect("the slot counts its loads").0,
            )),
            _ => None,
        }
    }

    /// Waits until the hub slot announces the API with `tag`; its load counter.
    async fn serves(&self, tag: ApiTag) -> u8 {
        soon("the hub's API", async {
            loop {
                match self.announced() {
                    Some((at, load)) if at == tag => return load,
                    _ => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        })
        .await
    }
}

/// How many `add` calls ran in `hub`.
fn added(hub: &HubProcess) -> usize {
    hub.hung.2.lock().unwrap().len()
}

/// The next answer: the tag of its request and its result. Presence changes of the slot are passed over.
async fn next_answer(front: &mut Front) -> (u64, Result<EventKindOwned, ErrorOwned>) {
    loop {
        if let (Some(tag), event) = front.next().await {
            return (tag, event.result);
        }
    }
}

/// Sends `kind` to `path` in the hub as it is and waits for its answer.
async fn ask(
    front: &mut Front,
    cmd: &Commander,
    path: &[u32],
    kind: RequestKindOwned,
) -> Result<EventKindOwned, ErrorOwned> {
    const ASKED: u64 = 1000;
    Front::send(cmd, Some(ASKED), under_hub(path), kind).await;
    let (tag, result) = next_answer(front).await;
    assert_eq!(tag, ASKED);
    result
}

fn assert_changed(result: &Result<EventKindOwned, ErrorOwned>, what: &str) {
    assert!(
        matches!(
            result,
            Err(ErrorOwned {
                kind: ErrorKindOwned::MountChanged,
                ..
            })
        ),
        "{what}: {result:?}"
    );
}

fn assert_sum(result: &Result<EventKindOwned, ErrorOwned>, sum: u32) {
    let Ok(EventKindOwned::Value { data }) = result else {
        panic!("{result:?}");
    };
    assert_eq!(u32::from_ww_bytes(&data.0).unwrap(), sum);
}

fn add_2_3() -> RequestKindOwned {
    call(add_args(2, 3))
}

fn hook(policy: impl Fn(&CallContext, &Resource<'_>) -> Verdict + Send + Sync + 'static) -> Hook {
    from_fn(Box::new(policy)
        as Box<
            dyn Fn(&CallContext, &Resource<'_>) -> Verdict + Send + Sync,
        >)
}

/// The hub restarts with another API while a request for the old one is on its way: every kind of request is
/// refused, one built for the new API runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_with_another_api_refuses_old_requests() {
    let socket = socket_path("other-restart");
    let hub = HubProcess::start(&socket);
    let tv = TvProcess::start("mounts/forwarder/other-restart");
    tv.mount_hub(&socket);
    tv.serves(hub_tag()).await;
    let client = tv.client().await;
    let cmd = client.cmd();
    let mut front = Front::new(cmd).await;
    let sum = ask(&mut front, cmd, &[ADD], add_2_3().in_mount(hub_tag())).await;
    assert_sum(&sum, 5);

    hub.stop().await;
    tv.hub_up(false).await;
    let hub = HubProcess::start_as(&socket, other_hash());
    tv.serves(other_tag()).await;

    let observe = || RequestKindOwned::Observe {
        cfg: Box::new(ObserveRequestOwned {
            entries: vec![],
            patch: true,
            budget: None,
        }),
    };
    let requests = [
        ("call", ADD, add_2_3()),
        ("read", LAMP, RequestKindOwned::Read),
        (
            "write",
            LAMP,
            RequestKindOwned::Write {
                data: TailBytesOwned(vec![1]),
            },
        ),
        (
            "stream open",
            TICKS,
            RequestKindOwned::StreamSideband {
                sideband: StreamSideband::Open,
            },
        ),
        (
            "stream close",
            TICKS,
            RequestKindOwned::StreamSideband {
                sideband: StreamSideband::Close,
            },
        ),
        ("observe", LAMP, observe()),
    ];
    for (what, id, kind) in requests {
        let old = ask(&mut front, cmd, &[id], kind.clone().in_mount(hub_tag())).await;
        assert_changed(&old, what);
        // a program that doesn't take part is refused the same way
        assert_changed(&ask(&mut front, cmd, &[id], kind).await, what);
    }
    // nobody waits for an answer to this one: it goes nowhere either
    let unanswered = add_2_3().in_mount(hub_tag());
    Front::send(cmd, None, under_hub(&[ADD]), unanswered).await;

    let sum = ask(&mut front, cmd, &[ADD], add_2_3().in_mount(other_tag())).await;
    assert_sum(&sum, 5);
    assert_eq!(added(&hub), 1, "only the request for this API ran");
    // the question which API is there needs no tag
    let model = ask(&mut front, cmd, &[], RequestKindOwned::Introspect).await;
    assert!(model.is_ok(), "{model:?}");
    hub.stop().await;
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}

/// The hub restarts with the API it had: a request on its way is still right and runs, and the load counter tells
/// the client of the restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_with_the_same_api_serves_old_requests() {
    let socket = socket_path("other-same");
    let hub = HubProcess::start(&socket);
    let tv = TvProcess::start("mounts/forwarder/other-same");
    tv.mount_hub(&socket);
    let first = tv.serves(hub_tag()).await;
    let client = tv.client().await;
    let cmd = client.cmd();
    assert_eq!(add(cmd, 1, 1).await.unwrap(), 2);
    hub.stop().await;
    tv.hub_up(false).await;
    let hub = HubProcess::start(&socket);
    let second = tv.serves(hub_tag()).await;
    assert_ne!(first, second, "a load of its own");
    assert_eq!(add(cmd, 2, 3).await.unwrap(), 5);
    assert_eq!(added(&hub), 1);
    hub.stop().await;
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}

/// Another hub answers at the socket while 64 requests wait for their link and the table still knows the old one:
/// the link finds the other API and none of them goes out on it. A request for the new API waits until the table
/// knows it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_requests_never_reach_another_api() {
    let old_socket = socket_path("other-waiting-old");
    let new_socket = socket_path("other-waiting-new");
    let old = HubProcess::start(&old_socket);
    let new = HubProcess::start_as(&new_socket, other_hash());
    // the table's own link opens, the client's waits
    let socket = HubSocket::holding(&old_socket, 1);
    let tv = TvProcess::start("mounts/forwarder/other-waiting");
    tv.mount_at(socket.clone());
    tv.serves(hub_tag()).await;
    let client = tv.client().await;
    let cmd = client.cmd();
    let mut front = Front::new(cmd).await;
    let send = |tag| {
        let kind = add_2_3().in_mount(hub_tag());
        Front::send(cmd, Some(tag), under_hub(&[ADD]), kind)
    };
    for tag in 0..WAITING {
        send(tag).await;
    }
    // one more than may wait is refused at once: the ones before it have reached the forwarder
    send(WAITING).await;
    let (tag, refused) = next_answer(&mut front).await;
    assert_eq!(tag, WAITING);
    assert!(
        matches!(
            refused,
            Err(ErrorOwned {
                kind: ErrorKindOwned::Overloaded,
                ..
            })
        ),
        "{refused:?}"
    );

    socket.move_to(&new_socket);
    socket.let_open(1);
    let mut answered = Vec::new();
    for _ in 0..WAITING {
        let (tag, result) = next_answer(&mut front).await;
        assert_changed(&result, "a request that waited");
        answered.push(tag);
    }
    answered.sort_unstable();
    assert_eq!(answered, (0..WAITING).collect::<Vec<_>>());
    // the slot still announces the old API, whose hub the table's link reaches
    assert_eq!(tv.announced().map(|(tag, _)| tag), Some(hub_tag()));
    let early = ask(&mut front, cmd, &[ADD], add_2_3().in_mount(other_tag())).await;
    assert_changed(&early, "a request for an API not announced yet");
    assert_eq!((added(&old), added(&new)), (0, 0), "nothing ran anywhere");

    socket.let_open(1000);
    old.stop().await;
    tv.serves(other_tag()).await;
    let sum = ask(&mut front, cmd, &[ADD], add_2_3().in_mount(other_tag())).await;
    assert_sum(&sum, 5);
    assert_eq!(added(&new), 1);
    new.stop().await;
    for socket in [old_socket, new_socket] {
        std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
    }
}

/// A person approves a call after the hub it was for was replaced: it doesn't run. The next one like it is refused
/// without asking anybody, one built for the new API is asked for and runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_for_the_old_api_runs_nothing_in_the_new() {
    const HELD: u64 = 1;
    let socket = socket_path("other-approval");
    let hub = HubProcess::start(&socket);
    let (questions, mut asked) = mpsc::unbounded_channel::<oneshot::Sender<bool>>();
    let policy = move |_: &CallContext, resource: &Resource<'_>| {
        if resource.item().map(|step| step.ident) != Some("add") {
            return Verdict::Allow;
        }
        let (answer, answered) = oneshot::channel();
        questions.send(answer).expect("the test asks on");
        Verdict::Pending(Pending::new(async move {
            match answered.await {
                Ok(true) => Ok(()),
                _ => Err(Denied::new()),
            }
        }))
    };
    let tv = TvProcess::start_with(
        "mounts/forwarder/other-approval",
        phone(),
        Some(hook(policy)),
    );
    tv.mount_hub(&socket);
    tv.serves(hub_tag()).await;
    let client = tv.client().await;
    let cmd = client.cmd();
    let mut front = Front::new(cmd).await;
    let old = || add_2_3().in_mount(hub_tag());
    Front::send(cmd, Some(HELD), under_hub(&[ADD]), old()).await;
    let answer = soon("the question", asked.recv()).await.expect("asked");

    hub.stop().await;
    tv.hub_up(false).await;
    let hub = HubProcess::start_as(&socket, other_hash());
    tv.serves(other_tag()).await;
    answer.send(true).expect("the call still waits");
    let (tag, result) = next_answer(&mut front).await;
    assert_eq!(tag, HELD);
    assert_changed(&result, "the approved call");

    assert_changed(&ask(&mut front, cmd, &[ADD], old()).await, "a late call");
    assert!(asked.try_recv().is_err(), "nobody is asked about it");
    assert_eq!(added(&hub), 0);

    let new = add_2_3().in_mount(other_tag());
    Front::send(cmd, Some(HELD), under_hub(&[ADD]), new).await;
    let answer = soon("the question", asked.recv()).await.expect("asked");
    answer.send(true).expect("the call waits");
    let (_, result) = next_answer(&mut front).await;
    assert_sum(&result, 5);
    assert_eq!(added(&hub), 1);
    hub.stop().await;
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}
