//! The slot of a module: [ModuleSlot], what it refuses and what it counts.

use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;

use shrink_wrap::prelude::{DeserializeShrinkWrap, ShrinkWrapError};
use shrink_wrap::ref_box::RefBox;
use shrink_wrap::{BufReader, RefVec, UVlq32Backfill};
use wire_weaver::ww_api::mount::{LoadCount, MountPresence};
use wire_weaver::ww_version::{ApiHash, ApiHashPair, FullVersion, Version, WireVersion};
use wire_weaver::{
    BlockingEventOut, ConnectionId, Context, EventBuffer, EventOut, Priority, Route,
};
use ww_client_server::extended::ExtendedKind;
use ww_client_server::mount::{
    ApiTag, MountAnswer, MountPrefix, MountRequest, PathArray, PathStore, RewriteError, request_at,
};
use ww_client_server::observe::ObserveRequest;
use ww_client_server::{
    Error, ErrorKind, PathKind, Request, RequestKind, ResourceIndex, StreamSideband, err_seq,
};
use ww_self::hash::{SIGNATURE_LEN, api_hash};

use super::global_paths::TraitTable;
use super::{IN_FLIGHT_MAX, Module, ModuleError, Outbox};
use crate::sub_range;

/// Ids in the front's path of anything under a slot: the slot's `api` and the path below it.
pub const PATH_IDS_MAX: usize = 16;
/// Streams open and trait levels observed under a slot at once. The slot remembers each one, to close it when the
/// module or the last client goes, and refuses to open more with `Overloaded`.
pub const CLOSABLE_MAX: usize = 8;
/// Clients with something open under a slot that are told apart. Any further ones are [MORE_CLIENTS] together.
const CLIENTS_MAX: usize = 7;
/// The bit in [Closable::openers] of the clients past [CLIENTS_MAX]. Nothing tells which of them is the last one to
/// close, so what they opened stays open until [ModuleSlot::link_lost].
const MORE_CLIENTS: u8 = 1 << CLIENTS_MAX;
/// Bytes the slot's path in front of a module's own takes beyond its ids, at most: a longer count of ids, a longer
/// length around them, and the alignment before and behind.
const PATH_EXTRA_MAX: usize = 3;
/// Answers of the slot's own (refusals, requests a gone module left) waiting to be sent.
const ANSWERS_MAX: usize = 2 * IN_FLIGHT_MAX + 2;
/// Bytes of a module's crate name, pre-release and build metadata together, kept by the slot for its `presence`.
pub const IDENTITY_TEXT_MAX: usize = 64;
const _: () = assert!(
    IDENTITY_TEXT_MAX <= u8::MAX as usize,
    "a part's length is a u8"
);

/// Why [ModuleSlot::load] refused a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum LoadError {
    /// The model doesn't decode as a `ww_self::ApiBundle`, or names no crate for its root.
    Model,
    /// The crate name, pre-release and build metadata of the model are past [IDENTITY_TEXT_MAX] bytes together.
    NameTooLong,
    /// The model has more traits a global path can reach than [MODULE_TRAITS_MAX](super::MODULE_TRAITS_MAX), or their
    /// paths take more than [MODULE_TRAIT_IDS_MAX](super::MODULE_TRAIT_IDS_MAX) ids together.
    TooManyTraits,
    /// The model has more trait items than `ww_self::TRAIT_WALK_ITEMS_MAX`, or a trait deeper than
    /// [MODULE_TRAIT_DEPTH_MAX](super::MODULE_TRAIT_DEPTH_MAX) levels.
    TraitsTooDeep,
}

/// What a [ModuleSlot] dropped or refused: a module's misbehavior shows here, never as a panic.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ModuleCounters {
    /// Events of the module that don't decode, or don't fit the slot's buffer with the slot's path in front.
    pub malformed: u32,
    /// Replies and request data under a seq the module wasn't sent or already answered, and replies without a seq.
    pub stray: u32,
    /// Events that didn't fit the outbox.
    pub dropped: u32,
    /// Messages the parent's [EventOut] refused.
    pub unsent: u32,
    /// Requests refused before the module saw them: too many in flight, too much open, too long.
    pub refused: u32,
    /// Answers of the slot's own that didn't fit their queue: such a request is never answered.
    pub lost_answers: u32,
    /// Times the module failed and was unloaded.
    pub faults: u32,
    /// Requests built for another API than the loaded module's, or that don't say for which, and commits of values
    /// staged before the module was loaded: the module never sees them (SRV-129). Answered `MountChanged`, or not at
    /// all when they expect no answer.
    pub stale: u32,
}

/// An answer of the slot's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// The module is gone, or never was.
    Gone,
    /// Too many requests in flight, or too much open.
    Overloaded,
    /// The request, the reply or the rewritten message is too long.
    TooLong,
}

impl Refusal {
    fn error(self) -> Error<'static> {
        match self {
            Refusal::Gone => Error::new(err_seq::MOUNT_BACKEND_GONE, ErrorKind::Unavailable),
            Refusal::Overloaded => Error::new(err_seq::MOUNT_QUEUE_FULL, ErrorKind::Overloaded),
            Refusal::TooLong => Error::new(err_seq::MOUNT_TOO_LONG, ErrorKind::ResponseSerFailed),
        }
    }
}

/// A message the slot sends next, see [ModuleSlot::next_out].
struct Outgoing<'a> {
    bytes: &'a [u8],
    /// A reply, or data of a request: its route, seq and whether it ends the request.
    reply: Option<Answering>,
}

/// What a reply, or data of a request, answers.
#[derive(Debug, Clone, Copy)]
struct Answering {
    route: Route,
    seq: u32,
    /// It ends the request: answered `ResponseSerFailed` when the parent refuses it.
    ends: bool,
}

/// A request [ModuleSlot::start_forward] handed over: [ModuleSlot::answer] turns it into the handler's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "the handler returns `slot.answer(forwarding)`"]
pub struct Forwarding(ForwardingKind);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForwardingKind {
    Unavailable,
    Changed,
    Forwarded,
    /// The reply is in `rewrite_buf`, `reply_len` long.
    Replied,
}

impl From<MountAnswer<'static>> for Forwarding {
    fn from(answer: MountAnswer<'static>) -> Self {
        Forwarding(match answer {
            MountAnswer::Unavailable => ForwardingKind::Unavailable,
            MountAnswer::Changed => ForwardingKind::Changed,
            // `start` hands back no reply
            MountAnswer::Forwarded | MountAnswer::Replied(_) => ForwardingKind::Forwarded,
        })
    }
}

/// A request the module didn't answer yet.
#[derive(Debug, Clone, Copy)]
struct InFlight {
    seq: u32,
    route: Route,
    /// It writes a property, which may be a staged one.
    is_write: bool,
}

impl InFlight {
    const EMPTY: InFlight = InFlight {
        seq: 0,
        route: Route::EVENT,
        is_write: false,
    };
}

