//! A finished API, served.

use core::ops::Range;

use shrink_wrap::BufWriter;
use shrink_wrap::prelude::{DeserializeShrinkWrap, ShrinkWrapError};
use wire_weaver::ww_version::{ApiHash, ApiHashPair, FullVersion, ImageFacts, Version};
use wire_weaver::{
    BlockingEventOut, BlockingEventQueue, CallContext, CommonError, ConnectionId,
    CriticalSectionRawMutex, EventOut, EventQueue, WireWeaverApiBackend, WireWeaverAsyncApiBackend,
};
use ww_client_server::Request;
use ww_device::mount::flat::{
    Answered, Called, FlatApi, FlatItem, Introspections, Refusal, answer_request, introspect_chunk,
    introspect_failed,
};
use ww_device::mount::{Module, ModuleError, Outbox};
use ww_device::{Instant, LinkConfig};
use ww_self::hash::{SIGNATURE_LEN, api_hash};

use crate::cell::too_long;
use crate::error::{SETUP_ERROR, SetupError, SetupErrorKind};
use crate::model::{WIRE, has_docs, write_model};
use crate::observe::{Ask, Attempt, Watches};
use crate::queue::{CallQueue, REPLY_LEN_MAX, Runner};
use crate::registry::{Entry, Kind, Runs, Table};

/// Bytes at the front of a storage's model buffer: the hashes of the model without and with docs.
pub(crate) const HASHES_LEN: usize = 2 * SIGNATURE_LEN;

/// An API put together by a [Registry](crate::Registry), served as the whole device: the backend of `ww_device`'s
/// servers, blocking and async, with [link_config](Self::link_config). The items are at the root: `setpoint`.
///
/// After a mistake while the API was put together it serves the read-only property `setup_error` alone, a text that
/// names the item and says what is wrong: ``two items are named `temp` ``.
///
/// # Methods
///
/// The firmware's loop runs them with the [runner](Self::runner), and [poll](Self::poll) beside each poll of the server
/// sends what they returned.
///
/// # Live values
///
/// The same [poll](Self::poll) sends observed properties that changed and the batches of open streams.
pub struct Frozen {
    entries: &'static Table,
    calls: &'static CallQueue,
    /// What clients get, with docs.
    model: &'static [u8],
    /// Bytes of the storage's buffer in use.
    model_len: usize,
    hashes: ApiHashPair<'static>,
    version: FullVersion<'static>,
    error: Option<SetupError>,
    watches: Watches,
}

/// An API put together by a [Registry](crate::Registry), served in a mount slot of a device with an API of its own.
///
/// The slot reads the model without docs as well, so the [Storage](crate::Storage) holds both. The slot's event
/// buffer (`OUT` of the [ModuleSlot](ww_device::mount::ModuleSlot)) holds 160 bytes at least.
pub struct FrozenModule {
    api: Frozen,
    /// The API's identity is its hash.
    no_docs: &'static [u8],
    introspections: Introspections,
    clock: fn() -> Instant,
}

/// What a [Registry](crate::Registry) hands over.
pub(crate) struct Finished {
    pub entries: &'static Table,
    pub calls: &'static CallQueue,
    pub model: &'static mut [u8],
    pub name: &'static str,
    pub doc: &'static str,
    pub version: Version<'static>,
    pub error: Option<SetupError>,
}

/// Which models stay in the storage.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Keep {
    /// The one with docs: the other is only hashed, then written over.
    WithDocs,
    Both,
}

/// Bytes of the models in the buffer: the one without docs, and where the one with docs is when there are docs.
struct Written {
    no_docs: usize,
    with_docs: Option<Range<usize>>,
}

