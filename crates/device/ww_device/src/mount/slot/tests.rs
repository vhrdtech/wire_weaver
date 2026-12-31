//! A module slot driven by hand with stand-in modules: a well-behaved one, one that misbehaves in every way the slot
//! checks, one that fails.

extern crate std;
use std::vec;
use std::vec::Vec;

use shrink_wrap::prelude::{DeserializeShrinkWrap, SerializeShrinkWrap};
use shrink_wrap::ref_box::RefBox;
use shrink_wrap::tail_bytes::TailBytes;
use shrink_wrap::{RefVec, UNib32, UVlq32, UVlq32Backfill};
use wire_weaver::ww_version::{ApiHash, ApiHashPair, FullVersion, Version, WireVersion};
use wire_weaver::{BlockingEventOut, CallContext, Context, Priority, Route, SendError};
use ww_client_server::extended::ExtendedKind;
use ww_client_server::mount::{ApiTag, MountAnswer, MountRequest};
use ww_client_server::observe::{ObserveEntry, ObserveMode, ObserveRequest};
use ww_client_server::{
    ErrorKind, Event, EventKind, PathKind, Request, RequestKind, ResourceIndex, StreamSideband,
    err_seq, resource_path,
};

use super::*;
use crate::mount::ModuleTraits;

/// The slot's `api` on the front: `mount!(hub)` at id 3.
const API: [ResourceIndex; 2] = resource_path([3, 1]);
const MSG: usize = 128;
const OUT: usize = 256;

/// A model of the crate `mod_api` 0.2.1 at wire w1.4, with nothing in it.
fn model() -> Vec<u8> {
    model_of(1)
}

/// [model] of the version 0.2.`patch`.
fn model_of(patch: u32) -> Vec<u8> {
    model_named(FullVersion::new("mod_api", Version::new(0, 2, patch)))
}

/// [model] of the crate `api`.
fn model_named(api: FullVersion<'_>) -> Vec<u8> {
    let crates = [api];
    let bundle = ww_self::ApiBundle {
        magic: ww_self::MAGIC,
        ww_self_version: ww_self::VERSION,
        root: ww_self::ApiLevel {
            docs: RefVec::Slice { slice: &[] },
            crate_idx: UNib32(0),
            trait_name: "Mod",
            items: RefVec::Slice { slice: &[] },
            compact_id: None,
            meta: None,
        },
        types: RefVec::Slice { slice: &[] },
        traits: RefVec::Slice { slice: &[] },
        ext_crates: RefVec::Slice { slice: &crates },
        root_omitted: None,
        wire: Some(WireVersion::new(1, 4)),
        ext_wire: None,
        settings: None,
        moved_types: None,
        detail: None,
        short_name: None,
        bus: None,
    };
    let mut buf = [0u8; 256];
    bundle.to_ww_bytes(&mut buf).unwrap().to_vec()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Behave {
    /// A value under the request's seq with the path the module saw, after a stream item at `[2]`.
    Echo,
    /// No reply now: the module answers later, from `poll`.
    Defer,
    /// Everything the slot checks, then a good reply.
    Misbehave,
    /// A reply outside of the buffer the module was given.
    ForeignReply,
    /// A failure.
    Trap,
    /// More events than the outbox holds.
    Flood,
    /// An error under the request's seq.
    Refuse,
}

#[derive(Debug)]
struct Fake {
    model: Vec<u8>,
    behave: Behave,
    /// Requests as the module got them: their seq and path.
    seen: Vec<(u32, Vec<u32>)>,
    /// The same requests, whole.
    requests: Vec<Vec<u8>>,
    /// Events the module sends at its next poll.
    later: Vec<Vec<u8>>,
    /// Streams closed and levels no longer observed, as the module was told.
    ended: Vec<std::string::String>,
    /// Times the slot told of an event that got lost.
    unsent: u32,
}

impl Fake {
    fn new(behave: Behave) -> Self {
        Fake {
            model: model(),
            behave,
            seen: vec![],
            requests: vec![],
            later: vec![],
            ended: vec![],
            unsent: 0,
        }
    }
}

fn event(seq: u32, kind: EventKind<'_>) -> Vec<u8> {
    let mut buf = [0u8; 256];
    Event {
        seq: UVlq32(seq),
        result: Ok(kind),
    }
    .to_ww_bytes(&mut buf)
    .unwrap()
    .to_vec()
}

fn value(seq: u32, data: &[u8]) -> Vec<u8> {
    event(
        seq,
        EventKind::Value {
            data: TailBytes(data),
        },
    )
}

fn refusal(seq: u32) -> Vec<u8> {
    let mut buf = [0u8; 256];
    let refused = Event {
        seq: UVlq32(seq),
        result: Err(Error::new(err_seq::LEVEL_BAD_PATH, ErrorKind::BadPath)),
    };
    refused.to_ww_bytes(&mut buf).unwrap().to_vec()
}

fn stream_data(path: &[ResourceIndex]) -> Vec<u8> {
    event(
        0,
        EventKind::StreamData {
            path: RefVec::Slice { slice: path },
            data: TailBytes(&[7]),
        },
    )
}

impl Module for Fake {
    fn model(&self) -> &[u8] {
        &self.model
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        self.requests.push(request.to_vec());
        let request = Request::from_ww_bytes(request).unwrap();
        let PathKind::Absolute { path } = &request.path_kind else {
            panic!("the slot sends absolute paths");
        };
        let path: Vec<u32> = path.iter().map(|i| i.unwrap().get().0).collect();
        let seq = request.seq.0;
        self.seen.push((seq, path.clone()));
        match &request.kind {
            RequestKind::StreamSideband {
                sideband: StreamSideband::Close,
            } => self.ended.push(std::format!("stream {path:?}")),
            RequestKind::Observe { cfg } if cfg.read().unwrap().entries.is_empty() => {
                self.ended.push(std::format!("level {path:?}"));
            }
            _ => {}
        }
        let path_bytes: Vec<u8> = path.iter().map(|i| *i as u8).collect();
        let answer = match self.behave {
            Behave::Refuse => refusal(seq),
            _ => value(seq, &path_bytes),
        };
        match self.behave {
            Behave::Echo => {
                events.push(&stream_data(&resource_path([2]))).unwrap();
            }
            Behave::Defer => {
                self.later.push(answer);
                return Ok(&[]);
            }
            Behave::Misbehave => {
                let long: Vec<ResourceIndex> = (0..PATH_IDS_MAX as u32)
                    .map(|i| ResourceIndex::new(UNib32(i)))
                    .collect();
                for bad in [
                    vec![0xff, 0xff, 0xff],
                    value(0, &[1]),
                    value(seq + 1, &[2]),
                    stream_data(&long),
                ] {
                    events.push(&bad).unwrap();
                }
            }
            Behave::ForeignReply => {
                static FOREIGN: [u8; 3] = [1, 2, 3];
                return Ok(&FOREIGN);
            }
            Behave::Trap => return Err(ModuleError::Fault),
            Behave::Refuse => {}
            Behave::Flood => {
                let item = stream_data(&resource_path([2]));
                while events.push(&item).is_ok() {}
            }
        }
        let to = reply
            .get_mut(..answer.len())
            .ok_or(ModuleError::ReplyTooLong)?;
        to.copy_from_slice(&answer);
        Ok(to)
    }

    fn poll(&mut self, events: &mut Outbox<'_>) -> Result<(), ModuleError> {
        for message in self.later.drain(..) {
            events.push(&message).unwrap();
        }
        Ok(())
    }

    fn unsent(&mut self) {
        self.unsent += 1;
    }
}

/// What the parent sends: each message and whether it went as a reply.
#[derive(Default)]
struct Collect(Vec<(Vec<u8>, bool)>);

/// A parent whose link is full.
struct Full;

impl BlockingEventOut for Full {
    fn send_with_blocking<F>(&mut self, _ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        Err(SendError::Sink)
    }
}

impl BlockingEventOut for Collect {
    fn send_with_blocking<F>(&mut self, mut ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let mut scratch = [0u8; 256];
        let len = ser(&mut scratch)?;
        self.0.push((scratch[..len].to_vec(), false));
        Ok(())
    }

    fn send_reply_bytes_blocking(
        &mut self,
        _route: Route,
        message: &[u8],
    ) -> Result<(), SendError> {
        self.0.push((message.to_vec(), true));
        Ok(())
    }
}

/// A parent that knows whose connection is gone.
struct Knowing<'g> {
    out: Collect,
    gone: &'g [u32],
}