/// What clients have open under a slot, by its front path.
struct Closable {
    path: PathArray<PATH_IDS_MAX>,
    /// An observed trait level, not a stream.
    is_level: bool,
    /// The clients that have it open, a bit for each: its place in [ModuleSlot::clients], or [MORE_CLIENTS]. With none
    /// left the module still has to end it, at the slot's next poll.
    openers: u8,
    /// A client left it to the others, so the module has it open, also when it refuses it to all of those.
    is_left: bool,
    /// The client whose request `opening` is.
    opening_by: u8,
    /// A request that opened it for one more client, until it is answered: with an error, that client has nothing
    /// open. 0 for none.
    opening: u32,
}

impl Closable {
    const EMPTY: Closable = Closable {
        path: PathArray::new(),
        is_level: false,
        openers: 0,
        is_left: false,
        opening_by: 0,
        opening: 0,
    };

    /// The request `seq` opens it for `client` too.
    fn open(&mut self, client: u8, seq: u32) {
        let is_open = self.openers & client != 0;
        self.openers |= client;
        if is_open && self.opening_by == client {
            // two requests of the client opened it: an error for one of them doesn't close it
            self.opening = 0;
        } else if !is_open && self.opening == 0 {
            self.opening = seq;
            self.opening_by = client;
        }
    }

    /// `client` no longer has it open. Whether another one does.
    fn close(&mut self, client: u8) -> bool {
        self.openers &= !client;
        if self.opening_by == client {
            self.opening = 0;
        }
        self.is_left |= self.openers != 0;
        self.openers != 0
    }

    /// The module refused the request `opening`. Whether it has it open for somebody else.
    fn refused(&mut self) -> bool {
        self.openers &= !self.opening_by;
        self.opening = 0;
        self.openers != 0 || self.is_left
    }
}

/// A [Module] at one mount slot, for every client of the device, with every buffer it needs: set it up in place in a
/// `static` with [ModuleSlot::init]. `MSG` is the longest message in and out (the front link's message limit), `OUT`
/// the bytes of the module's events per turn.
///
/// Clients have at most [CLOSABLE_MAX] streams open and trait levels observed under the slot, counted together. A
/// request for one more is refused with `Overloaded` and never reaches the module, and so is one whose path on the
/// front is longer than [PATH_IDS_MAX] ids. A path that is open already can be opened again, also by another client.
///
/// What several clients have open ends with the last one: the slot answers the `Close` of any other itself, and passes
/// its empty `Observe` on as one that changes nothing. A client that went without a word counts as closed once
/// [poll](Self::poll) finds its connection gone.
///
/// ```ignore
/// async fn hub_request(&mut self, cx: &mut Context<'_, impl EventOut>, request: MountRequest<'_, '_>) -> MountAnswer<'_> {
///     self.hub.forward(cx, &request).await
/// }
/// // the backend's poll
/// self.hub.poll(out).await;
/// if self.hub.take_changed() { self.mark_changed_hub_presence(); }
/// ```
pub struct ModuleSlot<M, const MSG: usize, const OUT: usize> {
    module: Option<M>,
    /// The hash of the loaded module's model.
    hash: [u8; SIGNATURE_LEN],
    /// The loads so far, for the presence: a client sees by it that a module with the same API is a new one.
    loads: LoadCount,
    /// The module took a write since its load: only then can a commit have something to apply.
    is_written: bool,
    /// The loaded module's API, read from its model at load: the model is never decoded again.
    identity: Identity,
    /// The loaded module's traits for global paths, read from its model at load.
    traits: TraitTable,
    /// The front's path of the slot's `api`, from the requests under it.
    prefix: Option<MountPrefix<PathArray<PATH_IDS_MAX>>>,
    in_flight: [InFlight; IN_FLIGHT_MAX],
    in_flight_len: usize,
    /// The streams open and the trait levels observed under the slot.
    closable: [Closable; CLOSABLE_MAX],
    closable_len: usize,
    /// The connections of the clients in [Closable::openers]. A place is free while nothing is open for its bit.
    clients: [ConnectionId; CLIENTS_MAX],
    /// Front paths a gone module left open: each is sent a `Close` sideband.
    closing: [PathArray<PATH_IDS_MAX>; CLOSABLE_MAX],
    closing_len: usize,
    /// `None` answers a `Close` that the module doesn't get, with `Written`.
    answers: [(u32, Route, Option<Refusal>); ANSWERS_MAX],
    answers_len: usize,
    request_buf: [u8; MSG],
    reply_buf: [u8; MSG],
    /// The reply of the last request: where it starts in `reply_buf`, its length.
    reply: (usize, usize),
    /// The seq of the request `reply` answers.
    reply_seq: u32,
    /// The module's message being checked.
    current: (usize, usize),
    /// The length of the request's reply in `rewrite_buf`, handed back `Replied`.
    reply_len: usize,
    rewrite_buf: [u8; MSG],
    out_buf: [u8; OUT],
    out_len: usize,
    out_read: usize,
    changed: bool,
    /// The parent refused an event, and the module doesn't know yet.
    has_unsent: bool,
    counters: ModuleCounters,
}

impl<M: Module, const MSG: usize, const OUT: usize> Default for ModuleSlot<M, MSG, OUT> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M: Module, const MSG: usize, const OUT: usize> ModuleSlot<M, MSG, OUT> {
    /// An empty slot, built in place: for a slot in a `static` of `MaybeUninit` (`static_cell::StaticCell::uninit`),
    /// nothing of it on the stack and nothing of it in flash. A `static` of [new](Self::new) is placed in `.data`,
    /// its whole size in flash too: the padding of its fields keeps it out of `.bss`.
    pub fn init(slot: &mut MaybeUninit<Self>) -> &mut Self {
        // every field is written below: a new one fails to compile here until it is
        let _ = |s: Self| {
            let ModuleSlot {
                module: _,
                hash: _,
                loads: _,
                is_written: _,
                identity: _,
                traits: _,
                prefix: _,
                in_flight: _,
                in_flight_len: _,
                closable: _,
                closable_len: _,
                clients: _,
                closing: _,
                closing_len: _,
                answers: _,
                answers_len: _,
                request_buf: _,
                reply_buf: _,
                reply: _,
                reply_seq: _,
                current: _,
                reply_len: _,
                rewrite_buf: _,
                out_buf: _,
                out_len: _,
                out_read: _,
                changed: _,
                has_unsent: _,
                counters: _,
            } = s;
        };
        let at = slot.as_mut_ptr();
        // SAFETY: every field written in place, each through its own pointer; an array of `N` items is `N` items one
        // after the other, and zero bytes are a valid `u8`
        unsafe {
            addr_of_mut!((*at).module).write(None);
            addr_of_mut!((*at).hash)
                .cast::<u8>()
                .write_bytes(0, SIGNATURE_LEN);
            addr_of_mut!((*at).loads).write(LoadCount(0));
            addr_of_mut!((*at).is_written).write(false);
            addr_of_mut!((*at).identity).write(Identity::EMPTY);
            addr_of_mut!((*at).traits).write(TraitTable::EMPTY);
            addr_of_mut!((*at).prefix).write(None);
            let in_flight = addr_of_mut!((*at).in_flight).cast::<InFlight>();
            for i in 0..IN_FLIGHT_MAX {
                in_flight.add(i).write(InFlight::EMPTY);
            }
            addr_of_mut!((*at).in_flight_len).write(0);
            let closable = addr_of_mut!((*at).closable).cast::<Closable>();
            let closing = addr_of_mut!((*at).closing).cast::<PathArray<PATH_IDS_MAX>>();
            for i in 0..CLOSABLE_MAX {
                closable.add(i).write(Closable::EMPTY);
                closing.add(i).write(PathArray::new());
            }
            addr_of_mut!((*at).closable_len).write(0);
            addr_of_mut!((*at).clients).write([ConnectionId::LOCAL; CLIENTS_MAX]);
            addr_of_mut!((*at).closing_len).write(0);
            let answers = addr_of_mut!((*at).answers).cast::<(u32, Route, Option<Refusal>)>();
            for i in 0..ANSWERS_MAX {
                answers.add(i).write((0, Route::EVENT, None));
            }
            addr_of_mut!((*at).answers_len).write(0);
            addr_of_mut!((*at).request_buf)
                .cast::<u8>()
                .write_bytes(0, MSG);
            addr_of_mut!((*at).reply_buf)
                .cast::<u8>()
                .write_bytes(0, MSG);
            addr_of_mut!((*at).reply).write((0, 0));
            addr_of_mut!((*at).reply_seq).write(0);
            addr_of_mut!((*at).current).write((0, 0));
            addr_of_mut!((*at).reply_len).write(0);
            addr_of_mut!((*at).rewrite_buf)
                .cast::<u8>()
                .write_bytes(0, MSG);
            addr_of_mut!((*at).out_buf).cast::<u8>().write_bytes(0, OUT);
            addr_of_mut!((*at).out_len).write(0);
            addr_of_mut!((*at).out_read).write(0);
            addr_of_mut!((*at).changed).write(false);
            addr_of_mut!((*at).has_unsent).write(false);
            addr_of_mut!((*at).counters).write(ModuleCounters::default());
            slot.assume_init_mut()
        }
    }

