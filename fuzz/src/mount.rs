//! A mount slot whose module is replaced while requests are on their way (SRV-129): over any reloads, requests and
//! orders of arrival, no request reaches a module with another API than the one it was built for.

use std::cell::RefCell;
use std::rc::Rc;

use wire_weaver::shrink_wrap::prelude::*;
use wire_weaver::shrink_wrap::ref_box::RefBox;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{RefVec, UNib32, UVlq32, UVlq32Backfill};
use wire_weaver::ww_api::mount::{LoadCount, MountPresence};
use wire_weaver::ww_version::{FullVersion, Version, WireVersion};
use wire_weaver::{BlockingEventOut, Context, Priority, SendError};
use ww_client_server::extended::ExtendedKind;
use ww_client_server::mount::{ApiTag, MountAnswer, MountRequest};
use ww_client_server::observe::{ObserveEntry, ObserveMode, ObserveRequest};
use ww_client_server::{
    Event, EventKind, PathKind, Request, RequestKind, ResourceIndex, StreamSideband,
};
use ww_device::mount::{Module, ModuleError, ModuleSlot, Outbox};

const MSG: usize = 128;
/// Different APIs a module can have.
const APIS: u8 = 3;
/// Requests on their way at once, at most.
const QUEUE_MAX: usize = 16;

/// What a run saw, so that a replay can tell it reached the interesting parts.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// Requests that reached the module they were built for.
    pub served: usize,
    /// Requests refused because their module was replaced.
    pub changed: usize,
    /// Commits refused because what they are for was staged in another load, or nothing was since the load.
    pub lost_commits: usize,
    /// Requests that reached a later load of the same API.
    pub same_api: usize,
}

/// A request on its way: `None` for the API when it names none.
#[derive(Clone, Copy)]
struct Sent {
    /// The number of the request, the last id of its path: how the module tells which one it got.
    number: u32,
    built_for: Option<Loaded>,
    tag: Option<ApiTag>,
    /// The load a commit names.
    load: Option<LoadCount>,
    kind: u8,
    is_answered: bool,
}

/// One load of a module.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Loaded {
    api: u8,
    load: u32,
}

/// A module that writes down which requests reach it.
struct Recorder {
    model: Vec<u8>,
    reached: Rc<RefCell<Vec<u32>>>,
    fails: bool,
}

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
        let PathKind::Absolute { path } = &request.path_kind else {
            panic!("the slot sends absolute paths");
        };
        let number = path.iter().next().expect("below the root").expect("an id");
        self.reached.borrow_mut().push(number.get().0);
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

/// The parent, its slot and what is on its way to it.
struct Run {
    slot: Box<ModuleSlot<Recorder, MSG, 256>>,
    loaded: Option<Loaded>,
    loads: u32,
    is_written: bool,
    reached: Rc<RefCell<Vec<u32>>>,
    queue: Vec<Sent>,
    /// All requests that ever were on their way, by their number.
    sent: Vec<Sent>,
    seen: Seen,
}

/// `data` is a row of steps of two bytes: load a module, unload it, send a request, deliver one of those on their
/// way (any of them, and maybe not for the last time), give the slot its turn, lose the link.
pub fn reload(data: &[u8]) -> Seen {
    let mut run = Run {
        slot: Box::new(ModuleSlot::new()),
        loaded: None,
        loads: 0,
        is_written: false,
        reached: Rc::default(),
        queue: vec![],
        sent: vec![],
        seen: Seen::default(),
    };
    for step in data.chunks_exact(2) {
        let (what, arg) = (step[0], step[1]);
        match what % 16 {
            0 | 1 => run.load(arg),
            2 => {
                run.slot.unload();
                run.loaded = None;
            }
            3..=8 => run.send(what, arg),
            9..=13 => run.deliver(what, arg),
            14 => run.slot.poll_blocking(&mut Discard),
            _ => run.slot.link_lost(),
        }
        run.check();
    }
    run.seen
}

impl Run {
    fn load(&mut self, arg: u8) {
        let api = arg % APIS;
        let module = Recorder {
            model: model(api),
            reached: self.reached.clone(),
            fails: arg > 0xF0,
        };
        assert!(self.slot.load(module).is_ok(), "the model is one");
        self.loads += 1;
        self.is_written = false;
        self.loaded = Some(Loaded {
            api,
            load: self.loads,
        });
        let MountPresence::Up { load, .. } = self.slot.presence() else {
            panic!("it is loaded");
        };
        let load = load.expect("the slot counts its loads");
        assert_eq!(u32::from(load.0), self.loads % 256);
    }