impl BlockingEventOut for Knowing<'_> {
    fn send_with_blocking<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.out.send_with_blocking(ser)
    }

    fn is_gone(&self, connection: ConnectionId) -> bool {
        self.gone.contains(&connection.0)
    }
}

/// A message as the client reads it.
#[derive(Debug, PartialEq, Eq)]
enum Seen {
    Value(u32, Vec<u8>),
    Data(Vec<u32>),
    Close(Vec<u32>),
    Error(u32, u32, &'static str),
}

fn seen(out: &Collect) -> Vec<Seen> {
    out.0
        .iter()
        .map(|(bytes, _)| {
            let event = Event::from_ww_bytes(bytes).unwrap();
            let ids = |path: &RefVec<'_, ResourceIndex>| {
                path.iter()
                    .map(|i| i.unwrap().get().0)
                    .collect::<Vec<u32>>()
            };
            match event.result {
                Ok(EventKind::Value { data }) => Seen::Value(event.seq.0, data.0.to_vec()),
                Ok(EventKind::StreamData { path, .. }) => Seen::Data(ids(&path)),
                Ok(EventKind::StreamSideband {
                    path,
                    sideband: StreamSideband::Close,
                }) => Seen::Close(ids(&path)),
                Err(e) => Seen::Error(
                    event.seq.0,
                    e.err_seq.0,
                    match e.kind {
                        ErrorKind::Unavailable => "unavailable",
                        ErrorKind::Overloaded => "overloaded",
                        ErrorKind::ResponseSerFailed => "too long",
                        _ => "other",
                    },
                ),
                other => panic!("unexpected {other:?}"),
            }
        })
        .collect()
}

type Slot = ModuleSlot<Fake, MSG, OUT>;

/// [MountAnswer] after the parent sent a `Replied` reply.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Unavailable,
    Forwarded,
    Replied,
}

/// Send a request of `kind` with `seq` at `below` under the slot.
fn send(
    slot: &mut Slot,
    out: &mut Collect,
    seq: u32,
    below: &[u32],
    kind: RequestKind<'_>,
) -> Answer {
    send_from(ConnectionId::LOCAL, slot, out, seq, below, kind)
}

/// [send] of the client on `connection`.
fn send_from(
    connection: ConnectionId,
    slot: &mut Slot,
    out: &mut Collect,
    seq: u32,
    below: &[u32],
    kind: RequestKind<'_>,
) -> Answer {
    let mut path: Vec<ResourceIndex> = API.to_vec();
    path.extend(below.iter().map(|i| ResourceIndex::new(UNib32(*i))));
    let request = Request {
        seq: UVlq32Backfill(seq),
        priority: Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: PathKind::absolute(&path),
        kind,
    };
    let mount = MountRequest {
        request: &request,
        path: &path[API.len()..],
        api: slot.api_tag(),
    };
    let call = CallContext::new(seq).with_connection(connection);
    let mut cx = Context::with_call(call, (), &mut *out);
    match slot.forward_blocking(&mut cx, &mount) {
        MountAnswer::Unavailable => Answer::Unavailable,
        MountAnswer::Changed => panic!("the request names the API loaded"),
        MountAnswer::Forwarded => Answer::Forwarded,
        // the parent sends it as the request's reply, after the events
        MountAnswer::Replied(reply) => {
            out.0.push((reply.to_vec(), true));
            Answer::Replied
        }
    }
}

fn call(slot: &mut Slot, out: &mut Collect, seq: u32, below: &[u32]) -> Answer {
    send(
        slot,
        out,
        seq,
        below,
        RequestKind::Call {
            args: TailBytes(&[]),
        },
    )
}

fn loaded(behave: Behave) -> Slot {
    let mut slot = Slot::new();
    assert!(slot.load(Fake::new(behave)).unwrap().is_none());
    slot
}

#[test]
fn empty_slot_is_unavailable_and_absent() {
    let mut slot = Slot::new();
    let mut out = Collect::default();
    assert_eq!(call(&mut slot, &mut out, 5, &[0]), Answer::Unavailable);
    assert!(out.0.is_empty());
    assert!(matches!(slot.presence(), MountPresence::Absent));
    assert!(!slot.take_changed());
}

/// The presence names the model's crate, version and wire, and the hash the slot computed of the model, never one
/// the module claims.
#[test]
fn presence_comes_from_the_model() {
    let mut slot = loaded(Behave::Echo);
    assert!(slot.take_changed());
    assert!(!slot.take_changed());
    let MountPresence::Up {
        api, hash, wire, ..
    } = slot.presence()
    else {
        panic!("up");
    };
    assert_eq!(api, FullVersion::new("mod_api", Version::new(0, 2, 1)));
    assert_eq!(wire, Some(WireVersion::new(1, 4)));
    let hash: Vec<u8> = hash.no_docs.hash.iter().map(Result::unwrap).collect();
    assert_eq!(hash, api_hash(&model()));

    let mut bad = Fake::new(Behave::Echo);
    bad.model = vec![1, 2, 3];
    let (error, _) = slot.load(bad).unwrap_err();
    assert_eq!(error, LoadError::Model);
    assert!(slot.is_loaded(), "a refused module leaves the loaded one");
    assert!(!slot.take_changed());
}