    /// An empty slot.
    pub const fn new() -> Self {
        ModuleSlot {
            module: None,
            hash: [0; SIGNATURE_LEN],
            loads: LoadCount(0),
            is_written: false,
            identity: Identity::EMPTY,
            traits: TraitTable::EMPTY,
            prefix: None,
            in_flight: [InFlight::EMPTY; IN_FLIGHT_MAX],
            in_flight_len: 0,
            closable: [const { Closable::EMPTY }; CLOSABLE_MAX],
            closable_len: 0,
            clients: [ConnectionId::LOCAL; CLIENTS_MAX],
            closing: [const { PathArray::new() }; CLOSABLE_MAX],
            closing_len: 0,
            answers: [(0, Route::EVENT, None); ANSWERS_MAX],
            answers_len: 0,
            request_buf: [0; MSG],
            reply_buf: [0; MSG],
            reply: (0, 0),
            reply_seq: 0,
            current: (0, 0),
            reply_len: 0,
            rewrite_buf: [0; MSG],
            out_buf: [0; OUT],
            out_len: 0,
            out_read: 0,
            changed: false,
            has_unsent: false,
            counters: ModuleCounters {
                malformed: 0,
                stray: 0,
                dropped: 0,
                unsent: 0,
                refused: 0,
                lost_answers: 0,
                faults: 0,
                stale: 0,
            },
        }
    }

    /// Load `module`, in place of the one loaded before, which is returned: its requests are answered `Unavailable`
    /// and its streams and observed levels closed, as by [unload](Self::unload). The slot's `presence` turns `Up`
    /// with the module's API and the hash of its model, so a client relearns this slot's API when it differs, and its
    /// load counter moves. A request on its way that was built for another API is answered `MountChanged` from then on.
    ///
    /// Values staged in the module before are lost. A commit that names its load (`ExtendedKind::InLoad`) is answered
    /// `MountChanged` then. One that names none, as by a global path, is too, but only until something is written to
    /// the new module: from then on it applies that and says nothing of the values lost.
    ///
    /// # Errors
    ///
    /// [LoadError::Model] when the module's model doesn't decode, [LoadError::NameTooLong] when its names don't fit
    /// the slot, [LoadError::TooManyTraits] and [LoadError::TraitsTooDeep] when its traits don't fit the slot's table
    /// for global paths; `module` comes back and the slot stays as it was.
    pub fn load(&mut self, module: M) -> Result<Option<M>, (LoadError, M)> {
        let read = ww_self::ApiBundle::from_ww_bytes(module.model())
            .map_err(|_| LoadError::Model)
            .and_then(|model| Ok((Identity::of(&model)?, TraitTable::of(&model)?)));
        let (identity, traits) = match read {
            Ok(read) => read,
            Err(e) => return Err((e, module)),
        };
        let hash = api_hash(module.model());
        let old = self.unload();
        self.hash = hash;
        self.loads = self.loads.next();
        self.is_written = false;
        self.identity = identity;
        self.traits = traits;
        self.module = Some(module);
        self.changed = true;
        Ok(old)
    }

    /// Unload the module and return it: each request it didn't answer is answered `Unavailable`, each stream opened
    /// and each trait level observed under the slot gets a `Close` sideband, at the next
    /// [forward](Self::forward) or [poll](Self::poll). The slot's `presence` turns `Absent`.
    pub fn unload(&mut self) -> Option<M> {
        let module = self.module.take()?;
        self.changed = true;
        for i in 0..self.in_flight_len {
            let InFlight { seq, route, .. } = self.in_flight[i];
            self.answer_itself(seq, route, Some(Refusal::Gone));
        }
        self.in_flight_len = 0;
        for i in 0..self.closable_len {
            match self.closing.get_mut(self.closing_len) {
                Some(slot) => {
                    slot.clone_from(&self.closable[i].path);
                    self.closing_len += 1;
                }
                None => self.counters.lost_answers = self.counters.lost_answers.saturating_add(1),
            }
        }
        self.closable_len = 0;
        // what the module sent and the slot didn't pass on yet is gone with it
        self.out_len = 0;
        self.out_read = 0;
        self.reply = (0, 0);
        self.has_unsent = false;
        Some(module)
    }

    /// No client is left: the module closes its streams and stops what is observed, as when each client had said so.
    /// For the firmware to call once its last session is down, to have that done right away and also for clients the
    /// slot doesn't tell apart. A module can't see that itself.
    ///
    /// It gets a `Close` for each stream and an empty `Observe` for each trait level, without a seq. What it sends
    /// meanwhile goes out at the next [poll](Self::poll).
    pub fn link_lost(&mut self) {
        // a module that fails here is unloaded, with everything that is open
        while let Some(last) = self.closable_len.checked_sub(1) {
            self.end(last);
        }
    }

    /// The client on `connection` is gone, and others may be left: the module closes what only that one had open, as
    /// by [link_lost](Self::link_lost).
    ///
    /// [poll](Self::poll) finds such clients by itself when its `out` is the sink of a `ww_device` server, or passes
    /// [EventOut::is_gone] on to one. Any other firmware calls this when a session goes down, with
    /// [SessionEvent::connection](crate::SessionEvent::connection). Each server numbers its connections from 1, so a
    /// slot behind several servers calls [link_lost](Self::link_lost) once all their sessions are down instead.
    ///
    /// The slot tells 7 clients with something open apart. What any further one opened stays open until
    /// [link_lost](Self::link_lost).
    pub fn connection_lost(&mut self, connection: ConnectionId) {
        if let Some(client) = self.client(connection) {
            self.leave_all(client);
            self.end_left();
        }
    }

