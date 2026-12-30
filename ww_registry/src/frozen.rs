//! A finished API, served.

use core::ops::Range;

use shrink_wrap::BufWriter;
use shrink_wrap::prelude::ShrinkWrapError;
use wire_weaver::ww_version::{ApiHash, ApiHashPair, FullVersion, ImageFacts, Version};
use wire_weaver::{
    BlockingEventOut, BlockingEventQueue, CallContext, CommonError, CriticalSectionRawMutex,
    EventOut, EventQueue, WireWeaverApiBackend, WireWeaverAsyncApiBackend,
};
use ww_device::LinkConfig;
use ww_device::mount::flat::{
    Answered, FlatApi, FlatItem, Introspections, Refusal, answer, introspect_chunk,
    introspect_failed,
};
use ww_device::mount::{Module, ModuleError, Outbox};
use ww_self::hash::{SIGNATURE_LEN, api_hash};

use crate::cell::too_long;
use crate::error::{SETUP_ERROR, SetupError, SetupErrorKind};
use crate::model::{WIRE, has_docs, write_model};
use crate::registry::{Entry, Kind, Table};

/// Bytes at the front of a storage's model buffer: the hashes of the model without and with docs.
pub(crate) const HASHES_LEN: usize = 2 * SIGNATURE_LEN;

/// An API put together by a [Registry](crate::Registry), served as the whole device: the backend of `ww_device`'s
/// servers, blocking and async, with [link_config](Self::link_config). The items are at the root: `setpoint`.
///
/// After a mistake while the API was put together it serves the read-only property `setup_error` alone, a text that
/// names the item and says what is wrong: ``two items are named `temp` ``.
pub struct Frozen {
    entries: &'static Table,
    /// What clients get, with docs.
    model: &'static [u8],
    /// Bytes of the storage's buffer in use.
    model_len: usize,
    hashes: ApiHashPair<'static>,
    version: FullVersion<'static>,
    error: Option<SetupError>,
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
}

/// What a [Registry](crate::Registry) hands over.
pub(crate) struct Finished {
    pub entries: &'static Table,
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
    pub(crate) fn new(finished: Finished) -> Self {
        let (api, no_docs) = Frozen::build(finished, Keep::Both);
        FrozenModule {
            api,
            no_docs,
            introspections: Introspections::default(),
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
            entries = SETUP_ERROR;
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
            model,
            model_len: HASHES_LEN + end,
            hashes: ApiHashPair {
                no_docs: ApiHash::new(hash),
                with_docs: ApiHash::new(hash_with_docs),
            },
            version,
            error,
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

    /// Answer the encoded request `data`: the reply is written into `scratch` and returned, the model a client asks
    /// for goes to `out`. What a generated server's `process_request` does, for a transport of one's own.
    ///
    /// # Errors
    ///
    /// When the request doesn't decode, or not even an error fits `scratch`.
    pub fn process_request<'a>(
        &mut self,
        data: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl BlockingEventOut,
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let (seq, reply) = match answer(self, data, scratch)? {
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
        data: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl EventOut,
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let (seq, reply) = match answer(self, data, scratch)? {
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

    fn entry(&self, id: u32) -> Option<&'static Entry> {
        self.entries.get(usize::try_from(id).ok()?)?.entry()
    }
}

impl FlatApi for Frozen {
    type Common = CommonError<'static>;

    fn item(&self, id: u32) -> Option<FlatItem> {
        match self.entry(id)?.kind {
            Kind::Property { writable, .. } => Some(FlatItem::Property {
                readable: true,
                writable,
            }),
            Kind::Method { .. } => Some(FlatItem::Method),
        }
    }

    fn read(&mut self, id: u32, value: &mut BufWriter<'_>) -> Result<(), Refusal> {
        if let Some(error) = self.error {
            return error.write(value).map_err(too_long);
        }
        match self.entry(id).map(|entry| entry.kind) {
            Some(Kind::Property { source, .. }) => source.read(value),
            _ => Err(Refusal::Unimplemented),
        }
    }

    fn write(&mut self, id: u32, value: &[u8]) -> Result<(), Refusal> {
        match self.entry(id).map(|entry| entry.kind) {
            Some(Kind::Property { source, limits, .. }) => source.write(value, &limits),
            _ => Err(Refusal::Unimplemented),
        }
    }

    fn call(&mut self, id: u32, args: &[u8], output: &mut BufWriter<'_>) -> Result<(), Refusal> {
        match self.entry(id).map(|entry| entry.kind) {
            Some(Kind::Method { callee, .. }) => callee.call(args, output),
            _ => Err(Refusal::Unimplemented),
        }
    }
}

/// As the whole device, on `ww_device::blocking::Server`.
impl WireWeaverApiBackend for Frozen {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        _origin: &CallContext,
        out: &mut BlockingEventQueue<'_>,
        _medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request(data, scratch, out)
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
        _origin: &CallContext,
        out: &mut EventQueue<'_, Self::Lock>,
        _medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_async(data, scratch, out).await
    }

    fn version(&self) -> FullVersion<'_> {
        self.version
    }
}

impl FlatApi for FrozenModule {
    type Common = CommonError<'static>;

    fn item(&self, id: u32) -> Option<FlatItem> {
        self.api.item(id)
    }

    fn can_introspect(&self) -> bool {
        !self.introspections.is_full()
    }

    fn read(&mut self, id: u32, value: &mut BufWriter<'_>) -> Result<(), Refusal> {
        self.api.read(id, value)
    }

    fn write(&mut self, id: u32, value: &[u8]) -> Result<(), Refusal> {
        self.api.write(id, value)
    }

    fn call(&mut self, id: u32, args: &[u8], output: &mut BufWriter<'_>) -> Result<(), Refusal> {
        self.api.call(id, args, output)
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
        match answer(self, request, reply) {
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
        self.introspections.send(self.api.model, events);
        Ok(())
    }
}