/// The module sees the path below the slot; its events come back under the slot's path, its reply as is.
#[test]
fn requests_go_in_without_the_prefix_and_events_come_out_with_it() {
    let mut slot = loaded(Behave::Echo);
    let mut out = Collect::default();
    assert_eq!(call(&mut slot, &mut out, 5, &[4, 0]), Answer::Replied);
    assert_eq!(slot.module().unwrap().seen, [(5, vec![4, 0])]);
    assert_eq!(
        seen(&out),
        [Seen::Data(vec![3, 1, 2]), Seen::Value(5, vec![4, 0])]
    );
    assert!(out.0[1].1, "the reply goes as a reply");
    assert_eq!(slot.counters(), ModuleCounters::default());
}

/// Garbage, a value without a seq, a reply under a seq the module wasn't sent, a path too long: dropped and counted,
/// the good reply passes, and the parent never panics.
#[test]
fn a_misbehaving_module_is_checked() {
    let mut slot = loaded(Behave::Misbehave);
    let mut out = Collect::default();
    call(&mut slot, &mut out, 9, &[]);
    assert_eq!(seen(&out), [Seen::Value(9, vec![])]);
    let counters = slot.counters();
    assert_eq!((counters.malformed, counters.stray), (2, 2));
    assert!(slot.is_loaded());
}

/// A reply outside of the buffer the module was given is a broken module: unloaded, its request answered.
#[test]
fn a_foreign_reply_unloads_the_module() {
    let mut slot = loaded(Behave::ForeignReply);
    slot.take_changed();
    let mut out = Collect::default();
    call(&mut slot, &mut out, 4, &[]);
    assert_eq!(
        seen(&out),
        [Seen::Error(4, err_seq::MOUNT_BACKEND_GONE, "unavailable")]
    );
    assert!(!slot.is_loaded());
    assert!(slot.take_changed());
    assert_eq!(slot.counters().faults, 1);
}

/// A module that fails is unloaded: its open streams close, the requests it held are answered `Unavailable`, the
/// slot turns `Absent`.
#[test]
fn a_failing_module_is_unloaded() {
    let mut slot = loaded(Behave::Defer);
    let mut out = Collect::default();
    send(
        &mut slot,
        &mut out,
        6,
        &[2],
        RequestKind::StreamSideband {
            sideband: StreamSideband::Open,
        },
    );
    call(&mut slot, &mut out, 7, &[0]);
    assert!(out.0.is_empty(), "deferred");
    slot.module().unwrap().behave = Behave::Trap;
    slot.module().unwrap().later.clear();
    slot.take_changed();
    assert_eq!(call(&mut slot, &mut out, 8, &[0]), Answer::Forwarded);
    let mut answers = seen(&out);
    answers.sort_by_key(|s| std::format!("{s:?}"));
    assert_eq!(
        answers,
        [
            Seen::Close(vec![3, 1, 2]),
            Seen::Error(6, err_seq::MOUNT_BACKEND_GONE, "unavailable"),
            Seen::Error(7, err_seq::MOUNT_BACKEND_GONE, "unavailable"),
            Seen::Error(8, err_seq::MOUNT_BACKEND_GONE, "unavailable"),
        ]
    );
    assert!(matches!(slot.presence(), MountPresence::Absent));
    assert!(slot.take_changed());
    assert_eq!(slot.counters().faults, 1);
}

/// A deferred reply passes once, from the module's poll; a second one under the same seq is stray.
#[test]
fn deferred_replies_come_from_poll() {
    let mut slot = loaded(Behave::Defer);
    let mut out = Collect::default();
    call(&mut slot, &mut out, 11, &[1]);
    assert!(out.0.is_empty());
    let answer = slot.module().unwrap().later[0].clone();
    slot.module().unwrap().later.push(answer);
    slot.poll_blocking(&mut out);
    assert_eq!(seen(&out), [Seen::Value(11, vec![1])]);
    assert_eq!(slot.counters().stray, 1);
}

/// A commit goes on while a write before it has no answer yet: the module may have staged it. Once the write is refused,
/// nothing is staged.
#[test]
fn a_write_without_an_answer_may_be_committed() {
    let write = || RequestKind::Write {
        data: TailBytes(&[1]),
    };
    let mut slot = loaded(Behave::Defer);
    let mut out = Collect::default();
    send(&mut slot, &mut out, 1, &[0], write());
    let answer = send(&mut slot, &mut out, 2, &[], RequestKind::Commit);
    assert_eq!(answer, Answer::Forwarded);
    slot.module().unwrap().later = vec![refusal(1), value(2, &[])];
    slot.poll_blocking(&mut out);
    assert!(!slot.may_have_staged());

    send(&mut slot, &mut out, 3, &[0], write());
    slot.poll_blocking(&mut out);
    assert!(slot.may_have_staged());
    assert_eq!(slot.counters().stale, 0);
}

/// The module hears of its events that the parent refused, once and at its next turn; a refused answer is the slot's
/// matter.
#[test]
fn a_module_hears_of_lost_events() {
    let mut slot = loaded(Behave::Defer);
    let mut out = Collect::default();
    let item = stream_data(&resource_path([2]));
    slot.module().unwrap().later = vec![item.clone(), item];
    slot.poll_blocking(&mut Full);
    assert_eq!(
        slot.counters().unsent,
        0,
        "no request gave the slot's path yet"
    );
    call(&mut slot, &mut out, 1, &[]);
    slot.poll_blocking(&mut Full);
    assert_eq!(
        slot.counters().unsent,
        2,
        "the reply, then the error for it"
    );
    slot.poll_blocking(&mut out);
    assert_eq!(slot.module().unwrap().unsent, 0, "not an event");

    let item = stream_data(&resource_path([2]));
    slot.module().unwrap().later = vec![item.clone(), item];
    slot.poll_blocking(&mut Full);
    assert_eq!(slot.counters().unsent, 4);
    assert_eq!(slot.module().unwrap().unsent, 0, "not before its next turn");
    slot.poll_blocking(&mut out);
    slot.poll_blocking(&mut out);
    assert_eq!(slot.module().unwrap().unsent, 1);
}

/// Send the sideband `sideband` to the stream at `below`.
fn tell(slot: &mut Slot, out: &mut Collect, seq: u32, below: &[u32], sideband: StreamSideband) {
    send(
        slot,
        out,
        seq,
        below,
        RequestKind::StreamSideband { sideband },
    );
}

/// The client on `connection` opens the stream at `below`.
fn open_from(connection: u32, slot: &mut Slot, out: &mut Collect, seq: u32, below: &[u32]) {
    let sideband = StreamSideband::Open;
    let kind = RequestKind::StreamSideband { sideband };
    send_from(ConnectionId(connection), slot, out, seq, below, kind);
}

/// The client on `connection` closes the stream at `below`.
fn close_from(connection: u32, slot: &mut Slot, out: &mut Collect, seq: u32, below: &[u32]) {
    let sideband = StreamSideband::Close;
    let kind = RequestKind::StreamSideband { sideband };
    send_from(ConnectionId(connection), slot, out, seq, below, kind);
}