    /// Whatever `client` has open is left to the others.
    #[inline(never)]
    fn leave_all(&mut self, client: u8) {
        for closable in &mut self.closable[..self.closable_len] {
            if closable.openers & client != 0 {
                closable.close(client);
            }
        }
    }

    /// Have the module end what the clients that `is_gone` tells of left behind, and whatever else nobody has open.
    fn end_gone(&mut self, is_gone: impl Fn(ConnectionId) -> bool) {
        let openers = self.openers();
        for i in (0..CLIENTS_MAX).filter(|i| openers & (1 << i) != 0) {
            if is_gone(self.clients[i]) {
                self.leave_all(1 << i);
            }
        }
        self.end_left();
    }

    /// Have the module end what no client has open anymore.
    fn end_left(&mut self) {
        // a module that fails here is unloaded, with everything that is open
        while let Some(at) = self.closable[..self.closable_len]
            .iter()
            .position(|c| c.openers == 0)
        {
            self.end(at);
        }
    }

    /// Forget `closable[at]` and have the module end it.
    #[inline(never)]
    fn end(&mut self, at: usize) {
        self.untrack(at);
        // it is right behind the others now
        let Some(range) = self.closing_request(self.closable_len) else {
            // can't happen: the request that opened it fitted, and this one is no longer
            self.counters.refused = self.counters.refused.saturating_add(1);
            return;
        };
        self.reply_seq = 0;
        // nobody waits for an answer, whatever the module says to it
        _ = self.call_module(range);
        self.reply = (0, 0);
    }

    /// Write the request that ends `closable[at]` into `request_buf`, for the module: its place there.
    fn closing_request(&mut self, at: usize) -> Option<(usize, usize)> {
        let closable = self.closable.get(at)?;
        let slot_ids = self.prefix.as_ref()?.path().len();
        let below = PathStore::as_slice(&closable.path).get(slot_ids..)?;
        let nothing = ObserveRequest {
            entries: RefVec::Slice { slice: &[] },
            patch: false,
            budget: None,
        };
        let kind = if closable.is_level {
            RequestKind::Observe {
                cfg: RefBox::new(&nothing),
            }
        } else {
            RequestKind::StreamSideband {
                sideband: StreamSideband::Close,
            }
        };
        let request = Request {
            seq: UVlq32Backfill(0),
            priority: Priority::NORMAL.to_wire(),
            context: Default::default(),
            path_kind: PathKind::absolute(below),
            kind,
        };
        let base = self.request_buf.as_ptr() as usize;
        let bytes = request_at(&request, below, &mut self.request_buf).ok()?;
        sub_range(base, MSG, bytes)
    }

    /// Whether a module is loaded.
    pub fn is_loaded(&self) -> bool {
        self.module.is_some()
    }

    /// The loaded module's traits, for global paths into it ([ModuleTraits]).
    pub(super) fn traits(&self) -> &TraitTable {
        &self.traits
    }

    /// The loaded module.
    pub fn module(&mut self) -> Option<&mut M> {
        self.module.as_mut()
    }