/// Write the models of `entries` into `buf` and their hashes into `hashes`.
fn write_models(
    buf: &mut [u8],
    hashes: &mut [[u8; SIGNATURE_LEN]; 2],
    version: &FullVersion<'static>,
    doc: &'static str,
    entries: &Table,
    keep: Keep,
) -> Result<Written, SetupErrorKind> {
    let [hash, hash_with_docs] = hashes;
    let no_docs = write_model(buf, version, None, entries)?;
    *hash = api_hash(buf.get(..no_docs).unwrap_or_default());
    if !has_docs(doc, entries) {
        return Ok(Written {
            no_docs,
            with_docs: None,
        });
    }
    let start = match keep {
        Keep::WithDocs => 0,
        Keep::Both => no_docs,
    };
    let free = buf.get_mut(start..).unwrap_or_default();
    let len = write_model(free, version, Some(doc), entries)?;
    *hash_with_docs = api_hash(free.get(..len).unwrap_or_default());
    Ok(Written {
        no_docs,
        with_docs: Some(start..start + len),
    })
}

impl FrozenModule {
    pub(crate) fn new(finished: Finished, clock: fn() -> Instant) -> Self {
        let (api, no_docs) = Frozen::build(finished, Keep::Both);
        FrozenModule {
            api,
            no_docs,
            introspections: Introspections::default(),
            clock,
        }
    }

    /// The API: its error, its model and the length of that.
    pub fn api(&self) -> &Frozen {
        &self.api
    }
}

impl Frozen {
    pub(crate) fn new(finished: Finished) -> Self {
        Self::build(finished, Keep::WithDocs).0
    }

    /// The API and its model without docs, which is only there when both are kept.
    fn build(finished: Finished, keep: Keep) -> (Self, &'static [u8]) {
        let Finished {
            mut entries,
            calls,
            model,
            name,
            doc,
            version,
            mut error,
        } = finished;
        let version = FullVersion::new(name, version);
        // a storage has room for the hashes and the model of the error at least, which a test holds it to
        let (hashes, buf) = model.split_at_mut_checked(HASHES_LEN).unwrap_or_default();
        let mut made = [[0; SIGNATURE_LEN]; 2];
        let mut written = None;
        if error.is_none() {
            match write_models(buf, &mut made, &version, doc, entries, keep) {
                Ok(models) => written = Some(models),
                Err(kind) => error = Some(SetupError { kind, item: name }),
            }
        }
        if error.is_some() {
            entries = &SETUP_ERROR;
            written = write_models(buf, &mut made, &version, "", entries, keep).ok();
        }
        let written = written.unwrap_or(Written {
            no_docs: 0,
            with_docs: None,
        });
        hashes.copy_from_slice(made.as_flattened());

        let hashes: &'static [u8] = hashes;
        let (hash, hash_with_docs) = hashes.split_at_checked(SIGNATURE_LEN).unwrap_or_default();
        let buf: &'static [u8] = buf;
        let no_docs = buf.get(..written.no_docs).unwrap_or_default();
        // no hash of a model with docs when there are none, as a generated server has it
        let (model, hash_with_docs, end) = match written.with_docs {
            Some(range) => {
                let end = range.end;
                (buf.get(range).unwrap_or_default(), hash_with_docs, end)
            }
            None => (no_docs, [].as_slice(), written.no_docs),
        };
        let api = Frozen {
            entries,
            calls,
            model,
            model_len: HASHES_LEN + end,
            hashes: ApiHashPair {
                no_docs: ApiHash::new(hash),
                with_docs: ApiHash::new(hash_with_docs),
            },
            version,
            error,
            watches: Watches::new(),
        };
        (api, no_docs)
    }

    /// The mistake the device serves in place of its API.
    pub fn error(&self) -> Option<SetupError> {
        self.error
    }