/// What clients hear once the module is gone.
fn after_unload(slot: &mut Slot, out: &mut Collect) -> Vec<Seen> {
    slot.unload();
    out.0.clear();
    slot.poll_blocking(out);
    seen(out)
}

/// Observe the level at `below`.
fn observe(slot: &mut Slot, out: &mut Collect, seq: u32, below: &[u32]) {
    let entries = [ObserveEntry {
        index: ResourceIndex::new(UNib32(0)),
        mode: ObserveMode::Off,
    }];
    let request = ObserveRequest {
        entries: RefVec::Slice { slice: &entries },
        patch: true,
        budget: None,
    };
    let cfg = RefBox::new(&request);
    send(slot, out, seq, below, RequestKind::Observe { cfg });
}

/// Open the stream `[2]` and observe the level `[4]`.
fn watch(slot: &mut Slot, out: &mut Collect) {
    tell(slot, out, 6, &[2], StreamSideband::Open);
    observe(slot, out, 7, &[4]);
}

/// A slot with as much open as it can remember: a level at `[0]`, streams at `[1]` and up.
fn full(out: &mut Collect) -> Slot {
    let mut slot = loaded(Behave::Echo);
    observe(&mut slot, out, 1, &[0]);
    for id in 1..CLOSABLE_MAX as u32 {
        tell(&mut slot, out, 1 + id, &[id], StreamSideband::Open);
    }
    assert_eq!(slot.module().unwrap().seen.len(), CLOSABLE_MAX);
    assert_eq!(slot.counters().refused, 0);
    out.0.clear();
    slot
}

/// The slot refuses to open more than it can close again, and the module never sees such a request.
#[test]
fn too_much_open_is_refused() {
    let mut out = Collect::default();
    let mut slot = full(&mut out);
    tell(&mut slot, &mut out, 20, &[30], StreamSideband::Open);
    observe(&mut slot, &mut out, 21, &[31]);
    let open = RequestKind::StreamOpen {
        resume: None,
        max_age: None,
        raw: false,
        args: TailBytes(&[]),
    };
    send(&mut slot, &mut out, 22, &[32], open);
    let refused = |seq| Seen::Error(seq, err_seq::MOUNT_QUEUE_FULL, "overloaded");
    assert_eq!(seen(&out), [refused(20), refused(21), refused(22)]);
    out.0.clear();
    tell(&mut slot, &mut out, 0, &[30], StreamSideband::Open);
    assert_eq!(seen(&out), [], "nobody asked for an answer");
    assert_eq!(slot.counters().refused, 4);
    assert_eq!(slot.module().unwrap().seen.len(), CLOSABLE_MAX);

    slot.unload();
    slot.poll_blocking(&mut out);
    let closed = seen(&out);
    assert_eq!(closed.len(), CLOSABLE_MAX, "{closed:?}");
    for id in 0..CLOSABLE_MAX as u32 {
        assert!(closed.contains(&Seen::Close(vec![3, 1, id])), "{id}");
    }
}

/// A request that names the API of a slot inside the module's opens what its kind opens: it counts against the limit,
/// and it is closed as a stream or as a level when the module goes.
#[test]
fn a_request_into_an_inner_slot_opens_what_it_carries() {
    let hash = ApiHashPair {
        no_docs: ApiHash::new(&[1, 2, 3, 4]),
        with_docs: ApiHash::new(&[]),
    };
    let api = ApiTag::of(&hash).unwrap();
    let send_tagged = |slot: &mut Slot, out: &mut Collect, seq, below: &[u32], kind| {
        let op = ExtendedKind::InMount {
            api,
            kind: RefBox::new(&kind),
        };
        let op = RefBox::new(&op);
        send(slot, out, seq, below, RequestKind::Extended { op })
    };
    let open = || RequestKind::StreamSideband {
        sideband: StreamSideband::Open,
    };
    let request = ObserveRequest {
        entries: RefVec::Slice { slice: &[] },
        patch: true,
        budget: None,
    };

    let mut out = Collect::default();
    let mut slot = full(&mut out);
    send_tagged(&mut slot, &mut out, 20, &[30], open());
    let refused = |seq| Seen::Error(seq, err_seq::MOUNT_QUEUE_FULL, "overloaded");
    assert_eq!(seen(&out), [refused(20)]);

    let mut slot = loaded(Behave::Echo);
    send_tagged(&mut slot, &mut out, 1, &[2], open());
    let cfg = RefBox::new(&request);
    send_tagged(&mut slot, &mut out, 2, &[4], RequestKind::Observe { cfg });
    slot.link_lost();
    assert_eq!(slot.module().unwrap().ended, ["level [4]", "stream [2]"]);
}

/// At the limit other requests pass, what is open can be opened again, and closing one makes room for one.
#[test]
fn a_close_makes_room_for_an_open() {
    let mut out = Collect::default();
    let mut slot = full(&mut out);
    let passed = |slot: &mut Slot| slot.module().unwrap().seen.len() - CLOSABLE_MAX;
    call(&mut slot, &mut out, 20, &[30]);
    tell(&mut slot, &mut out, 21, &[3], StreamSideband::Open);
    observe(&mut slot, &mut out, 22, &[0]);
    tell(&mut slot, &mut out, 23, &[30], StreamSideband::Close);
    assert_eq!(passed(&mut slot), 4);
    assert_eq!(slot.counters().refused, 0);

    tell(&mut slot, &mut out, 24, &[3], StreamSideband::Close);
    tell(&mut slot, &mut out, 25, &[30], StreamSideband::Open);
    assert_eq!(passed(&mut slot), 6);
    tell(&mut slot, &mut out, 26, &[3], StreamSideband::Open);
    assert_eq!(passed(&mut slot), 6, "full again");
    assert_eq!(slot.counters().refused, 1);
}

/// An open that the module answers with an error opened nothing, so it takes no room, unless it was open before.
#[test]
fn a_refused_open_takes_no_room() {
    let mut slot = loaded(Behave::Echo);
    let mut out = Collect::default();
    tell(&mut slot, &mut out, 1, &[2], StreamSideband::Open);
    slot.module().unwrap().behave = Behave::Refuse;
    tell(&mut slot, &mut out, 2, &[2], StreamSideband::Open);
    let tries = 2 * CLOSABLE_MAX as u32;
    for id in 0..tries {
        tell(
            &mut slot,
            &mut out,
            10 + id,
            &[40 + id],
            StreamSideband::Open,
        );
    }
    assert_eq!(slot.counters().refused, 0);
    slot.unload();
    out.0.clear();
    slot.poll_blocking(&mut out);
    assert_eq!(seen(&out), [Seen::Close(vec![3, 1, 2])]);
}

/// The module refuses a stream to a second client: the first one still has it open.
#[test]
fn a_refused_open_of_another_client_leaves_the_stream_known() {
    let mut slot = loaded(Behave::Echo);
    let mut out = Collect::default();
    open_from(1, &mut slot, &mut out, 1, &[2]);
    slot.module().unwrap().behave = Behave::Refuse;
    open_from(2, &mut slot, &mut out, 2, &[2]);
    open_from(2, &mut slot, &mut out, 3, &[5]);
    let closed = after_unload(&mut slot, &mut out);
    assert_eq!(closed, [Seen::Close(vec![3, 1, 2])]);
}