    /// The slot's `presence`, what its `get_<slot>_presence` handler answers: `Up` with the crate, version and wire
    /// version of the module's model and the hash the slot computed of it, `Absent` with nothing loaded.
    pub fn presence(&self) -> MountPresence<'_> {
        if self.module.is_none() {
            return MountPresence::Absent;
        }
        let Some((api, wire)) = self.identity.get() else {
            return MountPresence::Absent;
        };
        MountPresence::Up {
            api,
            hash: self.api_hash(),
            wire,
            load: Some(self.loads),
        }
    }

    /// The hash of the loaded module's model, as the presence names it.
    fn api_hash(&self) -> ApiHashPair<'_> {
        ApiHashPair {
            no_docs: ApiHash {
                hash: RefVec::Slice { slice: &self.hash },
            },
            with_docs: ApiHash {
                hash: RefVec::Slice { slice: &[] },
            },
        }
    }

    /// The tag of the loaded module's API, which requests into the slot carry.
    pub(super) fn api_tag(&self) -> Option<ApiTag> {
        ApiTag::of(&self.api_hash())
    }

    /// Whether `request` was built for the loaded module (SRV-129). One that doesn't say is not, but for an
    /// `Introspect` of the slot's `api`: it asks what the API is.
    fn is_for_this_api(&self, request: &MountRequest<'_, '_>) -> bool {
        match request.api {
            Some(api) => self.api_tag() == Some(api),
            None => {
                request.path.is_empty() && matches!(request.request.kind, RequestKind::Introspect)
            }
        }
    }

    /// Whether the slot's `presence` changed since the last call: a module was loaded or unloaded, or failed. The
    /// backend then calls `mark_changed_<slot>_presence()`.
    pub fn take_changed(&mut self) -> bool {
        core::mem::take(&mut self.changed)
    }

    /// What the slot dropped or refused so far.
    pub fn counters(&self) -> ModuleCounters {
        self.counters
    }

    /// Send `request` to the module and the module's events to the client through `cx`, for the slot's
    /// `<slot>_request` handler of an async server. The module's reply comes back `Replied`, the request's own
    /// reply, so it needs no room among the server's events; `Unavailable` with nothing loaded. The answer borrows
    /// the slot: a handler that uses the slot after the module's turn calls [start_forward](Self::start_forward)
    /// and [answer](Self::answer) instead.
    pub async fn forward<O: EventOut, Med: Copy>(
        &mut self,
        cx: &mut Context<'_, O, Med>,
        request: &MountRequest<'_, '_>,
    ) -> MountAnswer<'_> {
        let forwarding = self.start_forward(cx, request).await;
        self.answer(forwarding)
    }

    /// [forward](Self::forward) for a server generated with `use_async = false`.
    pub fn forward_blocking<O: BlockingEventOut, Med: Copy>(
        &mut self,
        cx: &mut Context<'_, O, Med>,
        request: &MountRequest<'_, '_>,
    ) -> MountAnswer<'_> {
        let forwarding = self.start_forward_blocking(cx, request);
        self.answer(forwarding)
    }

    /// [forward](Self::forward) up to the answer, which [answer](Self::answer) gives: the slot is free in between.
    pub async fn start_forward<O: EventOut, Med: Copy>(
        &mut self,
        cx: &mut Context<'_, O, Med>,
        request: &MountRequest<'_, '_>,
    ) -> Forwarding {
        let started = self.start(request, cx.call().connection);
        self.flush(cx, true).await;
        if let Some(stray) = self.take_reply() {
            let bytes = self.rewrite_buf.get(..stray).unwrap_or_default();
            if cx
                .send_with(|scratch| copy_into(bytes, scratch))
                .await
                .is_err()
            {
                self.unsent(None);
            }
        } else if self.reply_len > 0 {
            return Forwarding(ForwardingKind::Replied);
        }
        self.flush(cx, false).await;
        Forwarding::from(started)
    }

    /// [start_forward](Self::start_forward) for a server generated with `use_async = false`.
    pub fn start_forward_blocking<O: BlockingEventOut, Med: Copy>(
        &mut self,
        cx: &mut Context<'_, O, Med>,
        request: &MountRequest<'_, '_>,
    ) -> Forwarding {
        let started = self.start(request, cx.call().connection);
        self.flush_blocking(cx, true);
        if let Some(stray) = self.take_reply() {
            let bytes = self.rewrite_buf.get(..stray).unwrap_or_default();
            if cx
                .send_with_blocking(|scratch| copy_into(bytes, scratch))
                .is_err()
            {
                self.unsent(None);
            }
        } else if self.reply_len > 0 {
            return Forwarding(ForwardingKind::Replied);
        }
        self.flush_blocking(cx, false);
        Forwarding::from(started)
    }

    /// The answer to the request [start_forward](Self::start_forward) handed over, for the handler to return. A
    /// `Replied` reply stays in the slot until its next request or poll, so the answer is taken before that;
    /// later it is `Unavailable`.
    pub fn answer(&self, forwarding: Forwarding) -> MountAnswer<'_> {
        match forwarding.0 {
            ForwardingKind::Unavailable => MountAnswer::Unavailable,
            ForwardingKind::Changed => MountAnswer::Changed,
            ForwardingKind::Forwarded => MountAnswer::Forwarded,
            ForwardingKind::Replied => match self.rewrite_buf.get(..self.reply_len) {
                Some(reply) if !reply.is_empty() => MountAnswer::Replied(reply),
                _ => MountAnswer::Unavailable,
            },
        }
    }

    /// Check and rewrite the module's reply to the request just called into `rewrite_buf`. A reply to the request
    /// sets `reply_len`; a message the module returned that answers nothing (an event under seq 0) is returned, its
    /// length, to be sent as an event.
    fn take_reply(&mut self) -> Option<usize> {
        self.reply_len = 0;
        if self.reply.1 == 0 {
            return None;
        }
        self.current = core::mem::take(&mut self.reply);
        match self.check(true)? {
            (len, Some(_)) => {
                self.reply_len = len;
                None
            }
            (len, None) => Some(len),
        }
    }

    /// The module's turn outside of a request, and the slot's own answers: for the backend's poll.
    ///
    /// What clients that are gone had open ends here, where `out` tells of them ([EventOut::is_gone]).
    pub async fn poll(&mut self, out: &mut impl EventOut) {
        self.end_gone(|connection| out.is_gone(connection));
        self.poll_module();
        self.flush(out, false).await;
    }

    /// [poll](Self::poll) for a blocking event loop.
    pub fn poll_blocking(&mut self, out: &mut impl BlockingEventOut) {
        self.end_gone(|connection| out.is_gone(connection));
        self.poll_module();
        self.flush_blocking(out, false);
    }

    /// Send `request`, which came on `connection`, to the module.
    fn start(
        &mut self,
        request: &MountRequest<'_, '_>,
        connection: ConnectionId,
    ) -> MountAnswer<'static> {
        if self.module.is_none() {
            return MountAnswer::Unavailable;
        }
        let seq = request.request.seq.0;
        // a commit may say in which load its values were staged; what is inside goes to the module
        let in_load = request.request.kind.in_load().ok().flatten();
        let inside = in_load
            .as_ref()
            .map_or(&request.request.kind, |(_, kind)| kind);
        // in a slot of the module's own API a request may name that API: what it does there counts
        let kind = inside.innermost().ok();
        // what was staged before the load is gone with the module before, so the commit would apply nothing. The load
        // it names doesn't tell: the count starts again with the device
        let is_lost_commit = matches!(kind, Some(RequestKind::Commit)) && !self.may_have_staged();
        let is_other_load = in_load
            .as_ref()
            .is_some_and(|(load, _)| *load != self.loads);
        if is_lost_commit || is_other_load || !self.is_for_this_api(request) {
            self.counters.stale = self.counters.stale.saturating_add(1);
            return match seq {
                0 => MountAnswer::Forwarded,
                _ => MountAnswer::Changed,
            };
        }
        let route = Route::reply(Priority::from(request.request.priority), connection);
        match request.prefix_in(PathArray::new()) {
            Ok(Some(prefix)) => self.prefix = Some(prefix),
            Ok(None) | Err(_) => return MountAnswer::Unavailable,
        }
        // TODO(TR-24): a module's effect caps are checked here, before it sees the request; every effect passes now
        // two hosts of a device pick their seqs alone (TR-28): a second request under a seq in flight is refused, so
        // the module's answer can't reach the wrong one
        let is_busy = seq != 0
            && (self.in_flight_len >= IN_FLIGHT_MAX || self.in_flight_route(seq).is_some());
        // what the slot can't remember it could never close; a request whose wrappers don't open opens nothing
        let mut opens = kind.as_ref().and_then(opens);
        if is_busy || (opens == Some(true) && !self.can_track(request.path)) {
            self.refuse(seq, route, Refusal::Overloaded);
            return MountAnswer::Forwarded;
        }
        // a firmware reads no context, and a client's word on who it is never reaches the module
        let mut sent = request.request.clone();
        sent.context = Default::default();
        if let Some((_, kind)) = in_load {
            sent.kind = kind;
        }
        let is_left = opens == Some(false) && self.leave(request.path, connection);
        if is_left && !matches!(kind, Some(RequestKind::Observe { .. })) {
            self.answer_itself(seq, route, None);
            return MountAnswer::Forwarded;
        }
        let base = self.request_buf.as_ptr() as usize;
        let mut range = None;
        let mut write = |sent: &Request<'_>| {
            let bytes = request_at(sent, request.path, &mut self.request_buf).ok();
            range = bytes.and_then(|bytes| sub_range(base, MSG, bytes));
        };
        if is_left {
            // the others go on observing: the module tells what they have
            opens = None;
            write_empty_patch(&sent, &mut write);
        } else {
            write(&sent);
        }
        let Some(range) = range else {
            self.refuse(seq, route, Refusal::TooLong);
            return MountAnswer::Forwarded;
        };
        let is_write = kind.as_ref().is_some_and(is_write);
        if seq == 0 {
            // nothing tells whether the module takes it
            self.is_written |= is_write;
        } else {
            self.in_flight[self.in_flight_len] = InFlight {
                seq,
                route,
                is_write,
            };
            self.in_flight_len += 1;
        }
        if let Some(opens) = opens {
            self.track(request.request, request.path, opens, connection);
        }
        self.reply_seq = seq;
        if let Err(ModuleError::ReplyTooLong) = self.call_module(range)
            && self.take_in_flight(seq, false).is_some()
        {
            self.refuse(seq, route, Refusal::TooLong);
        }
        // a module that failed is unloaded with its requests, this one included
        MountAnswer::Forwarded
    }

    /// The longest event of the module that fits `MSG` bytes with the slot's path in front of its own.
    fn event_len_max(&self) -> usize {
        let ids = self.prefix.as_ref().map_or(&[][..], MountPrefix::path);
        let nibbles: usize = ids.iter().map(|id| id.get().len_nibbles()).sum();
        MSG.saturating_sub(nibbles.div_ceil(2) + PATH_EXTRA_MAX)
    }

    /// Call the module with the request at `range` of `request_buf`; its events land after those not sent yet.
    fn call_module(&mut self, range: (usize, usize)) -> Result<(), ModuleError> {
        let len_max = self.event_len_max();
        let Some(module) = self.module.as_mut() else {
            return Err(ModuleError::Fault);
        };
        let request = self
            .request_buf
            .get(range.0..range.0 + range.1)
            .unwrap_or_default();
        let free = self.out_buf.get_mut(self.out_len..).unwrap_or_default();
        let mut outbox = Outbox::new(free).limited_to(len_max);
        let base = self.reply_buf.as_ptr() as usize;
        let result = module.process(request, &mut outbox, &mut self.reply_buf);
        let (written, dropped) = (outbox.written, outbox.dropped);
        self.counters.dropped = self.counters.dropped.saturating_add(dropped);
        let reply = match result {
            // a reply outside of the buffer it was given is a broken module
            Ok(reply) => sub_range(base, MSG, reply).ok_or(ModuleError::Fault),
            Err(e) => Err(e),
        };
        match reply {
            Ok(reply) => {
                self.out_len += written;
                self.reply = reply;
                Ok(())
            }
            Err(ModuleError::ReplyTooLong) => {
                self.out_len += written;
                Err(ModuleError::ReplyTooLong)
            }
            Err(ModuleError::Fault) => {
                self.fault();
                Err(ModuleError::Fault)
            }
        }
    }

    fn poll_module(&mut self) {
        let len_max = self.event_len_max();
        let Some(module) = self.module.as_mut() else {
            return;
        };
        let free = self.out_buf.get_mut(self.out_len..).unwrap_or_default();
        let mut outbox = Outbox::new(free).limited_to(len_max);
        if core::mem::take(&mut self.has_unsent) {
            module.unsent();
        }
        let result = module.poll(&mut outbox);
        let (written, dropped) = (outbox.written, outbox.dropped);
        self.counters.dropped = self.counters.dropped.saturating_add(dropped);
        match result {
            Ok(()) => self.out_len += written,
            Err(_) => self.fault(),
        }
    }

    fn fault(&mut self) {
        self.counters.faults = self.counters.faults.saturating_add(1);
        self.unload();
    }

    /// Whether there is room to remember what is opened at `below`, or it is known already.
    fn can_track(&mut self, below: &[ResourceIndex]) -> bool {
        let Some(Ok(path)) = self.prefix.as_mut().map(|prefix| prefix.join(below)) else {
            return false;
        };
        let mut tracked = self.closable[..self.closable_len].iter();
        self.closable_len < CLOSABLE_MAX || tracked.any(|c| PathStore::as_slice(&c.path) == path)
    }

    /// Remember what `request` opens at `below` for the client on `connection`, to close it when the module goes, or
    /// forget what its last client closes: [leave](Self::leave) took any other.
    fn track(
        &mut self,
        request: &Request<'_>,
        below: &[ResourceIndex],
        opens: bool,
        connection: ConnectionId,
    ) {
        let Some(Ok(path)) = self.prefix.as_mut().map(|prefix| prefix.join(below)) else {
            return;
        };
        let known = self.closable[..self.closable_len]
            .iter()
            .position(|c| PathStore::as_slice(&c.path) == path);
        if !opens {
            if let Some(at) = known {
                self.untrack(at);
            }
            return;
        }
        let at = known.unwrap_or(self.closable_len);
        if known.is_none() {
            let Some(slot) = self.closable.get_mut(at) else {
                return;
            };
            if fill(&mut slot.path, path).is_err() {
                return;
            }
            let kind = request.kind.innermost();
            slot.is_level = matches!(kind, Ok(RequestKind::Observe { .. }));
            (slot.openers, slot.opening, slot.is_left) = (0, 0, false);
        }
        // before the new one counts as open: a client's place is free while nothing is open for its bit
        let client = self.client_to_open(connection);
        self.closable_len = self.closable_len.max(at + 1);
        self.closable[at].open(client, request.seq.0);
    }

    /// The client on `connection` ends what is at `below`: whether others still have it open, so that the module must
    /// not hear of it.
    fn leave(&mut self, below: &[ResourceIndex], connection: ConnectionId) -> bool {
        let client = self.client(connection).unwrap_or(0);
        let Some(Ok(path)) = self.prefix.as_mut().map(|prefix| prefix.join(below)) else {
            return false;
        };
        let mut tracked = self.closable[..self.closable_len].iter_mut();
        let Some(closable) = tracked.find(|c| PathStore::as_slice(&c.path) == path) else {
            return false;
        };
        let is_left = closable.openers & !client != 0;
        if is_left {
            closable.close(client);
        }
        is_left
    }

    /// The clients with something open, a bit for each.
    fn openers(&self) -> u8 {
        let closable = self.closable[..self.closable_len].iter();
        closable.fold(0, |openers, c| openers | c.openers)
    }

    /// The bit of the client on `connection`, when it has something open and is told apart.
    fn client(&self, connection: ConnectionId) -> Option<u8> {
        let openers = self.openers();
        let mut clients = (0..CLIENTS_MAX).filter(|i| openers & (1 << i) != 0);
        let at = clients.find(|i| self.clients[*i] == connection)?;
        Some(1 << at)
    }

    /// The bit of the client on `connection`, which opens something.
    fn client_to_open(&mut self, connection: ConnectionId) -> u8 {
        if let Some(client) = self.client(connection) {
            return client;
        }
        let openers = self.openers();
        match (0..CLIENTS_MAX).find(|i| openers & (1 << i) == 0) {
            Some(free) => {
                self.clients[free] = connection;
                1 << free
            }
            None => MORE_CLIENTS,
        }
    }

    /// Forget what is open at the path of the event just rewritten: the module closed it.
    fn forget_closable(&mut self) {
        let Some(prefix) = self.prefix.as_ref() else {
            return;
        };
        let path = prefix.joined();
        if let Some(i) = self.closable[..self.closable_len]
            .iter()
            .position(|c| PathStore::as_slice(&c.path) == path)
        {
            self.untrack(i);
        }
    }

    /// Forget `closable[at]`.
    fn untrack(&mut self, at: usize) {
        self.closable.swap(at, self.closable_len - 1);
        self.closable_len -= 1;
    }

    /// What the request `seq` opened, until that request is answered: its place in `closable`.
    fn opening(&self, seq: u32) -> Option<usize> {
        self.closable[..self.closable_len]
            .iter()
            .position(|c| seq != 0 && c.opening == seq)
    }

    /// Take the request `seq`, which gets its answer now, an error of the module's or not.
    fn take_in_flight(&mut self, seq: u32, is_error: bool) -> Option<Route> {
        if let Some(at) = self.opening(seq) {
            self.closable[at].opening = 0;
        }
        let i = self.in_flight[..self.in_flight_len]
            .iter()
            .position(|request| request.seq == seq)?;
        let InFlight {
            route, is_write, ..
        } = self.in_flight[i];
        self.is_written |= is_write && !is_error;
        self.in_flight.swap(i, self.in_flight_len - 1);
        self.in_flight_len -= 1;
        Some(route)
    }

    fn in_flight_route(&self, seq: u32) -> Option<Route> {
        self.in_flight[..self.in_flight_len]
            .iter()
            .find(|request| request.seq == seq)
            .map(|request| request.route)
    }

    /// Whether a commit can have something to apply: the module took a write since its load, or didn't answer one yet.
    fn may_have_staged(&self) -> bool {
        let mut in_flight = self.in_flight[..self.in_flight_len].iter();
        self.is_written || in_flight.any(|request| request.is_write)
    }

    fn refuse(&mut self, seq: u32, route: Route, refusal: Refusal) {
        self.counters.refused = self.counters.refused.saturating_add(1);
        self.answer_itself(seq, route, Some(refusal));
    }

    /// Answer the request `seq` with `refusal`, or with `Written`.
    fn answer_itself(&mut self, seq: u32, route: Route, refusal: Option<Refusal>) {
        if seq == 0 {
            return;
        }
        match self.answers.get_mut(self.answers_len) {
            Some(slot) => {
                *slot = (seq, route, refusal);
                self.answers_len += 1;
            }
            None => self.counters.lost_answers = self.counters.lost_answers.saturating_add(1),
        }
    }

    /// Send what [next_out](Self::next_out) gives, the module's reply too unless `keep_reply`.
    async fn flush(&mut self, out: &mut impl EventOut, keep_reply: bool) {
        // `rewrite_buf` is written again: a reply kept for `answer` is gone
        self.reply_len = 0;
        while let Some(next) = self.next_out(keep_reply) {
            let reply = next.reply;
            let bytes = next.bytes;
            let sent = match reply {
                Some(answering) => out.send_reply_bytes(answering.route, bytes).await,
                None => out.send_with(|scratch| copy_into(bytes, scratch)).await,
            };
            if sent.is_err() {
                self.unsent(reply);
            }
        }
    }

    fn flush_blocking(&mut self, out: &mut impl BlockingEventOut, keep_reply: bool) {
        self.reply_len = 0;
        while let Some(next) = self.next_out(keep_reply) {
            let reply = next.reply;
            let sent = match reply {
                Some(answering) => out.send_reply_bytes_blocking(answering.route, next.bytes),
                None => out.send_with_blocking(|scratch| copy_into(next.bytes, scratch)),
            };
            if sent.is_err() {
                self.unsent(reply);
            }
        }
    }

    /// The parent refused a message: a request it ended is answered `ResponseSerFailed`, unless that is what was
    /// refused. The module is told of an event at its next turn.
    fn unsent(&mut self, reply: Option<Answering>) {
        self.counters.unsent = self.counters.unsent.saturating_add(1);
        self.has_unsent |= reply.is_none();
        if let Some(answering) = reply.filter(|a| a.ends) {
            self.answer_itself(answering.seq, answering.route, Some(Refusal::TooLong));
        }
    }

    /// The next message to send: the `Close` sidebands a gone module left, the slot's own answers, then the module's
    /// events and reply (left for [take_reply](Self::take_reply) when `keep_reply`), each checked and rewritten into
    /// `rewrite_buf`.
    fn next_out(&mut self, keep_reply: bool) -> Option<Outgoing<'_>> {
        while self.closing_len > 0 {
            self.closing_len -= 1;
            let path = PathStore::as_slice(&self.closing[self.closing_len]);
            let ser = ww_client_server::util::ser_stream_sideband_event(
                &mut self.rewrite_buf,
                0,
                path,
                StreamSideband::Close,
            );
            match ser.map(<[u8]>::len) {
                Ok(len) => {
                    return Some(Outgoing {
                        bytes: &self.rewrite_buf[..len],
                        reply: None,
                    });
                }
                Err(_) => self.counters.lost_answers = self.counters.lost_answers.saturating_add(1),
            }
        }
        while self.answers_len > 0 {
            self.answers_len -= 1;
            let (seq, route, refusal) = self.answers[self.answers_len];
            let buf = &mut self.rewrite_buf;
            let ser = match refusal {
                Some(refusal) => ww_client_server::util::ser_err_event(buf, seq, refusal.error()),
                None => ww_client_server::util::ser_written_event(buf, seq),
            };
            match ser.map(<[u8]>::len) {
                // never answered again when the parent refuses it: `false`
                Ok(len) => {
                    return Some(Outgoing {
                        bytes: &self.rewrite_buf[..len],
                        reply: Some(Answering {
                            route,
                            seq,
                            ends: false,
                        }),
                    });
                }
                Err(_) => self.counters.lost_answers = self.counters.lost_answers.saturating_add(1),
            }
        }
        loop {
            let from_reply = match self.next_message() {
                Some(range) => {
                    self.current = range;
                    false
                }
                None if self.reply.1 > 0 && !keep_reply => {
                    self.current = core::mem::take(&mut self.reply);
                    true
                }
                None => {
                    self.out_len = 0;
                    self.out_read = 0;
                    return None;
                }
            };
            if let Some((len, reply)) = self.check(from_reply) {
                return Some(Outgoing {
                    bytes: &self.rewrite_buf[..len],
                    reply,
                });
            }
        }
    }

    /// The range of the next message in the outbox.
    fn next_message(&mut self) -> Option<(usize, usize)> {
        let rest = self.out_buf.get(self.out_read..self.out_len)?;
        let Some((event, tail)) = EventBuffer::first_entry(rest) else {
            // an outbox wrote it, so it ends with a whole message: nothing past it is read
            self.out_read = self.out_len;
            return None;
        };
        let len = event.bytes().len();
        let end = self.out_len - tail.len();
        self.out_read = end;
        Some((end - len, len))
    }

    /// Check the module's message at `current` (of `reply_buf` when `from_reply`, else of `out_buf`) and rewrite it
    /// into `rewrite_buf`: its length there and, for a reply or request data, its route, seq and whether it ends
    /// its request. `None` when it is dropped.
    fn check(&mut self, from_reply: bool) -> Option<(usize, Option<Answering>)> {
        let (start, len) = self.current;
        let from = if from_reply {
            &self.reply_buf[..]
        } else {
            &self.out_buf[..]
        };
        let bytes = from.get(start..start + len).unwrap_or_default();
        // the reply of a request answers it, whatever seq it names
        let peeked = if from_reply {
            Some(self.reply_seq)
        } else {
            BufReader::new(bytes).read_uvlq32().ok()
        };
        let is_error = is_error(bytes);
        let rewritten = match self.prefix.as_mut() {
            Some(prefix) => prefix.rewrite(bytes, &mut self.rewrite_buf).ok(),
            None => None,
        };
        let Some(rewritten) = rewritten else {
            self.counters.malformed = self.counters.malformed.saturating_add(1);
            // a request whose answer can't pass is answered here, so the client doesn't wait for it
            if let Some(seq) = peeked.filter(|seq| *seq != 0)
                && let Some(route) = self.take_in_flight(seq, is_error)
            {
                self.answer_itself(seq, route, Some(Refusal::TooLong));
            }
            return None;
        };
        let (len, seq, last, path, closes) = (
            rewritten.bytes.len(),
            rewritten.seq,
            rewritten.last,
            rewritten.path,
            rewritten.closes,
        );
        // a module answers only what it was sent: a reply under another seq could pose as the answer to a request
        // of the same client to the parent itself
        let reply = match seq {
            0 if path => {
                if closes {
                    self.forget_closable();
                }
                None
            }
            seq if seq != 0 && last => {
                if is_error
                    && let Some(at) = self.opening(seq)
                    && !self.closable[at].refused()
                {
                    self.untrack(at);
                }
                self.take_in_flight(seq, is_error).map(|route| Answering {
                    route,
                    seq,
                    ends: true,
                })
            }
            seq if seq != 0 => self.in_flight_route(seq).map(|route| Answering {
                route,
                seq,
                ends: false,
            }),
            _ => {
                self.counters.stray = self.counters.stray.saturating_add(1);
                return None;
            }
        };
        if seq != 0 && reply.is_none() {
            self.counters.stray = self.counters.stray.saturating_add(1);
            return None;
        }
        Some((len, reply))
    }
}