    /// The model clients get, with docs: the bytes of a `ww_self::ApiBundle`.
    pub fn introspection(&self) -> &'static [u8] {
        self.model
    }

    /// Bytes of the [Storage](crate::Storage)'s model buffer in use, to size it by.
    pub fn model_len(&self) -> usize {
        self.model_len
    }

    /// Runs the methods clients called, for the firmware's loop.
    pub fn runner(&self) -> Runner {
        Runner::new(self.entries, self.calls)
    }

    /// Whether a client observes a property or has a stream open: until it stops, an async firmware polls every few
    /// milliseconds, as changed cells and pushed items wake nobody.
    pub fn is_watched(&self) -> bool {
        self.watches.is_any(self.entries)
    }

    /// Send what is due, beside each poll of a blocking server at `now`: the replies of the methods that ran, the
    /// observed properties that changed, and the batches of the streams. Whether there was something; the server's
    /// `flush` then sends it at once.
    ///
    /// `is_here` tells the connections of clients that are still there: `server.link().connection()` while the server
    /// `is_up`. A client that is gone is forgotten: its calls that wait, what it observed and the streams it had open.
    /// A server of one's own without connections says `true`.
    pub fn poll(
        &mut self,
        now: Instant,
        is_here: impl Fn(ConnectionId) -> bool,
        out: &mut impl BlockingEventOut,
    ) -> bool {
        self.calls.forget_gone(&is_here);
        let mut buf = [0; REPLY_LEN_MAX];
        let mut has_sent = false;
        while let Some((route, len)) = self.calls.reply(&mut buf) {
            let reply = buf.get(..len).unwrap_or_default();
            // one the link doesn't take is lost with the link, and its caller times out
            has_sent |= !reply.is_empty() && out.send_reply_bytes_blocking(route, reply).is_ok();
            self.calls.remove_reply();
        }
        let mut turn = self.watches.start(self.entries, now, &is_here);
        while let Some(item) = self.watches.next(self.entries, &mut turn) {
            let mut attempt = Attempt::default();
            let event = |free: &mut [u8]| attempt.write(&self.watches, self.entries, item, free);
            let is_sent = out.send_with_blocking(event).is_ok();
            has_sent |= is_sent;
            self.watches.done(self.entries, attempt, is_sent, &mut turn);
        }
        has_sent
    }

    /// [poll](Self::poll) for an async server. [Runner::replied] waits for the next reply; while
    /// [is_watched](Self::is_watched) a timer polls too.
    pub async fn poll_async(
        &mut self,
        now: Instant,
        is_here: impl Fn(ConnectionId) -> bool,
        out: &mut impl EventOut,
    ) -> bool {
        self.calls.forget_gone(&is_here);
        let mut buf = [0; REPLY_LEN_MAX];
        let mut has_sent = false;
        while let Some((route, len)) = self.calls.reply(&mut buf) {
            let reply = buf.get(..len).unwrap_or_default();
            has_sent |= !reply.is_empty() && out.send_reply_bytes(route, reply).await.is_ok();
            self.calls.remove_reply();
        }
        let mut turn = self.watches.start(self.entries, now, &is_here);
        while let Some(item) = self.watches.next(self.entries, &mut turn) {
            let mut attempt = Attempt::default();
            let event = |free: &mut [u8]| attempt.write(&self.watches, self.entries, item, free);
            let is_sent = out.send_with(event).await.is_ok();
            has_sent |= is_sent;
            self.watches.done(self.entries, attempt, is_sent, &mut turn);
        }
        has_sent
    }

    /// What a server of `ww_device` tells clients about this API, with the default timings.
    pub fn link_config(&self) -> LinkConfig<'static> {
        LinkConfig::new(
            self.version,
            WIRE,
            self.hashes,
            ImageFacts::default(),
            ww_client_server::COMPACT_VERSION,
        )
    }

    /// Answer the encoded request `data` that came as `origin` says: the reply is written into `scratch` and returned,
    /// the model a client asks for goes to `out`. A method that waits for the loop has no reply yet: an empty one. What
    /// a generated server's `process_request` does, for a transport of one's own.
    ///
    /// # Errors
    ///
    /// When the request doesn't decode, or not even an error fits `scratch`.
    pub fn process_request<'a>(
        &mut self,
        origin: &CallContext,
        data: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl BlockingEventOut,
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let (seq, reply) = match self.answer(origin, data, scratch, true)? {
            Answered::Reply(reply) => return Ok(reply),
            Answered::Introspect { seq, reply } => (seq, reply),
        };
        let mut sent = 0;
        loop {
            let mut len = 0;
            let event = |free: &mut [u8]| {
                let (event, chunk_len) = introspect_chunk(free, seq, self.model, sent)?;
                len = chunk_len;
                Ok(event.len())
            };
            if out.send_with_blocking(event).is_err() {
                return introspect_failed(reply, seq);
            }
            if len == 0 {
                return Ok(&[]);
            }
            sent += len;
        }
    }

    /// [process_request](Self::process_request) for an async server.
    ///
    /// # Errors
    ///
    /// Those of [process_request](Self::process_request).
    pub async fn process_request_async<'a>(
        &mut self,
        origin: &CallContext,
        data: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl EventOut,
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let (seq, reply) = match self.answer(origin, data, scratch, true)? {
            Answered::Reply(reply) => return Ok(reply),
            Answered::Introspect { seq, reply } => (seq, reply),
        };
        let mut sent = 0;
        loop {
            let mut len = 0;
            let event = |free: &mut [u8]| {
                let (event, chunk_len) = introspect_chunk(free, seq, self.model, sent)?;
                len = chunk_len;
                Ok(event.len())
            };
            if out.send_with(event).await.is_err() {
                return introspect_failed(reply, seq);
            }
            if len == 0 {
                return Ok(&[]);
            }
            sent += len;
        }
    }

    /// The answer to the encoded request `data`; `can_introspect`: there is room to send the model.
    fn answer<'a>(
        &mut self,
        origin: &CallContext,
        data: &[u8],
        reply: &'a mut [u8],
        can_introspect: bool,
    ) -> Result<Answered<'a>, ShrinkWrapError> {
        let request = Request::from_ww_bytes(data)?;
        if let Some(ask) = Ask::of(&request, self.entries) {
            let can_observe = self.error.is_none();
            let to = (request.seq.0, reply);
            return self
                .watches
                .answer(self.entries, ask, origin.connection, can_observe, to)
                .map(Answered::Reply);
        }
        let mut serving = Serving {
            api: self,
            origin,
            can_introspect,
        };
        answer_request(&mut serving, &request, reply)
    }

    /// The events of [poll](Self::poll) for a slot, whose buffer takes a few at a time: the others wait for its next
    /// turn. All clients of the slot are one here, which stays until its last one closed everything or the firmware
    /// said [link_lost](ww_device::mount::ModuleSlot::link_lost).
    fn send_watched(&mut self, now: Instant, events: &mut Outbox<'_>) {
        let mut turn = self.watches.start(self.entries, now, |_| true);
        while let Some(item) = self.watches.next(self.entries, &mut turn) {
            let len_max = self.watches.len_max(self.entries, item);
            if events.room() < len_max.min(events.max_message_len()) {
                return self.watches.stop(&mut turn);
            }
            let mut attempt = Attempt::default();
            let event = |free: &mut [u8]| attempt.write(&self.watches, self.entries, item, free);
            let is_sent = events.send_with_blocking(event).is_ok();
            self.watches.done(self.entries, attempt, is_sent, &mut turn);
        }
    }

    fn entry(&self, id: u32) -> Option<&'static Entry> {
        self.entries.get(usize::try_from(id).ok()?)?.entry()
    }
}

