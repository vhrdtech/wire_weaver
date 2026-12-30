//! A mount slot served in process (SRV-81): code in the firmware's own process, a module, serves the API mounted at
//! a slot (SRV-76), with no link in between. The module is a WireWeaver server reached through bytes only, so a
//! wasm interpreter's host calls implement [Module] as well as a statically linked server ([Linked]) does.
//!
//! [ModuleSlot] holds one module for one front connection: the slot handler hands it each request under the slot's
//! `api` ([ModuleSlot::forward]), and the slot's backend gives it its turns ([ModuleSlot::poll]). It takes the slot's path off each request, calls the module, and sends the module's
//! replies, events and stream items to the client through the handler's [EventOut] with the slot's path in front.
//!
//! A loaded module is untrusted: everything it says is checked before it reaches the parent's [EventOut]. Its model
//! must decode as a `ww_self::ApiBundle`, and the slot hashes it itself: the module's word on its hash is never
//! taken. Each event must decode as an `Event`; a
//! reply or a request's stream data passes only under a seq the module was sent and hasn't answered; an event with
//! a path gets the slot's path in front, so it can't reach the parent's own tree; a joined path past
//! [PATH_IDS_MAX] ids or a message past the slot's buffers is dropped. A module that fails ([ModuleError::Fault]: a
//! wasm trap) is unloaded. Nothing a module sends makes the slot panic.
//!
//! Everything lives in the slot, which is set up in place in a `static` ([ModuleSlot::init]): no heap.
//!
//! On a host, feature `model` adds `ModelModule`: a module serving an API built at run time as a `ww_self` model,
//! its properties' values in a table of the host's (SRV-92).

use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;

use shrink_wrap::prelude::{DeserializeShrinkWrap, ShrinkWrapError};
use shrink_wrap::ref_box::RefBox;
use shrink_wrap::{BufReader, RefVec, UVlq32Backfill};
use wire_weaver::ww_api::mount::MountPresence;
use wire_weaver::ww_version::{ApiHash, ApiHashPair, FullVersion, Version, WireVersion};
use wire_weaver::{
    BlockingEventBuffer, BlockingEventOut, BlockingEventQueue, CallContext, ConnectionId, Context,
    EventBuffer, EventOut, Priority, Route, WireWeaverApiBackend,
};
use ww_client_server::mount::{
    MountAnswer, MountPrefix, MountRequest, PathArray, PathStore, RewriteError, request_at,
};
use ww_client_server::observe::ObserveRequest;
use ww_client_server::{
    Error, ErrorKind, PathKind, Request, RequestKind, ResourceIndex, StreamSideband, err_seq,
};
use ww_self::hash::{SIGNATURE_LEN, api_hash};

use crate::sub_range;

pub mod flat;
mod global_paths;
#[cfg(feature = "model")]
mod model;
pub use flat::INTROSPECT_CHUNK_MAX;
use global_paths::TraitTable;
pub use global_paths::{
    MODULE_TRAIT_DEPTH_MAX, MODULE_TRAIT_IDS_MAX, MODULE_TRAITS_MAX, ModuleTraits,
};
#[cfg(feature = "model")]
pub use model::{ModelError, ModelModule, PropertyRefusal, PropertyTable};

/// Ids in the front's path of anything under a slot: the slot's `api` and the path below it.
pub const PATH_IDS_MAX: usize = 16;
/// Requests sent to a module and not answered yet; more are refused `Overloaded`.
pub const IN_FLIGHT_MAX: usize = 8;
/// Streams open and trait levels observed under a slot at once. The slot remembers each one, to close it when the
/// module or the last client goes, and refuses to open more with `Overloaded`.
pub const CLOSABLE_MAX: usize = 8;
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

/// A WireWeaver server in the firmware's process, served at a mount slot through a [ModuleSlot]: requests go in as
/// bytes, events and replies come out as bytes. A wasm interpreter implements it from its host calls, [Linked] for a
/// server linked into the firmware.
pub trait Module {
    /// The module's model: its server's introspection data without docs and uncompressed, a `ww_self::ApiBundle`
    /// in shrink_wrap bytes with dependency types left out (the generated `WW_SELF_BYTES_NO_DOCS`). The slot reads
    /// the crate, version and wire version a slot's `presence` names from it, and hashes it for the presence's hash:
    /// the server's own `API_HASH_NO_DOCS`, so a generated client of the module's API takes it as known. The same
    /// bytes while the module is loaded.
    fn model(&self) -> &[u8];