/// Whether a request opens a stream or observes a level (`true`), or ends that (`false`); `None` for any other.
fn opens(kind: &RequestKind<'_>) -> Option<bool> {
    match kind {
        RequestKind::StreamOpen { .. }
        | RequestKind::StreamSideband {
            sideband: StreamSideband::Open,
        } => Some(true),
        RequestKind::StreamSideband {
            sideband: StreamSideband::Close,
        } => Some(false),
        // `entries: [], patch: false` stops observing the level; one that doesn't decode may start it
        RequestKind::Observe { cfg } => Some(
            !cfg.read()
                .is_ok_and(|cfg| cfg.entries.is_empty() && !cfg.patch),
        ),
        _ => None,
    }
}

/// Hand `write` the request `sent`, an `Observe` in the wrappers of any inner slots, with an empty patch in its place:
/// the module answers it with what the level's settings are, and changes none.
#[inline(never)]
fn write_empty_patch(sent: &Request<'_>, write: &mut dyn FnMut(&Request<'_>)) {
    // as deep as the slots, which `innermost` read already
    if let RequestKind::Extended { op } = &sent.kind
        && let Ok(ExtendedKind::InMount { api, kind }) = op.read()
        && let Ok(kind) = kind.read()
    {
        let mut inner = sent.clone();
        inner.kind = kind;
        return write_empty_patch(&inner, &mut |inside| {
            let op = ExtendedKind::InMount {
                api,
                kind: RefBox::new(&inside.kind),
            };
            let mut outer = inside.clone();
            outer.kind = RequestKind::Extended {
                op: RefBox::new(&op),
            };
            write(&outer);
        });
    }
    let nothing = ObserveRequest {
        entries: RefVec::Slice { slice: &[] },
        patch: true,
        budget: None,
    };
    let mut patch = sent.clone();
    patch.kind = RequestKind::Observe {
        cfg: RefBox::new(&nothing),
    };
    write(&patch);
}