/// An API with the request it serves.
struct Serving<'a> {
    api: &'a Frozen,
    origin: &'a CallContext,
    can_introspect: bool,
}

impl FlatApi for Serving<'_> {
    type Common = CommonError<'static>;

    fn item(&self, id: u32) -> Option<FlatItem> {
        match self.api.entry(id)?.kind {
            Kind::Property { writable, .. } => Some(FlatItem::Property {
                readable: true,
                writable,
            }),
            Kind::Method { .. } => Some(FlatItem::Method),
            // what a stream takes was answered before
            Kind::Stream { .. } => Some(FlatItem::Property {
                readable: false,
                writable: false,
            }),
        }
    }

    fn can_introspect(&self) -> bool {
        self.can_introspect
    }

    fn read(&mut self, id: u32, value: &mut BufWriter<'_>) -> Result<(), Refusal> {
        if let Some(error) = self.api.error {
            return error.write(value).map_err(too_long);
        }
        match self.api.entry(id).map(|entry| entry.kind) {
            Some(Kind::Property { source, .. }) => source.read(value),
            _ => Err(Refusal::Unimplemented),
        }
    }

    fn write(&mut self, id: u32, value: &[u8]) -> Result<(), Refusal> {
        match self.api.entry(id).map(|entry| entry.kind) {
            Some(Kind::Property { source, limits, .. }) => source.write(value, &limits),
            _ => Err(Refusal::Unimplemented),
        }
    }

    fn call(
        &mut self,
        seq: u32,
        id: u32,
        args: &[u8],
        output: &mut BufWriter<'_>,
    ) -> Result<Called, Refusal> {
        let Some(Kind::Method { callee, runs, .. }) = self.api.entry(id).map(|entry| entry.kind)
        else {
            return Err(Refusal::Unimplemented);
        };
        match runs {
            Runs::InPoll => callee.call(args, output).map(|()| Called::Returned),
            Runs::InLoop => {
                let calls = self.api.calls;
                calls
                    .push(self.origin, seq, id, args)
                    .map(|()| Called::Later)
            }
        }
    }
}

