//! Requests on the wire to a server whose mount slot is loaded again while they are on their way (SRV-129): over any
//! reloads, requests, damage and orders of arrival, no request reaches a module that it doesn't name.

use std::cell::RefCell;
use std::rc::Rc;

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::RefVec;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::ww_api::mount::{LoadCount, MountName, MountPresence};
use wire_weaver::ww_version::{FullVersion, Version, WireVersion};
use ww_client_server::extended::ExtendedKind;
use ww_client_server::mount::{ApiTag, MountAnswer, MountRequest};
use ww_client_server::observe::{ObserveEntry, ObserveMode, ObserveRequestOwned};
use ww_client_server::{
    ErrorKind, Event, EventKind, MultiArgsOwned, MultiIndexOwned, PathKind, PathKindOwned, Request,
    RequestKind, RequestKindOwned, RequestOwned, ResourceIndex, StreamSideband,
};
use ww_device::mount::{Module, ModuleError, ModuleSlot, Outbox};
use ww_si::Bytes;

const MSG: usize = 128;
/// Different APIs of a [Recorder].
const APIS: u8 = 3;
/// Requests on their way at once, at most.
const QUEUE_MAX: usize = 16;
// ids: the parent's slot `hub` 0, its `api` 1
const HUB: u32 = 0;
const API: u32 = 1;

/// What a run saw, so that a replay can tell it reached the interesting parts.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// Requests that reached the module they were built for.
    pub served: usize,
    /// Those of them for the slot of a module.
    pub served_inside: usize,
    /// Requests refused because their module was replaced.
    pub changed: usize,
    /// Commits refused because what they are for was staged in another load, or nothing was since the load.
    pub lost_commits: usize,
    /// Requests that reached a later load of the same API.
    pub same_api: usize,
    /// Damaged requests that reached a module.
    pub damaged: usize,
}

/// A request on its way.
#[derive(Clone)]
struct Sent {
    bytes: Vec<u8>,
    /// The API it names at each slot on its path, and the load when it is a commit that names one.
    names: Vec<(Option<ApiTag>, Option<LoadCount>)>,
    kind: u8,
    is_answered: bool,
    is_damaged: bool,
    /// The load of the outer slot when it was built.
    load: u32,
}

/// What the slot at one depth holds, as this file keeps the books.
#[derive(Clone, Copy)]
struct Layer {
    tag: ApiTag,
    load: LoadCount,
    /// `None` once a damaged request may have been a write.
    is_written: Option<bool>,
}

/// A module that writes down at which depth a request reached it.
struct Recorder {
    model: Vec<u8>,
    depth: usize,
    reached: Reached,
    fails: bool,
}

type Reached = Rc<RefCell<Vec<usize>>>;

fn model(api: u8) -> Vec<u8> {
    let crates = [FullVersion::new(
        "mod_api",
        Version::new(0, 1, u32::from(api)),
    )];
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
        wire: Some(WireVersion::new(1, 0)),
        ext_wire: None,
        settings: None,
        moved_types: None,
        detail: None,
        short_name: None,
        bus: None,
    };
    let mut buf = [0; 256];
    bundle.to_ww_bytes(&mut buf).expect("fits").to_vec()
}

impl Module for Recorder {
    fn model(&self) -> &[u8] {
        &self.model
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        _events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        let request = Request::from_ww_bytes(request).expect("the slot sends requests");
        assert!(
            matches!(request.path_kind, PathKind::Absolute { .. }),
            "the slot sends absolute paths"
        );
        self.reached.borrow_mut().push(self.depth);
        if self.fails {
            return Err(ModuleError::Fault);
        }
        if request.seq.0 == 0 {
            return Ok(&[]);
        }
        let event = Event {
            seq: UVlq32(request.seq.0),
            result: Ok(EventKind::Written),
        };
        Ok(event.to_ww_bytes(reply).expect("fits"))
    }