/// Whether a request writes a property.
fn is_write(kind: &RequestKind<'_>) -> bool {
    matches!(kind, RequestKind::Write { .. })
}

/// Whether `event` is an error, by the flag after its seq.
fn is_error(event: &[u8]) -> bool {
    let mut rd = BufReader::new(event);
    rd.read_uvlq32().is_ok() && rd.read_bool() == Ok(false)
}

fn copy_into(message: &[u8], scratch: &mut [u8]) -> Result<usize, ShrinkWrapError> {
    let to = scratch
        .get_mut(..message.len())
        .ok_or(ShrinkWrapError::OutOfBoundsWriteRawSlice)?;
    to.copy_from_slice(message);
    Ok(message.len())
}

fn fill(store: &mut PathArray<PATH_IDS_MAX>, path: &[ResourceIndex]) -> Result<(), RewriteError> {
    store.truncate(0);
    for id in path {
        store.push(*id)?;
    }
    Ok(())
}

/// The crate, version and wire version of a module's model, copied out of it.
#[derive(Clone, Copy)]
struct Identity {
    /// The crate name, then the pre-release, then the build metadata.
    text: [u8; IDENTITY_TEXT_MAX],
    crate_len: u8,
    pre_len: Option<u8>,
    build_len: Option<u8>,
    major: u32,
    minor: u32,
    patch: u32,
    wire: Option<WireVersion>,
}

