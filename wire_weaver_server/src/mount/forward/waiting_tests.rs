//! Requests that wait for the link to their backend, and what becomes of them. The link never opens here, so nothing
//! reaches a backend.

use futures_util::FutureExt;
use wire_weaver::shrink_wrap::{SerializeShrinkWrapOwned, UNib32};
use wire_weaver::ww_api::mount::LoadCount;
use wire_weaver::{ConnectionId, Peer, SerializedEvent, ServerTag};
use ww_client_server::RequestKindOwned;
use ww_device::PeerMeta;
use ww_link::DeviceInfoOwned;

use super::*;
use crate::mount::MountOptions;
use crate::mount::global_paths::tests::tv;
use crate::mount::link::tests::{Silent, device_info};

/// The path of the slot's `api`.
const HUB: [u32; 2] = [0, 1];

/// A clock that stands still.
struct StoppedAt(Instant);

impl Clock for StoppedAt {
    fn now(&self) -> Instant {
        self.0
    }

    async fn wait_until(&self, _: Instant) {
        std::future::pending().await
    }
}

fn path(ids: &[u32]) -> Vec<ResourceIndex> {
    ids.iter()
        .map(|id| ResourceIndex::new(UNib32(*id)))
        .collect()
}

/// The facts of the hub.
fn info() -> DeviceInfoOwned {
    device_info(&[1; 8], 1)
}

/// The forwarder of one connection, with a hub up at its slot whose link to this connection never opens.
fn forwarder() -> Forwarder<Silent, StoppedAt> {
    let connection = Connection {
        id: ConnectionId(1),
        peer: Peer::Local,
        server: ServerTag::NONE,
        client: PeerMeta::default(),
        client_version: None,
        message_len_max: 512,
        pumps: (),
    };
    let mounts = Mounts::new(tv());
    mounts.mount(&path(&HUB), Silent, MountOptions::default());
    mounts.came_up(&path(&HUB), info());
    let mut forwarder = Forwarder::new(&mounts, &connection, StoppedAt(Instant::from_millis(100)));
    // a client that reads every error kind: an older one gets the newer kinds as text
    forwarder.model_wire = Some(ww_client_server::WIRE_VERSION);
    forwarder
}

/// The answer to forwarding the request `seq` of `kind` to the item `item` of the hub.
fn ask(
    forwarder: &mut Forwarder<Silent, StoppedAt>,
    seq: u32,
    item: u32,
    kind: RequestKind<'_>,
) -> MountAnswer<'static> {
    let path = path(&[HUB[0], HUB[1], item]);
    let request = Request {
        seq: UVlq32Backfill(seq),
        priority: Priority::NORMAL.to_wire(),
        context: None,
        path_kind: PathKind::absolute(&path),
        kind,
    };
    let asked = MountRequest {
        request: &request,
        path: &path[HUB.len()..],
        api: ApiTag::of_owned(&info().hash),
    };
    forwarder.forward(&CallContext::new(seq), &asked)
}

/// Forwards a request as [ask] does, to a hub that is up.
fn forward(
    forwarder: &mut Forwarder<Silent, StoppedAt>,
    seq: u32,
    item: u32,
    kind: RequestKind<'_>,
) {
    let answer = ask(forwarder, seq, item, kind);
    assert_eq!(answer, MountAnswer::Forwarded);
}

/// What the client gets.
#[derive(Default)]
struct Client(Vec<Vec<u8>>);

impl MessageSink for Client {
    async fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
        self.0.push(event.bytes().to_vec());
        Ok(())
    }
}