    /// A client builds a request for the module it sees now.
    fn send(&mut self, what: u8, arg: u8) {
        if self.queue.len() == QUEUE_MAX {
            return;
        }
        let (tag, load) = match self.slot.presence() {
            MountPresence::Up { hash, load, .. } if arg < 0xE0 => (ApiTag::of(&hash), load),
            _ => (None, None),
        };
        let kind = arg % 8;
        let sent = Sent {
            number: u32::try_from(self.sent.len()).expect("a short run"),
            built_for: self.loaded.filter(|_| tag.is_some()),
            tag,
            load: load.filter(|_| kind == COMMIT && arg < 0x80),
            kind,
            is_answered: what % 2 == 0,
        };
        self.sent.push(sent);
        self.queue.push(sent);
    }

    fn deliver(&mut self, what: u8, arg: u8) {
        if self.queue.is_empty() {
            return;
        }
        let at = usize::from(arg) % self.queue.len();
        // a second path may bring it again
        let sent = match what > 0xF0 {
            true => self.queue[at],
            false => self.queue.remove(at),
        };
        let entries = [ObserveEntry {
            index: ResourceIndex::new(UNib32(0)),
            mode: ObserveMode::OnChange {
                min: ww_client_server::ww_si::Micros::new(UNib32(0)),
            },
        }];
        let observe = ObserveRequest {
            entries: RefVec::Slice { slice: &entries },
            patch: true,
            budget: None,
        };
        let data = TailBytes(&[1, 2]);
        let kind = match sent.kind {
            0 => RequestKind::Call { args: data },
            1 => RequestKind::Read,
            WRITE => RequestKind::Write { data },
            COMMIT => RequestKind::Commit,
            4 => RequestKind::StreamSideband {
                sideband: StreamSideband::Open,
            },
            5 => RequestKind::StreamSideband {
                sideband: StreamSideband::Close,
            },
            6 => RequestKind::Observe {
                cfg: RefBox::new(&observe),
            },
            _ => RequestKind::Introspect,
        };
        let in_load = sent.load.map(|load| ExtendedKind::InLoad {
            load,
            kind: RefBox::new(&kind),
        });
        let kind = match &in_load {
            Some(op) => RequestKind::Extended {
                op: RefBox::new(op),
            },
            None => kind.clone(),
        };
        let path = [3, 1, sent.number].map(|id| ResourceIndex::new(UNib32(id)));
        let seq = if sent.is_answered { sent.number + 1 } else { 0 };
        let request = Request {
            seq: UVlq32Backfill(seq),
            priority: Priority::NORMAL.to_wire(),
            context: None,
            path_kind: PathKind::absolute(&path),
            kind,
        };
        let request = MountRequest {
            request: &request,
            path: &path[2..],
            api: sent.tag,
        };
        let stale = self.slot.counters().stale;
        let mut out = Discard;
        let mut cx = Context::new(seq, (), &mut out);
        let is_changed = matches!(
            self.slot.forward_blocking(&mut cx, &request),
            MountAnswer::Changed
        );
        let is_stale = self.slot.counters().stale > stale;
        assert_eq!(is_changed, is_stale && sent.is_answered);

        // refused for its API exactly when it isn't the loaded one's
        let is_same = |now: Loaded| sent.built_for.is_some_and(|old| old.api == now.api);
        // the count of the slot wraps
        let is_other_load = sent
            .load
            .is_some_and(|load| u32::from(load.0) != self.loads % 256);
        let is_lost = is_other_load || (sent.kind == COMMIT && !self.is_written);
        let expected = self.loaded.is_some_and(|now| !is_same(now) || is_lost);
        assert_eq!(is_stale, expected, "kind {}", sent.kind);
        let Some(now) = self.loaded else { return };
        if !is_same(now) {
            self.seen.changed += 1;
        } else if is_lost {
            self.seen.lost_commits += 1;
        } else {
            self.seen.same_api += usize::from(sent.built_for != Some(now));
            self.is_written |= sent.kind == WRITE;
        }
    }

    /// Each request that reached the module was built for its API.
    fn check(&mut self) {
        for number in self.reached.borrow_mut().drain(..) {
            let sent = self.sent[number as usize];
            let (built_for, now) = (sent.built_for, self.loaded);
            assert!(built_for.is_some(), "a request that names no API arrived");
            assert!(
                built_for.map(|l| l.api) == now.map(|l| l.api),
                "a request for another API arrived"
            );
            self.seen.served += 1;
        }
        // it failed
        if !self.slot.is_loaded() {
            self.loaded = None;
        }
    }
}