/// A stream is forgotten with the last client that closes it, however often one of them opened it; a client that
/// never opened it closes nothing.
#[test]
fn a_stream_is_known_until_its_last_client_closes_it() {
    let mut slot = loaded(Behave::Echo);
    let mut out = Collect::default();
    open_from(1, &mut slot, &mut out, 1, &[2]);
    open_from(1, &mut slot, &mut out, 2, &[2]);
    open_from(2, &mut slot, &mut out, 3, &[2]);
    close_from(3, &mut slot, &mut out, 4, &[2]);
    close_from(1, &mut slot, &mut out, 5, &[2]);
    close_from(1, &mut slot, &mut out, 6, &[2]);
    assert_eq!(slot.closable_len, 1);
    close_from(2, &mut slot, &mut out, 7, &[2]);
    assert_eq!(slot.closable_len, 0);
    assert!(after_unload(&mut slot, &mut out).is_empty());
}

/// Clients past the ones the slot tells apart share a bit: a stream of theirs stays known when one of them closes it.
#[test]
fn streams_of_more_clients_than_told_apart_stay_known() {
    let mut slot = loaded(Behave::Echo);
    let mut out = Collect::default();
    let clients = CLIENTS_MAX as u32 + 2;
    for client in 1..=clients {
        open_from(client, &mut slot, &mut out, client, &[2]);
    }
    for client in 1..clients {
        close_from(client, &mut slot, &mut out, 20 + client, &[2]);
    }
    let closed = after_unload(&mut slot, &mut out);
    assert_eq!(closed, [Seen::Close(vec![3, 1, 2])]);

    // the places are free again
    slot.load(Fake::new(Behave::Echo)).unwrap();
    open_from(clients, &mut slot, &mut out, 40, &[2]);
    close_from(clients, &mut slot, &mut out, 41, &[2]);
    assert_eq!(slot.closable_len, 0);
}

/// A client leaves a stream to another one that the module then refuses: the module still has it open for the first,
/// so it closes it at its next turn.
#[test]
fn a_stream_left_to_a_refused_client_is_closed() {
    let mut slot = loaded(Behave::Echo);
    let mut out = Collect::default();
    open_from(1, &mut slot, &mut out, 1, &[2]);
    slot.module().unwrap().behave = Behave::Defer;
    open_from(2, &mut slot, &mut out, 2, &[2]);
    out.0.clear();
    close_from(1, &mut slot, &mut out, 3, &[2]);
    let answers: Vec<Vec<u8>> = out.0.iter().map(|(bytes, _)| bytes.clone()).collect();
    assert_eq!(answers, [event(3, EventKind::Written)]);

    let module = slot.module().unwrap();
    assert_eq!(module.ended, [""; 0]);
    module.later = vec![refusal(2)];
    module.behave = Behave::Echo;
    slot.poll_blocking(&mut out);
    assert_eq!(slot.module().unwrap().ended, [""; 0]);
    slot.poll_blocking(&mut out);
    slot.poll_blocking(&mut out);
    assert_eq!(slot.module().unwrap().ended, ["stream [2]"]);
}

/// The slot closes what clients that are gone had open, and leaves what others have.
#[test]
fn a_gone_client_closes_what_only_it_had_open() {
    let mut slot = loaded(Behave::Echo);
    let mut out = Collect::default();
    open_from(1, &mut slot, &mut out, 1, &[2]);
    open_from(2, &mut slot, &mut out, 2, &[2]);
    open_from(1, &mut slot, &mut out, 3, &[5]);
    let out = Collect::default();
    let mut out = Knowing { out, gone: &[1, 9] };
    slot.poll_blocking(&mut out);
    slot.poll_blocking(&mut out);
    assert_eq!(slot.module().unwrap().ended, ["stream [5]"]);
    slot.connection_lost(ConnectionId(1));
    assert_eq!(slot.module().unwrap().ended.len(), 1);
    slot.connection_lost(ConnectionId(2));
    assert_eq!(slot.module().unwrap().ended, ["stream [5]", "stream [2]"]);
    assert_eq!(slot.counters(), ModuleCounters::default());
}

/// A module that fails when it closes what a gone client had open is unloaded, and the others hear of their streams.
#[test]
fn a_module_may_fail_at_a_gone_client() {
    let mut slot = loaded(Behave::Echo);
    let mut out = Collect::default();
    open_from(1, &mut slot, &mut out, 1, &[5]);
    open_from(2, &mut slot, &mut out, 2, &[2]);
    slot.module().unwrap().behave = Behave::Trap;
    let out = Collect::default();
    let mut out = Knowing { out, gone: &[1] };
    slot.poll_blocking(&mut out);
    assert!(!slot.is_loaded());
    assert_eq!(seen(&out.out), [Seen::Close(vec![3, 1, 2])]);
}

/// A client stops observing a level in an inner slot that another one observes: the module gets an empty patch for the
/// same inner API, which changes nothing.
#[test]
fn a_level_left_to_another_client_gets_an_empty_patch() {
    let inner = ApiTag([7; 4]);
    let entry = ObserveEntry {
        index: ResourceIndex::new(UNib32(0)),
        mode: ObserveMode::Off,
    };
    let entries = [entry];
    let request = |entries| ObserveRequest {
        entries: RefVec::Slice { slice: entries },
        patch: false,
        budget: None,
    };
    let (start, stop) = (request(&entries), request(&[]));
    for is_inner in [false, true] {
        let mut slot = loaded(Behave::Echo);
        let mut out = Collect::default();
        let mut observe = |slot: &mut Slot, client, seq, cfg| {
            let cfg = RefBox::new(cfg);
            let plain = RequestKind::Observe { cfg };
            let op = ExtendedKind::InMount {
                api: inner,
                kind: RefBox::new(&plain),
            };
            let op = RefBox::new(&op);
            let kind = match is_inner {
                true => RequestKind::Extended { op },
                false => plain.clone(),
            };
            send_from(ConnectionId(client), slot, &mut out, seq, &[4], kind)
        };
        observe(&mut slot, 1, 1, &start);
        observe(&mut slot, 2, 2, &start);
        assert_eq!(observe(&mut slot, 1, 3, &stop), Answer::Replied);
        let last = slot.module().unwrap().requests.last().unwrap().clone();
        let last = Request::from_ww_bytes(&last).unwrap();
        assert_eq!(last.seq.0, 3);
        if is_inner {
            let RequestKind::Extended { op } = &last.kind else {
                panic!("in the inner slot");
            };
            let op = op.read().unwrap();
            assert!(matches!(op, ExtendedKind::InMount { api, .. } if api == inner));
        }
        let RequestKind::Observe { cfg } = last.kind.innermost().unwrap() else {
            panic!("an observe");
        };
        let cfg = cfg.read().unwrap();
        assert!(cfg.entries.is_empty() && cfg.patch && cfg.budget.is_none());

        observe(&mut slot, 2, 4, &stop);
        assert_eq!(slot.closable_len, 0);
        let last = slot.module().unwrap().requests.last().unwrap().clone();
        let last = Request::from_ww_bytes(&last).unwrap();
        let RequestKind::Observe { cfg } = last.kind.innermost().unwrap() else {
            panic!("an observe");
        };
        assert!(!cfg.read().unwrap().patch, "the last one stops it");
    }
}