    /// Serve `request`, a request at the module's own absolute path. Events go to `events`, the reply is written into
    /// `reply` and returned (empty when there is none yet, or for a request without a seq).
    ///
    /// # Errors
    ///
    /// [ModuleError::Fault] when the module failed (the slot unloads it), [ModuleError::ReplyTooLong] when the
    /// reply doesn't fit `reply`.
    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError>;

    /// The module's turn outside of a request: stream items, observed property updates and deferred replies go to
    /// `events`. Nothing by default.
    ///
    /// # Errors
    ///
    /// [ModuleError::Fault] when the module failed: the slot unloads it.
    fn poll(&mut self, events: &mut Outbox<'_>) -> Result<(), ModuleError> {
        _ = events;
        Ok(())
    }

    /// The parent refused an event of the module that the slot had taken: called once before the next
    /// [poll](Self::poll). A module that sends the last value of something sends it again. Nothing by default.
    fn unsent(&mut self) {}
}

/// Why a [Module] couldn't serve a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ModuleError {
    /// The module failed (a wasm trap, out of fuel): it is unloaded.
    Fault,
    /// The reply doesn't fit the slot's buffer: the request is answered `ResponseSerFailed`.
    ReplyTooLong,
}

/// A server generated with `use_async = false` and linked into the firmware, as a [Module].
pub struct Linked<S> {
    /// The generated server.
    pub server: S,
    /// Its model: the generated `WW_SELF_BYTES_NO_DOCS`, see [Module::model].
    pub model: &'static [u8],
}

impl<S: WireWeaverApiBackend<Medium = ()>> Module for Linked<S> {
    fn model(&self) -> &[u8] {
        self.model
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        events
            .with_queue(|queue| {
                self.server
                    .process_bytes(&CallContext::new(0), queue, (), request, reply)
            })
            .map_err(|_| ModuleError::ReplyTooLong)
    }
}

/// Where a [Module] sends its events: messages behind their headers in the slot's buffer
/// ([wire_weaver::EventBuffer::in_band]), sent through a [wire_weaver::EventQueue], the one type a linked server's
/// dispatcher takes ([Outbox::with_queue]). A message that doesn't fit is dropped and counted
/// ([ModuleCounters::dropped]).
///
/// An event with a path gets the slot's path in front, so the longest one is that much shorter than the slot's `MSG`:
/// [room](Self::room) and `max_message_len` count with it.
pub struct Outbox<'b> {
    buf: &'b mut [u8],
    /// The longest event the slot passes on.
    len_max: usize,
    written: usize,
    dropped: u32,
}

impl<'b> Outbox<'b> {
    fn new(buf: &'b mut [u8]) -> Self {
        Outbox {
            buf,
            len_max: usize::MAX,
            written: 0,
            dropped: 0,
        }
    }

    /// For a slot that passes on events of `len_max` bytes at most.
    fn limited_to(mut self, len_max: usize) -> Self {
        self.len_max = len_max;
        self
    }

    /// Queue `message`, an encoded `Event`: what a wasm interpreter's host call does with the bytes the module
    /// hands it. One without a path may be as long as the slot's `MSG`: whether the slot can pass it on shows later.
    ///
    /// # Errors
    ///
    /// [OutboxFull] when it doesn't fit; it is counted as dropped.
    pub fn push(&mut self, message: &[u8]) -> Result<(), OutboxFull> {
        self.with_limit(usize::MAX, |queue| {
            queue.send_with_blocking(|free| {
                let to = free
                    .get_mut(..message.len())
                    .ok_or(ShrinkWrapError::OutOfBoundsWriteRawSlice)?;
                to.copy_from_slice(message);
                Ok(message.len())
            })
        })
        .map_err(|_| OutboxFull)
    }