impl Identity {
    const EMPTY: Identity = Identity {
        text: [0; IDENTITY_TEXT_MAX],
        crate_len: 0,
        pre_len: None,
        build_len: None,
        major: 0,
        minor: 0,
        patch: 0,
        wire: None,
    };

    /// Reads the identity of the root of `model`.
    fn of(model: &ww_self::ApiBundle<'_>) -> Result<Identity, LoadError> {
        let (api, wire) = root_identity(model).ok_or(LoadError::Model)?;
        let mut identity = Identity {
            major: api.version.major.0,
            minor: api.version.minor.0,
            patch: api.version.patch.0,
            wire,
            ..Identity::EMPTY
        };
        let mut at = 0;
        let mut put = |part: &str| -> Result<u8, LoadError> {
            let to = identity
                .text
                .get_mut(at..at + part.len())
                .ok_or(LoadError::NameTooLong)?;
            to.copy_from_slice(part.as_bytes());
            at += part.len();
            Ok(u8::try_from(part.len()).expect("bounded by IDENTITY_TEXT_MAX"))
        };
        let crate_len = put(api.crate_id)?;
        let pre_len = api.version.pre.map(&mut put).transpose()?;
        let build_len = api.version.build.map(&mut put).transpose()?;
        identity.crate_len = crate_len;
        identity.pre_len = pre_len;
        identity.build_len = build_len;
        Ok(identity)
    }

    /// The identity as a slot's `presence` names it; `None` only for text that isn't UTF-8, which [of](Self::of)
    /// never stores.
    fn get(&self) -> Option<(FullVersion<'_>, Option<WireVersion>)> {
        let mut rest = &self.text[..];
        let mut take = |len: u8| -> Option<&str> {
            let (part, after) = rest.split_at_checked(usize::from(len))?;
            rest = after;
            core::str::from_utf8(part).ok()
        };
        let crate_id = take(self.crate_len)?;
        let pre = match self.pre_len {
            Some(len) => Some(take(len)?),
            None => None,
        };
        let build = match self.build_len {
            Some(len) => Some(take(len)?),
            None => None,
        };
        let version = Version::full(self.major, self.minor, self.patch, pre, build);
        Some((FullVersion::new(crate_id, version), self.wire))
    }
}

/// The crate, version and wire version of a model's root; `None` when it isn't a model.
fn root_identity<'m>(
    bundle: &ww_self::ApiBundle<'m>,
) -> Option<(FullVersion<'m>, Option<WireVersion>)> {
    if bundle.magic != ww_self::MAGIC {
        return None;
    }
    let index = usize::try_from(bundle.root.crate_idx.0).ok()?;
    let api = bundle.ext_crates.iter().nth(index)?.ok()?;
    let declared = bundle
        .ext_wire
        .and_then(|wires| wires.iter().nth(index).and_then(Result::ok).flatten());
    let wire = match declared {
        None if index == 0 => bundle.wire,
        declared => declared,
    };
    Some((api, wire))
}

#[cfg(test)]
mod tests;