/// The slot can't remember a path longer than its own store, so nothing is opened there; a call still passes.
#[test]
fn an_open_at_a_long_path_is_refused() {
    let mut slot = loaded(Behave::Echo);
    let mut out = Collect::default();
    let longest = [1; PATH_IDS_MAX - API.len()];
    let too_long = [1; PATH_IDS_MAX - API.len() + 1];
    tell(&mut slot, &mut out, 1, &longest, StreamSideband::Open);
    call(&mut slot, &mut out, 2, &too_long);
    assert_eq!(slot.module().unwrap().seen.len(), 2);
    out.0.clear();
    tell(&mut slot, &mut out, 3, &too_long, StreamSideband::Open);
    let refused = Seen::Error(3, err_seq::MOUNT_QUEUE_FULL, "overloaded");
    assert_eq!(seen(&out), [refused]);
    assert_eq!(slot.module().unwrap().seen.len(), 2);
}

/// With the last client gone the module is asked to close what that one left open, and nobody gets an answer.
#[test]
fn a_lost_link_closes_what_is_open() {
    let mut slot = loaded(Behave::Echo);
    let mut out = Collect::default();
    watch(&mut slot, &mut out);
    assert_eq!(slot.module().unwrap().ended, [""; 0]);
    slot.link_lost();
    let module = slot.module().unwrap();
    assert_eq!(module.ended, ["level [4]", "stream [2]"]);
    assert_eq!(module.seen[2..], [(0, vec![4]), (0, vec![2])]);
    slot.link_lost();
    assert_eq!(slot.module().unwrap().ended.len(), 2, "once");

    out.0.clear();
    slot.poll_blocking(&mut out);
    let item = || Seen::Data(vec![3, 1, 2]);
    assert_eq!(seen(&out), [item(), item()], "events, but no answers");
    slot.unload();
    out.0.clear();
    slot.poll_blocking(&mut out);
    assert!(out.0.is_empty(), "nothing was open");
    assert_eq!(slot.counters(), ModuleCounters::default());
}

/// A module that fails when it is asked to close something is unloaded, once.
#[test]
fn a_module_may_fail_at_a_lost_link() {
    let mut slot = loaded(Behave::Echo);
    let mut out = Collect::default();
    watch(&mut slot, &mut out);
    slot.module().unwrap().behave = Behave::Trap;
    slot.link_lost();
    assert!(!slot.is_loaded());
    assert_eq!(slot.counters().faults, 1);
    slot.link_lost();
    out.0.clear();
    slot.poll_blocking(&mut out);
    assert_eq!(seen(&out), [Seen::Close(vec![3, 1, 2])]);
}

/// Past `IN_FLIGHT_MAX` unanswered requests the slot refuses before the module sees one.
#[test]
fn too_many_in_flight_are_refused() {
    let mut slot = loaded(Behave::Defer);
    let mut out = Collect::default();
    for seq in 1..=IN_FLIGHT_MAX as u32 {
        call(&mut slot, &mut out, seq, &[]);
    }
    call(&mut slot, &mut out, 99, &[]);
    assert_eq!(
        seen(&out),
        [Seen::Error(99, err_seq::MOUNT_QUEUE_FULL, "overloaded")]
    );
    assert_eq!(slot.module().unwrap().seen.len(), IN_FLIGHT_MAX);
    assert_eq!(slot.counters().refused, 1);
}

/// Events past the outbox are dropped and counted; the reply still passes.
#[test]
fn a_flood_is_cut_at_the_outbox() {
    let mut slot = loaded(Behave::Flood);
    let mut out = Collect::default();
    call(&mut slot, &mut out, 3, &[]);
    let all = seen(&out);
    assert_eq!(all.last(), Some(&Seen::Value(3, vec![])));
    assert!(all.len() > 2);
    assert_eq!(slot.counters().dropped, 1);
}

/// An event as long as the slot tells the module passes with the slot's path in front, whatever the two paths are.
#[test]
fn the_longest_event_passes() {
    let deep = [ResourceIndex::new(UNib32(7)); 12];
    let far = resource_path([0, 70_000, 1]);
    for api in [&API[..], &deep, &far] {
        let mut slot = Slot::new();
        slot.prefix = Some(MountPrefix::new(PathArray::new(), api).expect("it fits"));
        let len_max = slot.event_len_max();
        let mut prefix = slot.prefix.take().expect("set above");
        for below in [&[][..], &resource_path([2]), &resource_path([9, 1, 300])] {
            let mut is_reached = false;
            for len in 0..MSG {
                let data = [7; MSG];
                let data = TailBytes(&data[..len]);
                let path = RefVec::Slice { slice: below };
                let update = EventKind::PropertyUpdate {
                    path,
                    t: None,
                    missed: None,
                    sample_times: None,
                    data,
                };
                for kind in [EventKind::StreamData { path, data }, update] {
                    let message = event(0, kind);
                    if message.len() <= len_max {
                        let mut buf = [0; MSG];
                        let passed = prefix.rewrite(&message, &mut buf);
                        assert!(passed.is_ok(), "{} of {len_max} bytes", message.len());
                    }
                    is_reached |= message.len() == len_max;
                }
            }
            assert!(is_reached, "no event of {len_max} bytes");
        }
    }
}

/// A reload takes the old module's requests and streams with it, and names the new model's hash.
#[test]
fn a_reload_replaces_the_module() {
    let mut slot = loaded(Behave::Defer);
    let mut out = Collect::default();
    call(&mut slot, &mut out, 2, &[]);
    slot.take_changed();
    let mut next = Fake::new(Behave::Echo);
    next.model = model_of(2);
    let old = slot.load(next).unwrap().expect("the old module");
    assert_eq!(old.seen.len(), 1);
    assert!(slot.take_changed());
    let MountPresence::Up { hash, .. } = slot.presence() else {
        panic!("up");
    };
    let hash: Vec<u8> = hash.no_docs.hash.iter().map(Result::unwrap).collect();
    assert_ne!(hash, api_hash(&model()));
    slot.poll_blocking(&mut out);
    assert_eq!(
        seen(&out),
        [Seen::Error(2, err_seq::MOUNT_BACKEND_GONE, "unavailable")]
    );
}