    /// Run `f` with a queue over what is left of the buffer, for a server's dispatcher.
    pub fn with_queue<R>(&mut self, f: impl FnOnce(&mut BlockingEventQueue<'_>) -> R) -> R {
        self.with_limit(self.max_message_len(), f)
    }

    /// [with_queue](Self::with_queue) for messages of `len_max` bytes at most.
    fn with_limit<R>(
        &mut self,
        len_max: usize,
        f: impl FnOnce(&mut BlockingEventQueue<'_>) -> R,
    ) -> R {
        let free = self.buf.get_mut(self.written..).unwrap_or_default();
        let buffer = BlockingEventBuffer::in_band_blocking(free).max_message_len(len_max);
        let result = f(&mut buffer.queue());
        self.written += buffer.queued_bytes();
        let dropped = buffer.dropped().saturating_add(buffer.refused());
        self.dropped = self.dropped.saturating_add(dropped);
        result
    }

    /// Bytes an event may have to fit what is left, and to be passed on by the slot.
    pub fn room(&mut self) -> usize {
        let len_max = self.len_max;
        self.with_queue(|queue| queue.buffer().room()).min(len_max)
    }
}

/// An [Outbox] has no room for a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct OutboxFull;

impl BlockingEventOut for Outbox<'_> {
    /// `ser` gets no more bytes than the slot passes on, so a batch it fills them with arrives.
    fn send_with_blocking<F>(&mut self, mut ser: F) -> Result<(), wire_weaver::SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let len_max = self.len_max;
        self.with_queue(|queue| {
            queue.send_with_blocking(|free| {
                let len = free.len().min(len_max);
                ser(free.get_mut(..len).unwrap_or_default())
            })
        })
    }

    fn send_reply_with_blocking<F>(
        &mut self,
        route: Route,
        ser: F,
    ) -> Result<(), wire_weaver::SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        // no path goes in front of a reply
        self.with_limit(usize::MAX, |queue| {
            queue.send_reply_with_blocking(route, ser)
        })
    }

    fn max_message_len(&self) -> usize {
        wire_weaver::in_band_capacity(self.buf.len()).min(self.len_max)
    }
}

/// Why [ModuleSlot::load] refused a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum LoadError {
    /// The model doesn't decode as a `ww_self::ApiBundle`, or names no crate for its root.
    Model,
    /// The crate name, pre-release and build metadata of the model are past [IDENTITY_TEXT_MAX] bytes together.
    NameTooLong,
    /// The model has more traits a global path can reach than [MODULE_TRAITS_MAX], or their paths take more than
    /// [MODULE_TRAIT_IDS_MAX] ids together.
    TooManyTraits,
    /// The model has more trait items than `ww_self::TRAIT_WALK_ITEMS_MAX`, or a trait deeper than
    /// [MODULE_TRAIT_DEPTH_MAX] levels.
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

/// What a client left open under a slot, by its front path.
struct Closable {
    path: PathArray<PATH_IDS_MAX>,
    /// An observed trait level, not a stream.
    is_level: bool,
    /// The request that opened it, until it is answered: with an error, nothing is open. 0 for none.
    opening: u32,
}

impl Closable {
    const EMPTY: Closable = Closable {
        path: PathArray::new(),
        is_level: false,
        opening: 0,
    };
}