    fn poll(&mut self, _events: &mut Outbox<'_>) -> Result<(), ModuleError> {
        Ok(())
    }
}

/// What is loaded into a slot: a [Recorder], or a server with a slot of its own.
enum Any {
    Recorder(Recorder),
    Parent(Box<Parent>),
}

impl Module for Any {
    fn model(&self) -> &[u8] {
        match self {
            Any::Recorder(module) => module.model(),
            Any::Parent(_) => &parent_impl::WW_SELF_BYTES_NO_DOCS,
        }
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        match self {
            Any::Recorder(module) => module.process(request, events, reply),
            Any::Parent(parent) => parent
                .process_request_bytes(request, reply, events, ())
                .map_err(|_| ModuleError::ReplyTooLong),
        }
    }

    fn poll(&mut self, events: &mut Outbox<'_>) -> Result<(), ModuleError> {
        match self {
            Any::Recorder(module) => module.poll(events),
            Any::Parent(parent) => {
                parent.hub.poll_blocking(events);
                Ok(())
            }
        }
    }
}

/// The server of `mounts_api`, its `ext` empty.
struct Parent {
    hub: ModuleSlot<Any, MSG, 256>,
    observe: parent_impl::ObserveState,
}

impl Parent {
    fn new() -> Box<Self> {
        Box::new(Parent {
            hub: ModuleSlot::new(),
            observe: parent_impl::ObserveState::new(Default::default()),
        })
    }

    fn get_hub_presence(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<MountPresence<'_>, CommonError<'_>> {
        Value(self.hub.presence())
    }

    fn hub_request(
        &mut self,
        cx: &mut Context<'_, impl BlockingEventOut>,
        request: MountRequest<'_, '_>,
    ) -> MountAnswer<'_> {
        self.hub.forward_blocking(cx, &request)
    }

    fn valid_indices_root_ext(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..0)
    }

    fn get_ext_presence(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<MountPresence<'_>, CommonError<'_>> {
        Value(MountPresence::Absent)
    }

    fn ext_request(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
        _request: MountRequest<'_, '_>,
    ) -> MountAnswer<'_> {
        MountAnswer::Unavailable
    }

    fn ext_index_of(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _key: MountName<'_>,
    ) -> RpcResult<Option<UNib32>> {
        Ready(None)
    }

    fn get_ext_key(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<MountName<'_>, CommonError<'_>> {
        Value(MountName(MaxLen::new("").expect("empty fits")))
    }

    fn mute(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
        Ready(())
    }

    fn observe_state(&mut self) -> &mut parent_impl::ObserveState {
        &mut self.observe
    }
}

mod parent_impl {
    wire_weaver::ww_codegen!(
        mounts_api :: Tv for super::Parent,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
        property_model = "_=get_set",
        introspect = "no_docs",
        multi_req = true
    );
}

struct Discard;

impl BlockingEventOut for Discard {
    fn send_with_blocking<F>(&mut self, mut ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        ser(&mut [0; MSG])?;
        Ok(())
    }
}

const WRITE: u8 = 2;
const COMMIT: u8 = 3;
/// The kinds below may wait for a time.
const TIMED_BELOW: u8 = 4;
/// The kinds from here on are multi requests, which no slot takes.
const MULTI: u8 = 11;
const KINDS: u8 = 13;