/// A slot built in place over memory that held something else serves as one made by `new`.
#[test]
fn a_slot_built_in_place_serves() {
    let mut memory = std::boxed::Box::new(core::mem::MaybeUninit::<Slot>::uninit());
    // SAFETY: bytes written into a `MaybeUninit`, never read as a `Slot` before `init`
    unsafe {
        memory
            .as_mut_ptr()
            .cast::<u8>()
            .write_bytes(0xAA, size_of::<Slot>())
    };
    let slot = Slot::init(&mut memory);
    assert!(!slot.is_loaded());
    assert!(!slot.take_changed());
    assert_eq!(slot.counters(), ModuleCounters::default());
    assert!(slot.load(Fake::new(Behave::Echo)).unwrap().is_none());
    let mut out = Collect::default();
    assert_eq!(call(slot, &mut out, 5, &[4, 0]), Answer::Replied);
    assert_eq!(
        seen(&out),
        [Seen::Data(vec![3, 1, 2]), Seen::Value(5, vec![4, 0])]
    );
}

/// The presence names what the model said at load, with its pre-release and build metadata: a module that changes
/// its model later changes nothing, and names past the slot's room are refused.
#[test]
fn presence_is_read_once_at_load() {
    let api = FullVersion::new(
        "mod_api",
        Version::full(0, 2, 1, Some("alpha.1"), Some("zstd.1.5")),
    );
    let mut fake = Fake::new(Behave::Echo);
    fake.model = model_named(api);
    let mut slot = Slot::new();
    assert!(slot.load(fake).unwrap().is_none());
    slot.module().unwrap().model = vec![1, 2, 3];
    let MountPresence::Up {
        api: named, wire, ..
    } = slot.presence()
    else {
        panic!("up");
    };
    assert_eq!(named, api);
    assert_eq!(wire, Some(WireVersion::new(1, 4)));

    let long = "x".repeat(IDENTITY_TEXT_MAX + 1);
    let mut fake = Fake::new(Behave::Echo);
    fake.model = model_named(FullVersion::new(&long, Version::new(0, 1, 0)));
    let (error, _) = slot.load(fake).unwrap_err();
    assert_eq!(error, LoadError::NameTooLong);
    assert!(slot.is_loaded(), "a refused module leaves the loaded one");
}

static NAMES: [&str; 20] = [
    "T0", "T1", "T2", "T3", "T4", "T5", "T6", "T7", "T8", "T9", "T10", "T11", "T12", "T13", "T14",
    "T15", "T16", "T17", "T18", "T19",
];

fn trait_item(id: u32, trait_idx: u32) -> ww_self::ApiItem<'static> {
    ww_self::ApiItem {
        id: UNib32(id),
        kind: ww_self::ApiItemKind::Trait {
            trait_idx: UNib32(trait_idx),
            omitted: None,
        },
        multiplicity: ww_self::Multiplicity::Flat,
        since: None,
        ident: "t",
        docs: RefVec::Slice { slice: &[] },
        optional: None,
        meta: None,
        identity: None,
    }
}

/// A level of crate 1 (`player_api` 0.3.0) named `name`.
fn level<'a>(
    name: &'a str,
    compact_id: Option<u32>,
    items: &'a [ww_self::ApiItem<'a>],
) -> ww_self::ApiLevelLocation<'a> {
    ww_self::ApiLevelLocation::InLine {
        level: ww_self::ApiLevel {
            docs: RefVec::Slice { slice: &[] },
            crate_idx: UNib32(1),
            trait_name: name,
            items: RefVec::Slice { slice: items },
            compact_id: compact_id.map(UNib32),
            meta: None,
        },
        crate_idx: UNib32(1),
    }
}