/// A [Module] at one mount slot, for one front connection, with every buffer it needs: set it up in place in a
/// `static` with [ModuleSlot::init]. `MSG` is the longest message in and out (the front link's message limit), `OUT`
/// the bytes of the module's events per turn.
///
/// Clients have at most [CLOSABLE_MAX] streams open and trait levels observed under the slot, counted together. A
/// request for one more is refused with `Overloaded` and never reaches the module, and so is one whose path on the
/// front is longer than [PATH_IDS_MAX] ids. A path that is open already can be opened again.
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
    /// The loaded module's API, read from its model at load: the model is never decoded again.
    identity: Identity,
    /// The loaded module's traits for global paths, read from its model at load.
    traits: TraitTable,
    /// The front's path of the slot's `api`, from the requests under it.
    prefix: Option<MountPrefix<PathArray<PATH_IDS_MAX>>>,
    in_flight: [(u32, Route); IN_FLIGHT_MAX],
    in_flight_len: usize,
    /// The streams open and the trait levels observed under the slot.
    closable: [Closable; CLOSABLE_MAX],
    closable_len: usize,
    /// Front paths a gone module left open: each is sent a `Close` sideband.
    closing: [PathArray<PATH_IDS_MAX>; CLOSABLE_MAX],
    closing_len: usize,
    answers: [(u32, Route, Refusal); ANSWERS_MAX],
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
                identity: _,
                traits: _,
                prefix: _,
                in_flight: _,
                in_flight_len: _,
                closable: _,
                closable_len: _,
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
            addr_of_mut!((*at).identity).write(Identity::EMPTY);
            addr_of_mut!((*at).traits).write(TraitTable::EMPTY);
            addr_of_mut!((*at).prefix).write(None);
            let in_flight = addr_of_mut!((*at).in_flight).cast::<(u32, Route)>();
            for i in 0..IN_FLIGHT_MAX {
                in_flight.add(i).write((0, Route::EVENT));
            }
            addr_of_mut!((*at).in_flight_len).write(0);
            let closable = addr_of_mut!((*at).closable).cast::<Closable>();
            let closing = addr_of_mut!((*at).closing).cast::<PathArray<PATH_IDS_MAX>>();
            for i in 0..CLOSABLE_MAX {
                closable.add(i).write(Closable::EMPTY);
                closing.add(i).write(PathArray::new());
            }
            addr_of_mut!((*at).closable_len).write(0);
            addr_of_mut!((*at).closing_len).write(0);
            let answers = addr_of_mut!((*at).answers).cast::<(u32, Route, Refusal)>();
            for i in 0..ANSWERS_MAX {
                answers.add(i).write((0, Route::EVENT, Refusal::Gone));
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
            identity: Identity::EMPTY,
            traits: TraitTable::EMPTY,
            prefix: None,
            in_flight: [(0, Route::EVENT); IN_FLIGHT_MAX],
            in_flight_len: 0,
            closable: [const { Closable::EMPTY }; CLOSABLE_MAX],
            closable_len: 0,
            closing: [const { PathArray::new() }; CLOSABLE_MAX],
            closing_len: 0,
            answers: [(0, Route::EVENT, Refusal::Gone); ANSWERS_MAX],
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
            },
        }
    }

    /// Load `module`, in place of the one loaded before, which is returned: its requests are answered `Unavailable`
    /// and its streams and observed levels closed, as by [unload](Self::unload). The slot's `presence` turns `Up`
    /// with the module's API and the hash of its model, so a client relearns this slot's API when it differs.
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
            let (seq, route) = self.in_flight[i];
            self.answer_refused(seq, route, Refusal::Gone);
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
    /// For the firmware to call once its last session is down; a module can't see that itself.
    ///
    /// It gets a `Close` for each stream and an empty `Observe` for each trait level, without a seq. What it sends
    /// meanwhile goes out at the next [poll](Self::poll).
    pub fn link_lost(&mut self) {
        // a module that fails here is unloaded, with everything that is open
        while let Some(last) = self.closable_len.checked_sub(1) {
            self.closable_len = last;
            let Some(range) = self.closing_request(last) else {
                // can't happen: the request that opened it fitted, and this one is no longer
                self.counters.refused = self.counters.refused.saturating_add(1);
                continue;
            };
            self.reply_seq = 0;
            // nobody waits for an answer, whatever the module says to it
            _ = self.call_module(range);
            self.reply = (0, 0);
        }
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
    fn traits(&self) -> &TraitTable {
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
            hash: ApiHashPair {
                no_docs: ApiHash {
                    hash: RefVec::Slice { slice: &self.hash },
                },
                with_docs: ApiHash {
                    hash: RefVec::Slice { slice: &[] },
                },
            },
            wire,
            // TODO(SRV-129): the slot counts its loads once it checks the API of its requests
            load: None,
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
    pub async fn poll(&mut self, out: &mut impl EventOut) {
        self.poll_module();
        self.flush(out, false).await;
    }

    /// [poll](Self::poll) for a blocking event loop.
    pub fn poll_blocking(&mut self, out: &mut impl BlockingEventOut) {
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
        // what the slot can't remember it could never close
        // in a slot of the module's own API a request may name that API; one whose wrappers don't open opens nothing
        let kind = request.request.kind.innermost().ok();
        let opens = kind.as_ref().and_then(opens);
        if is_busy || (opens == Some(true) && !self.can_track(request.path)) {
            self.refuse(seq, route, Refusal::Overloaded);
            return MountAnswer::Forwarded;
        }
        // a firmware reads no context, and a client's word on who it is never reaches the module
        let mut sent = request.request.clone();
        sent.context = Default::default();
        let base = self.request_buf.as_ptr() as usize;
        let range = match request_at(&sent, request.path, &mut self.request_buf) {
            Ok(bytes) => sub_range(base, MSG, bytes),
            Err(_) => None,
        };
        let Some(range) = range else {
            self.refuse(seq, route, Refusal::TooLong);
            return MountAnswer::Forwarded;
        };
        if seq != 0 {
            self.in_flight[self.in_flight_len] = (seq, route);
            self.in_flight_len += 1;
        }
        if let Some(opens) = opens {
            self.track(request.request, request.path, opens);
        }
        self.reply_seq = seq;
        if let Err(ModuleError::ReplyTooLong) = self.call_module(range)
            && self.take_in_flight(seq).is_some()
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

    /// Remember what `request` opens at `below`, to close it when the module goes, or forget what it closes.
    fn track(&mut self, request: &Request<'_>, below: &[ResourceIndex], opens: bool) {
        let Some(Ok(path)) = self.prefix.as_mut().map(|prefix| prefix.join(below)) else {
            return;
        };
        let known = self.closable[..self.closable_len]
            .iter()
            .position(|c| PathStore::as_slice(&c.path) == path);
        match (opens, known) {
            (true, None) => {
                if let Some(slot) = self.closable.get_mut(self.closable_len)
                    && fill(&mut slot.path, path).is_ok()
                {
                    let kind = request.kind.innermost();
                    slot.is_level = matches!(kind, Ok(RequestKind::Observe { .. }));
                    slot.opening = request.seq.0;
                    self.closable_len += 1;
                }
            }
            // two requests opened it: an error for one of them doesn't close it
            (true, Some(at)) => self.closable[at].opening = 0,
            (false, Some(at)) => self.untrack(at),
            (false, None) => {}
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

    /// Take the request `seq`, which gets its answer now.
    fn take_in_flight(&mut self, seq: u32) -> Option<Route> {
        if let Some(at) = self.opening(seq) {
            self.closable[at].opening = 0;
        }
        let i = self.in_flight[..self.in_flight_len]
            .iter()
            .position(|(s, _)| *s == seq)?;
        let route = self.in_flight[i].1;
        self.in_flight.swap(i, self.in_flight_len - 1);
        self.in_flight_len -= 1;
        Some(route)
    }

    fn in_flight_route(&self, seq: u32) -> Option<Route> {
        self.in_flight[..self.in_flight_len]
            .iter()
            .find(|(s, _)| *s == seq)
            .map(|(_, p)| *p)
    }

    fn refuse(&mut self, seq: u32, route: Route, refusal: Refusal) {
        self.counters.refused = self.counters.refused.saturating_add(1);
        self.answer_refused(seq, route, refusal);
    }

    fn answer_refused(&mut self, seq: u32, route: Route, refusal: Refusal) {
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
            self.answer_refused(answering.seq, answering.route, Refusal::TooLong);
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
            let ser =
                ww_client_server::util::ser_err_event(&mut self.rewrite_buf, seq, refusal.error());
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
                && let Some(route) = self.take_in_flight(seq)
            {
                self.answer_refused(seq, route, Refusal::TooLong);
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
                if is_error && let Some(at) = self.opening(seq) {
                    self.untrack(at);
                }
                self.take_in_flight(seq).map(|route| Answering {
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

/// The crate, version and wire version of a model's root; `None` when it isn't a model.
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