fn kind_of(kind: u8) -> RequestKindOwned {
    let data = TailBytesOwned(vec![1, 2]);
    let sideband = |sideband| RequestKindOwned::StreamSideband { sideband };
    let multi_idx = MultiIndexOwned::List(path(&[0]));
    match kind {
        0 => RequestKindOwned::Call { args: data },
        1 => RequestKindOwned::Read,
        WRITE => RequestKindOwned::Write { data },
        COMMIT => RequestKindOwned::Commit,
        4 => sideband(StreamSideband::Open),
        5 => sideband(StreamSideband::Close),
        6 => RequestKindOwned::Observe {
            cfg: Box::new(ObserveRequestOwned {
                entries: vec![ObserveEntry {
                    index: ResourceIndex::new(UNib32(0)),
                    mode: ObserveMode::OnChange {
                        min: ww_client_server::ww_si::Micros::new(UNib32(0)),
                    },
                }],
                patch: true,
                budget: None,
            }),
        },
        7 => RequestKindOwned::Introspect,
        8 => RequestKindOwned::SinkWrite {
            pos: UVlq32(0),
            data,
        },
        9 => RequestKindOwned::SinkWriteUnits {
            units: UVlq64(3),
            pos: UVlq32(0),
            data,
        },
        10 => sideband(StreamSideband::Ack {
            backfill: None,
            have: UVlq64(1),
            grant: Bytes::new(UVlq32(64)),
        }),
        MULTI => RequestKindOwned::MultiRead {
            multi_idx,
            in_each_array_id: None,
        },
        _ => RequestKindOwned::MultiWrite {
            multi_idx,
            in_each_array_id: None,
            multi_data: MultiArgsOwned::Same(vec![1, 2]),
        },
    }
}

fn path(ids: &[u32]) -> Vec<ResourceIndex> {
    ids.iter()
        .map(|id| ResourceIndex::new(UNib32(*id)))
        .collect()
}

/// The server, the books of what its slots hold and what is on its way to them.
struct Run {
    parent: Box<Parent>,
    /// The outer slot, then the one inside.
    layers: Vec<Layer>,
    loads: u32,
    reached: Reached,
    queue: Vec<Sent>,
    seen: Seen,
}

/// `data` is a row of steps of four bytes: load a module, one with a slot, or one into that, unload it, send a request,
/// deliver one of those on their way (any of them, and maybe not for the last time), give the slot its turn, lose the
/// link.
pub fn reload(data: &[u8]) -> Seen {
    let mut run = Run {
        parent: Parent::new(),
        layers: vec![],
        loads: 0,
        reached: Rc::default(),
        queue: vec![],
        seen: Seen::default(),
    };
    for step in data.chunks_exact(4) {
        let (what, arg) = (step[0], step[1]);
        match what % 16 {
            0 => run.load(arg),
            1 => run.load_inside(arg),
            2 => {
                run.parent.hub.unload();
            }
            3..=8 => run.send(what, arg, step[2], step[3]),
            9..=13 => run.deliver(what, arg),
            14 => run.parent.hub.poll_blocking(&mut Discard),
            _ => run.parent.hub.link_lost(),
        }
        run.settle();
    }
    run.seen
}

impl Run {
    fn recorder(&self, arg: u8, depth: usize) -> Any {
        Any::Recorder(Recorder {
            model: model(arg % APIS),
            depth,
            reached: self.reached.clone(),
            fails: arg > 0xF0,
        })
    }

    fn load(&mut self, arg: u8) {
        let module = match arg % 4 {
            3 => Any::Parent(Parent::new()),
            _ => self.recorder(arg / 4, 0),
        };
        assert!(self.parent.hub.load(module).is_ok(), "the model is one");
        self.loads += 1;
        self.layers = vec![layer(&self.parent.hub)];
        assert_eq!(u32::from(self.layers[0].load.0), self.loads % 256);
    }

    fn load_inside(&mut self, arg: u8) {
        let module = self.recorder(arg, 1);
        let Some(Any::Parent(inside)) = self.parent.hub.module() else {
            return;
        };
        assert!(inside.hub.load(module).is_ok(), "the model is one");
        let inside = layer(&inside.hub);
        self.layers.truncate(1);
        self.layers.push(inside);
    }