/// As the whole device, on `ww_device::blocking::Server`.
impl WireWeaverApiBackend for Frozen {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut BlockingEventQueue<'_>,
        _medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request(origin, data, scratch, out)
    }

    fn version(&self) -> FullVersion<'_> {
        self.version
    }
}

/// As the whole device, on `ww_device::Server`.
impl WireWeaverAsyncApiBackend for Frozen {
    type Medium = ();
    type Lock = CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut EventQueue<'_, Self::Lock>,
        _medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_async(origin, data, scratch, out).await
    }

    fn version(&self) -> FullVersion<'_> {
        self.version
    }
}

impl Module for FrozenModule {
    fn model(&self) -> &[u8] {
        self.no_docs
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        // the slot keeps whom each answer is for
        let origin = CallContext::new(0);
        let can_introspect = !self.introspections.is_full();
        match self.api.answer(&origin, request, reply, can_introspect) {
            Ok(Answered::Reply(reply)) => Ok(reply),
            Ok(Answered::Introspect { seq, .. }) => {
                self.introspections.add(seq);
                self.introspections.send(self.api.model, events);
                Ok(&[])
            }
            Err(_) => Err(ModuleError::ReplyTooLong),
        }
    }

    fn poll(&mut self, events: &mut Outbox<'_>) -> Result<(), ModuleError> {
        let mut buf = [0; REPLY_LEN_MAX];
        while let Some((_, len)) = self.api.calls.reply(&mut buf) {
            let reply = buf.get(..len).unwrap_or_default();
            // the others wait for the slot's next turn
            let room = len.min(events.max_message_len());
            if !reply.is_empty() && (room > events.room() || events.push(reply).is_err()) {
                return Ok(());
            }
            self.api.calls.remove_reply();
        }
        self.introspections.send(self.api.model, events);
        self.api.send_watched((self.clock)(), events);
        Ok(())
    }

    /// Every observed property is sent again. The items of a lost batch are gone: clients see the gap in its position.
    fn unsent(&mut self) {
        self.api.watches.send_again(self.api.entries);
    }
}