/// A model whose root `Mod` (`mod_api` 0.2.1) holds `root_items`, the traits they refer to in `traits`.
fn model_with(
    root_items: &[ww_self::ApiItem<'_>],
    traits: &[ww_self::ApiLevelLocation<'_>],
) -> Vec<u8> {
    let crates = [
        FullVersion::new("mod_api", Version::new(0, 2, 1)),
        FullVersion::new("player_api", Version::new(0, 3, 0)),
    ];
    let bundle = ww_self::ApiBundle {
        magic: ww_self::MAGIC,
        ww_self_version: ww_self::VERSION,
        root: ww_self::ApiLevel {
            docs: RefVec::Slice { slice: &[] },
            crate_idx: UNib32(0),
            trait_name: "Mod",
            items: RefVec::Slice { slice: root_items },
            compact_id: None,
            meta: None,
        },
        types: RefVec::Slice { slice: &[] },
        traits: RefVec::Slice { slice: traits },
        ext_crates: RefVec::Slice { slice: &crates },
        root_omitted: None,
        wire: None,
        ext_wire: None,
        settings: None,
        moved_types: None,
        detail: None,
        short_name: None,
        bus: None,
    };
    let mut buf = vec![0u8; 4096];
    let len = bundle.to_ww_bytes(&mut buf).unwrap().len();
    buf.truncate(len);
    buf
}

/// A module whose root `Mod` holds `player: Player` (`player_api` 0.3.0, compact id 77) at id 2.
fn model_with_player() -> Vec<u8> {
    model_with(&[trait_item(2, 0)], &[level("Player", Some(77), &[])])
}

fn with_model(model: Vec<u8>) -> std::boxed::Box<ModuleSlot<Fake, MSG, OUT>> {
    let mut slot: std::boxed::Box<ModuleSlot<Fake, MSG, OUT>> = std::boxed::Box::default();
    let fake = Fake {
        model,
        ..Fake::new(Behave::Echo)
    };
    slot.load(fake).expect("loads");
    slot
}

fn load_error(model: Vec<u8>) -> LoadError {
    let mut slot: std::boxed::Box<ModuleSlot<Fake, MSG, OUT>> = std::boxed::Box::default();
    let fake = Fake {
        model,
        ..Fake::new(Behave::Echo)
    };
    let Err((error, _)) = slot.load(fake) else {
        panic!("refused");
    };
    assert!(!slot.is_loaded());
    error
}

fn player(minor: u32, from_trait: &[ResourceIndex]) -> PathKind<'_> {
    PathKind::GlobalFull {
        gid: FullVersion::new("player_api", Version::new(0, minor, 0)),
        trait_name: "Player",
        path_from_trait: RefVec::Slice { slice: from_trait },
    }
}

fn ids(path: &PathArray<PATH_IDS_MAX>) -> Vec<u32> {
    PathStore::as_slice(path)
        .iter()
        .map(|id| id.get().0)
        .collect()
}

#[test]
fn global_path_reaches_a_module_in_path_order() {
    let (first, later) = (
        with_model(model_with_player()),
        with_model(model_with_player()),
    );
    let later_api = resource_path([5, 1]);
    let mut traits = ModuleTraits::<2>::new();
    traits.slot(&later_api, &later).slot(&API, &first);
    let from = resource_path([4]);
    let not_own = |_: &PathKind<'_>| false;
    let found = traits
        .resolve(&player(3, &from), not_own)
        .expect("into a module");
    assert_eq!(ids(&found), [3, 1, 2, 4], "the first slot in path order");
    assert!(
        traits.resolve(&player(4, &from), not_own).is_none(),
        "another minor"
    );
    let compact = PathKind::GlobalCompact {
        gid: wire_weaver::ww_version::CompactVersion::new(
            wire_weaver::ww_version::GlobalTypeId { id: UNib32(77) },
            0,
            3,
            0,
        ),
        path_from_trait: RefVec::Slice { slice: &[] },
    };
    assert_eq!(
        ids(&traits.resolve(&compact, not_own).expect("by id")),
        [3, 1, 2]
    );
    let root = PathKind::GlobalFull {
        gid: FullVersion::new("mod_api", Version::new(0, 2, 0)),
        trait_name: "Mod",
        path_from_trait: RefVec::Slice { slice: &[] },
    };
    assert_eq!(
        ids(&traits.resolve(&root, not_own).expect("the root")),
        [3, 1]
    );
    assert!(traits.resolve(&PathKind::absolute(&API), not_own).is_none());
}

#[test]
fn own_tree_first() {
    let slot = with_model(model_with_player());
    let mut traits = ModuleTraits::<1>::new();
    traits.slot(&API, &slot);
    assert!(traits.resolve(&player(3, &[]), |_| true).is_none());
}

#[test]
fn an_empty_slot_or_a_long_path_reaches_nothing() {
    let mut slot = with_model(model_with_player());
    let deep = [ResourceIndex::new(UNib32(1)); PATH_IDS_MAX - 2];
    let mut traits = ModuleTraits::<1>::new();
    traits.slot(&API, &slot);
    assert!(
        traits.resolve(&player(3, &deep), |_| false).is_none(),
        "past PATH_IDS_MAX"
    );
    assert!(traits.resolve(&player(3, &[]), |_| false).is_some());
    slot.unload();
    let mut traits = ModuleTraits::<1>::new();
    traits.slot(&API, &slot);
    assert!(
        traits.resolve(&player(3, &[]), |_| false).is_none(),
        "unloaded"
    );
}

/// A model whose traits don't fit the slot's table is refused at load, never served with some of them.
#[test]
fn traits_past_the_table_refuse_the_load() {
    let root: Vec<_> = (0..17).map(|i| trait_item(i, i)).collect();
    let many: Vec<_> = (0..17).map(|i| level(NAMES[i], None, &[])).collect();
    assert_eq!(
        load_error(model_with(&root, &many)),
        LoadError::TooManyTraits
    );
    let fit: Vec<_> = (0..15).map(|i| trait_item(i, i)).collect();
    with_model(model_with(&fit, &many[..15]));

    // a chain of 11 traits, T0 holds T1 holds T2 ..: paths of 1 + 2 + .. + 11 ids, past MODULE_TRAIT_IDS_MAX
    let chain_items: Vec<_> = (0..11).map(|i| [trait_item(0, i + 1)]).collect();
    let chain: Vec<_> = (0..11)
        .map(|i| {
            level(
                NAMES[i],
                None,
                if i < 10 { &chain_items[i][..] } else { &[] },
            )
        })
        .collect();
    assert_eq!(
        load_error(model_with(&[trait_item(0, 0)], &chain)),
        LoadError::TooManyTraits
    );

    // a trait that holds itself: deeper than MODULE_TRAIT_DEPTH_MAX
    let itself = [trait_item(0, 0)];
    let looped = [level("Loop", None, &itself)];
    assert_eq!(
        load_error(model_with(&[trait_item(0, 0)], &looped)),
        LoadError::TraitsTooDeep
    );
}

#[test]
#[should_panic(expected = "at most N slots")]
fn more_slots_than_room_panics() {
    let slot = with_model(model_with_player());
    let mut traits = ModuleTraits::<1>::new();
    traits.slot(&API, &slot).slot(&API, &slot);
}

/// `kind` reads a property of the mounted `api`.
fn assert_is_read_for(kind: &RequestKind<'_>, api: ApiTag) {
    let RequestKind::Extended { op } = kind else {
        panic!("{kind:?}");
    };
    let Ok(ExtendedKind::InMount { api: named, kind }) = op.read() else {
        panic!("{op:?}");
    };
    assert!(named == api);
    assert!(matches!(kind.read(), Ok(RequestKind::Read)));
}

#[test]
fn request_goes_on_at_the_slots_path() {
    let slot = with_model(model_with_player());
    let mut traits = ModuleTraits::<1>::new();
    traits.slot(&API, &slot);
    let from = resource_path([4]);
    let mut buf = [0u8; 64];
    let request = Request {
        seq: UVlq32Backfill(9),
        priority: Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: player(3, &from),
        kind: RequestKind::Read,
    };
    let bytes = request.to_ww_bytes(&mut buf).unwrap().to_vec();
    let mut out = [0u8; 64];
    let rewritten = traits
        .request_into_mount(&bytes, |_| false, &mut out)
        .expect("fits")
        .expect("into the slot");
    let back = Request::from_ww_bytes(rewritten).unwrap();
    assert_eq!(back.seq.0, 9);
    let PathKind::Absolute { path } = back.path_kind else {
        panic!("an absolute path");
    };
    let path: Vec<u32> = path.iter().map(|id| id.unwrap().get().0).collect();
    assert_eq!(path, [3, 1, 2, 4]);
    assert_is_read_for(&back.kind, slot.api_tag().unwrap());
    assert!(
        traits
            .request_into_mount(&[0xff], |_| false, &mut out)
            .is_ok_and(|rewritten| rewritten.is_none())
    );
    assert!(
        ModuleTraits::<1>::new()
            .request_into_mount(&bytes, |_| false, &mut out)
            .is_ok_and(|rewritten| rewritten.is_none())
    );
    let mut alone = [0u8; 8];
    let rewritten = traits.request_into_mount(&bytes, |_| false, &mut alone);
    assert!(rewritten.is_err(), "no room for the request");
}

/// The tag goes inside of a time.
#[cfg(feature = "timed")]
#[test]
fn a_timed_request_gets_the_tag_inside() {
    let slot = with_model(model_with_player());
    let mut traits = ModuleTraits::<1>::new();
    traits.slot(&API, &slot);
    let from = resource_path([4]);
    let (mut buf, mut out) = ([0u8; 64], [0u8; 64]);
    let timed = Request {
        seq: UVlq32Backfill(9),
        priority: Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: player(3, &from),
        kind: RequestKind::At {
            t: ww_client_server::timed::AT_ONCE,
            kind: RefBox::new(&RequestKind::Read),
        },
    };
    let timed = timed.to_ww_bytes(&mut buf).unwrap().to_vec();
    let rewritten = traits
        .request_into_mount(&timed, |_| false, &mut out)
        .expect("fits")
        .expect("into the slot");
    let back = Request::from_ww_bytes(rewritten).unwrap();
    let RequestKind::At { kind, .. } = back.kind else {
        panic!("{:?}", back.kind);
    };
    assert_is_read_for(&kind.read().unwrap(), slot.api_tag().unwrap());
}