    /// A client builds a request for the modules it sees now.
    fn send(&mut self, what: u8, arg: u8, how: u8, damage: u8) {
        if self.queue.len() == QUEUE_MAX {
            return;
        }
        let kind = arg % KINDS;
        let has_load = kind == COMMIT && how & 1 != 0;
        let mut names: Vec<_> = self
            .layers
            .iter()
            .map(|l| (Some(l.tag), Some(l.load)))
            .collect();
        if names.is_empty() {
            names.push((None, None));
        }
        for (tag, load) in &mut names {
            *load = load.filter(|_| has_load);
            // it says nothing of its API
            *tag = tag.filter(|_| how & 0x30 != 0);
            if tag.is_none() {
                *load = None;
            }
        }
        let mut ids = [HUB, API].repeat(names.len());
        if kind < MULTI {
            ids.push(u32::from(what % 3));
        }
        let mut request = kind_of(kind);
        for (tag, load) in names.iter().rev() {
            if let Some(load) = load {
                request = request.in_load(*load);
            }
            if let Some(tag) = tag {
                request = request.in_mount(*tag);
            }
        }
        if kind < TIMED_BELOW && how & 2 != 0 {
            request = RequestKindOwned::At {
                t: ww_client_server::timed::AT_ONCE,
                kind: Box::new(request),
            };
        }
        let request = RequestOwned {
            seq: UVlq32Backfill(0),
            priority: Priority::NORMAL.to_wire(),
            context: None,
            path_kind: PathKindOwned::Absolute { path: path(&ids) },
            kind: request,
        };
        let mut bytes = request.to_ww_bytes_owned().expect("a request");
        let is_answered = what.is_multiple_of(2);
        Request::set_seq(&mut bytes, u32::from(is_answered)).expect("room for the seq");
        let is_damaged = how & 0xC0 == 0xC0 && damage != 0;
        if is_damaged {
            let at = usize::from(how & 0x3F) % bytes.len();
            bytes[at] ^= damage;
        }
        self.queue.push(Sent {
            bytes,
            names,
            kind,
            is_answered,
            is_damaged,
            load: self.loads,
        });
    }

    fn deliver(&mut self, what: u8, arg: u8) {
        if self.queue.is_empty() {
            return;
        }
        let at = usize::from(arg) % self.queue.len();
        // a second path may bring it again
        let sent = match what > 0xF0 {
            true => self.queue[at].clone(),
            false => self.queue.remove(at),
        };
        let mut scratch = [0; 2 * MSG];
        let reply = self
            .parent
            .process_request_bytes(&sent.bytes, &mut scratch, &mut Discard, ());
        let answer = match reply {
            Ok(reply) if !reply.is_empty() => {
                let event = Event::from_ww_bytes(reply).expect("the server sends events");
                Some(event.result.map(|_| ()).map_err(|error| error.kind))
            }
            Ok(_) | Err(_) => None,
        };
        let reached = std::mem::take(&mut *self.reached.borrow_mut());
        assert!(reached.len() < 2, "one request reached a module twice");
        if let Some(depth) = reached.first() {
            assert_names(&sent.bytes, &self.layers[..=*depth]);
        }
        if sent.is_damaged {
            self.seen.damaged += reached.len();
            self.layers
                .iter_mut()
                .for_each(|layer| layer.is_written = None);
        } else {
            self.check(&sent, answer.as_ref(), &reached);
        }
    }