impl Client {
    fn events(&self) -> Vec<Event<'_>> {
        self.0
            .iter()
            .map(|bytes| Event::from_ww_bytes(bytes).expect("an event"))
            .collect()
    }

    /// The seqs answered with an error of a kind `is_kind` takes; an answer of another kind fails the test.
    fn refused(&self, is_kind: impl Fn(&ErrorKind<'_>) -> bool) -> Vec<u32> {
        let answers = self.events().into_iter().filter(|event| event.seq.0 != 0);
        answers
            .map(|event| match &event.result {
                Err(e) if is_kind(&e.kind) => event.seq.0,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    /// The seqs answered with an error of a kind `is_kind` takes, whatever else was answered.
    fn kinds(&self, is_kind: impl Fn(&ErrorKind<'_>) -> bool) -> Vec<u32> {
        let events = self.events().into_iter();
        events
            .filter(|event| matches!(&event.result, Err(e) if is_kind(&e.kind)))
            .map(|event| event.seq.0)
            .collect()
    }

    /// The paths of the streams and levels closed.
    fn closed(&self) -> Vec<Vec<u32>> {
        self.events()
            .iter()
            .filter_map(|event| match &event.result {
                Ok(EventKind::StreamSideband {
                    path,
                    sideband: StreamSideband::Close,
                }) => Some(path.iter().map(|id| id.unwrap().get().0).collect()),
                _ => None,
            })
            .collect()
    }
}

/// What the client gets from one poll.
fn poll(forwarder: &mut Forwarder<Silent, StoppedAt>) -> Client {
    let mut scratch = [0; 256];
    let mut out = EventWriter::new(Client::default(), &mut scratch);
    forwarder
        .poll(&mut out)
        .now_or_never()
        .expect("nothing to wait for");
    out.sink
}

/// A cancelled request leaves the queue and is answered; the cancels themselves never wait, however many come.
#[test]
fn cancels_of_waiting_requests_take_no_room() {
    let mut forwarder = forwarder();
    let requests = u32::try_from(WAITING_MAX).expect("a small limit");
    for seq in 1..=requests {
        forward(&mut forwarder, seq, 4, RequestKind::Read);
    }
    let waiting = |forwarder: &Forwarder<Silent, StoppedAt>| {
        let front = &forwarder.links[&HUB[..]];
        front.link.waiting()
    };
    assert_eq!(waiting(&forwarder), WAITING_MAX);
    for _ in 0..1000 {
        forwarder.cancel(1);
        forwarder.cancel(2);
    }
    assert_eq!(waiting(&forwarder), WAITING_MAX - 2);
    let got = poll(&mut forwarder);
    let cancelled = got.refused(|kind| matches!(kind, ErrorKind::Cancelled));
    assert_eq!(cancelled, [1, 2], "each answered once");
    // their places are free again
    forward(&mut forwarder, requests + 1, 4, RequestKind::Read);
    assert_eq!(waiting(&forwarder), WAITING_MAX - 1);
}

/// A stream whose open never reached the backend isn't closed: the client gets the answer of its open alone. An open
/// without a seq gets no answer, so its stream is closed.
#[test]
fn opens_that_only_waited_are_answered_and_not_closed() {
    let open = || RequestKind::StreamSideband {
        sideband: StreamSideband::Open,
    };
    let mut forwarder = forwarder();
    forward(&mut forwarder, 1, 3, open());
    forward(&mut forwarder, 2, 4, open());
    forward(&mut forwarder, 0, 5, open());
    forwarder.cancel(2);
    // the link's setup takes too long
    forwarder.clock = StoppedAt(Instant::from_millis(60_000));
    let got = poll(&mut forwarder);
    assert!(forwarder.links.is_empty());
    assert_eq!(got.closed(), [[0, 1, 5]]);
    let is_expected =
        |kind: &ErrorKind<'_>| matches!(kind, ErrorKind::Unavailable | ErrorKind::Cancelled);
    assert_eq!(got.refused(is_expected), [2, 1]);
}

/// Another API is up in the slot before the poll: a request that went to the old backend may have run there, one that
/// only waited for the link did not.
#[test]
fn a_request_that_may_have_run_is_unavailable_not_changed() {
    for was_up in [true, false] {
        let mut forwarder = forwarder();
        forward(&mut forwarder, 1, 4, RequestKind::Read);
        if was_up {
            let front = forwarder.links.get_mut(&HUB[..]).expect("just opened");
            front.opened.link_up();
        }
        forwarder
            .mounts
            .came_up(&path(&HUB), device_info(&[2; 8], 1));
        forwarder.wait().now_or_never().expect("the table changed");
        let got = poll(&mut forwarder);
        let refused = got.refused(|kind| match kind {
            ErrorKind::Unavailable => was_up,
            ErrorKind::MountChanged => !was_up,
            _ => false,
        });
        assert_eq!(refused, [1], "was_up: {was_up}");
    }
}

/// A request finds the hub gone before a poll does: the streams of the old link are closed all the same.
#[test]
fn a_request_that_finds_the_hub_gone_closes_its_streams() {
    let mut forwarder = forwarder();
    let open = RequestKind::StreamSideband {
        sideband: StreamSideband::Open,
    };
    forward(&mut forwarder, 1, 3, open);
    let front = forwarder.links.get_mut(&HUB[..]).expect("just opened");
    front.opened.link_up();
    assert!(forwarder.mounts.unmount(&path(&HUB)));
    let answer = ask(&mut forwarder, 2, 4, RequestKind::Read);
    assert_eq!(answer, MountAnswer::Unavailable);
    assert!(forwarder.links.is_empty());
    let got = poll(&mut forwarder);
    assert_eq!(got.closed(), [[0, 1, 3]]);
    let refused = got.refused(|kind| matches!(kind, ErrorKind::Unavailable));
    assert_eq!(refused, [1]);
}

/// The answer to a commit at the hub's root for what was staged in its load `load`.
fn commit(
    forwarder: &mut Forwarder<Silent, StoppedAt>,
    seq: u32,
    load: u8,
) -> MountAnswer<'static> {
    let bytes = RequestKindOwned::Commit
        .in_load(LoadCount(load))
        .to_ww_bytes_owned()
        .expect("a kind serializes");
    let kind = RequestKind::from_ww_bytes(&bytes).expect("written above");
    ask(forwarder, seq, 4, kind)
}

/// A commit goes to the load it names, without the wrapper, which no backend reads; one for another load goes nowhere.
#[test]
fn a_commit_goes_to_the_load_it_names() {
    let mut forwarder = forwarder();
    for load in [0, 2, 255] {
        assert_eq!(commit(&mut forwarder, 1, load), MountAnswer::Changed);
    }
    // one that names no load, also when it names one of a slot further in
    let nameless = ask(&mut forwarder, 1, 4, RequestKind::Commit);
    assert_eq!(nameless, MountAnswer::Changed);
    let tag = ApiTag::of_owned(&info().hash).expect("8 bytes");
    let inner = || RequestKindOwned::Commit.in_load(LoadCount(9)).in_mount(tag);
    let bytes = inner().to_ww_bytes_owned().expect("a kind serializes");
    let kind = RequestKind::from_ww_bytes(&bytes).expect("written above");
    assert_eq!(ask(&mut forwarder, 1, 4, kind), MountAnswer::Changed);
    assert!(forwarder.links.is_empty(), "nothing was sent");
    assert_eq!(commit(&mut forwarder, 2, 1), MountAnswer::Forwarded);
    // the load of a slot further in is for that slot to check
    let both = inner().in_load(LoadCount(1)).to_ww_bytes_owned();
    let both = both.expect("a kind serializes");
    let kind = RequestKind::from_ww_bytes(&both).expect("written above");
    forward(&mut forwarder, 3, 4, kind);
    let mut waits = forwarder.links[&HUB[..]].link.waits();
    for (seq, kind) in [(2, RequestKindOwned::Commit), (3, inner())] {
        let sent = Request::from_ww_bytes(waits.next().expect("sent on")).expect("a request");
        assert_eq!(sent.seq.0, seq);
        let sent = sent.kind.make_owned().expect("decodes");
        assert_eq!(sent.to_ww_bytes_owned(), kind.to_ww_bytes_owned());
    }
}

/// The hub is loaded again with the same API while requests wait for the link: none goes to the new load, also when the
/// poll comes before the table's event is received. Only the commit that names the old load is told of the change.
#[test]
fn a_waiting_commit_does_not_go_to_the_next_load() {
    let mut forwarder = forwarder();
    assert_eq!(commit(&mut forwarder, 1, 1), MountAnswer::Forwarded);
    forward(&mut forwarder, 2, 4, RequestKind::Read);
    forwarder.mounts.came_up(&path(&HUB), info());
    let got = poll(&mut forwarder);
    assert!(forwarder.links.is_empty());
    let changed = |kind: &ErrorKind<'_>| matches!(kind, ErrorKind::MountChanged);
    let gone = |kind: &ErrorKind<'_>| matches!(kind, ErrorKind::Unavailable);
    assert_eq!(got.refused(|kind| changed(kind) || gone(kind)), [1, 2]);
    assert_eq!(got.kinds(changed), [1]);
    assert_eq!(got.kinds(gone), [2]);
    assert_eq!(commit(&mut forwarder, 3, 1), MountAnswer::Changed);
    assert_eq!(commit(&mut forwarder, 4, 2), MountAnswer::Forwarded);
}