    /// The slots took or refused a request that arrived as it was sent exactly when the books say so.
    fn check(
        &mut self,
        sent: &Sent,
        answer: Option<&Result<(), ErrorKind<'_>>>,
        reached: &[usize],
    ) {
        let is_changed = matches!(answer, Some(Err(ErrorKind::MountChanged)));
        let is_commit = sent.kind == COMMIT;
        let refused_at = sent
            .names
            .iter()
            .zip(&self.layers)
            .position(|((tag, load), now)| {
                *tag != Some(now.tag)
                    || load.is_some_and(|load| load != now.load)
                    || (is_commit && now.is_written == Some(false))
            });
        let is_unsure = is_commit && self.layers.iter().any(|now| now.is_written.is_none());
        if sent.kind >= MULTI {
            // the slot it is for takes none; one before that slot judges it as any other, when it is wrapped for it
            let is_refused =
                sent.names[0].0.is_some() && refused_at.is_some_and(|at| at + 1 < sent.names.len());
            assert!(reached.is_empty(), "a multi request went in");
            assert_eq!(is_changed, is_refused && sent.is_answered, "multi");
            return;
        }
        if sent.kind == WRITE {
            let passed = refused_at.unwrap_or(sent.names.len());
            for now in self.layers.iter_mut().take(passed) {
                // a module that fails took nothing, its slot's error is an event; a write without a seq gets no
                // answer, so nothing tells whether it was taken
                if answer.is_some_and(Result::is_ok) || !sent.is_answered {
                    now.is_written = Some(true);
                }
            }
        }
        if is_unsure {
            return;
        }
        if let Some(at) = refused_at {
            assert!(reached.is_empty(), "kind {} arrived", sent.kind);
            assert_eq!(is_changed, sent.is_answered, "kind {}", sent.kind);
            let is_same = sent.names[at].0 == Some(self.layers[at].tag);
            self.seen.lost_commits += usize::from(is_same);
            self.seen.changed += usize::from(!is_same);
        } else {
            assert!(!is_changed, "kind {}", sent.kind);
            self.seen.served += reached.len();
            self.seen.served_inside += reached.iter().sum::<usize>();
            self.seen.same_api += usize::from(!reached.is_empty() && sent.load != self.loads);
        }
    }

    /// The books follow a module that failed or was unloaded.
    fn settle(&mut self) {
        // what the slot itself told a module at the loss of the link
        self.reached.borrow_mut().clear();
        let inside = match self.parent.hub.module() {
            None => 0,
            Some(Any::Parent(inside)) => 1 + usize::from(inside.hub.is_loaded()),
            Some(Any::Recorder(_)) => 1,
        };
        self.layers.truncate(inside);
    }
}

fn layer(slot: &ModuleSlot<Any, MSG, 256>) -> Layer {
    let MountPresence::Up { hash, load, .. } = slot.presence() else {
        panic!("it is loaded");
    };
    Layer {
        tag: ApiTag::of(&hash).expect("a whole hash"),
        load: load.expect("the slot counts its loads"),
        is_written: Some(false),
    }
}

/// The request `bytes`, which reached the module in the last of `layers`, names the API of each and goes through their
/// slots; or it only asks the module what it is.
fn assert_names(bytes: &[u8], layers: &[Layer]) {
    let request = Request::from_ww_bytes(bytes).expect("it was served");
    let PathKind::Absolute { path } = &request.path_kind else {
        panic!("a global path that nothing rewrote");
    };
    let path: Vec<u32> = path.iter().map(|id| id.expect("an id").get().0).collect();
    let mut kind = request.kind;
    if let RequestKind::At { kind: inside, .. } = &kind {
        kind = inside.read().expect("it was served");
    }
    for (depth, layer) in layers.iter().enumerate() {
        let below = path.get(2 * depth..).expect("a path through the slots");
        assert!(below.starts_with(&[HUB, API]), "{path:?}");
        if matches!(kind, RequestKind::Introspect) && below == [HUB, API] {
            assert_eq!(depth + 1, layers.len(), "only the slot asked is open");
            return;
        }
        let RequestKind::Extended { op } = &kind else {
            panic!("a request that names no API arrived");
        };
        let Ok(ExtendedKind::InMount { api, kind: inside }) = op.read() else {
            panic!("a request that names no API arrived");
        };
        assert!(api == layer.tag, "a request for another API arrived");
        kind = inside.read().expect("it was served");
        if let RequestKind::Extended { op } = &kind
            && let Ok(ExtendedKind::InLoad { load, kind: inside }) = op.read()
        {
            assert_eq!(load, layer.load, "a commit for another load arrived");
            kind = inside.read().expect("it was served");
        }
    }
    assert!(
        !matches!(kind, RequestKind::Commit) || layers.iter().all(|l| l.is_written != Some(false)),
        "a commit with nothing staged arrived"
    );
}
