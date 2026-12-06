//! A mount slot served from a model built at run time (SRV-92): [ModelModule] answers the requests of an API that
//! exists only as a `ww_self::ApiBundleOwned`, with no generated server behind it. A host that learns its settings
//! from a plugin (a table of names, ranges and docs in a C library) builds the model from them and serves it at a
//! slot of its own API; clients learn it through the slot's `presence` like any other mounted API.
//!
//! The model's root holds properties only. Each property's value lives in a [PropertyTable], which reads and writes
//! it as shrink_wrap bytes of the property's type: the module routes requests by the property's id and checks the
//! access, the table owns the values.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use shrink_wrap::prelude::{DeserializeShrinkWrap, SerializeShrinkWrapOwned, ShrinkWrapError};
use ww_client_server::util::{
    ser_err_event, ser_ok_event, ser_stream_data_bytes_event, ser_stream_sideband_event,
    ser_value_event,
};
use ww_client_server::{
    Error, ErrorKind, EventKind, PathKind, Request, RequestKind, StreamSideband, err_seq,
};
use ww_error::{CommonError, CommonErrorOwned};
use ww_self::{ApiBundleOwned, ApiItemKindOwned, MAGIC, Multiplicity, PropertyAccess};

use super::{Module, ModuleError, Outbox};

/// Bytes of the model in one `StreamData` event of an `Introspect` answer: what a generated server sends.
pub const INTROSPECT_CHUNK_MAX: usize = 128;

/// Bytes of a `StreamData` event around its chunk: the seq, the flags, the kind, the empty path and their sizes.
const CHUNK_EVENT_HEAD_MAX: usize = 32;

/// `Introspect` requests answered at once; the slot holds no more requests in flight than this.
const INTROSPECTIONS_MAX: usize = super::IN_FLIGHT_MAX;

/// The values of a [ModelModule]'s properties, by the property's id in the model (its `ApiItem::id`).
pub trait PropertyTable {
    /// Append the value of the property `id` to `out`, as shrink_wrap bytes of the property's type.
    ///
    /// # Errors
    ///
    /// The refusal the client gets in place of the value.
    fn read(&self, id: u32, out: &mut Vec<u8>) -> Result<(), PropertyRefusal>;

    /// Set the property `id` to `value`, shrink_wrap bytes of the property's type as the client sent them.
    ///
    /// # Errors
    ///
    /// The refusal the client gets in place of `Written`; [PropertyRefusal::Undecodable] for bytes that aren't a
    /// value of the type.
    fn write(&mut self, id: u32, value: &[u8]) -> Result<(), PropertyRefusal>;
}

/// Why a [PropertyTable] refuses a read or a write: each reaches the client as the error a generated server sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropertyRefusal {
    /// An error every item can answer with (`ErrorKind::Common`): `Busy`, `Refused`, `InvalidArgument`.
    Common(CommonErrorOwned),
    /// The written bytes aren't a value of the property's type (`ErrorKind::PropertyDesFailed`).
    Undecodable,
    /// The property has no value behind it (`ErrorKind::Unimplemented`).
    Unimplemented,
}

/// Why [ModelModule::new] refuses a model; every refusal of an item names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelError {
    /// The bundle's magic isn't `ww_self::MAGIC`.
    NotAModel {
        /// The magic the bundle has.
        magic: u32,
    },
    /// An item of the root isn't a property.
    NotAProperty {
        /// The item's name.
        item: String,
        /// What it is instead: `method`, `stream`, `trait`, ...
        kind: &'static str,
    },
    /// A property is an array: the module serves flat properties only.
    Array {
        /// The property's name.
        item: String,
    },
    /// A property can be observed (`+observe`, `+batched`): the module has no updates to send.
    Observed {
        /// The property's name.
        item: String,
    },
    /// Two items of the root have the same id.
    DuplicateId {
        /// The second item's name.
        item: String,
        /// The id both have.
        id: u32,
    },
    /// The model doesn't encode.
    Encode(ShrinkWrapError),
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModelError::NotAModel { magic } => write!(f, "not a model: magic {magic:#x}"),
            ModelError::NotAProperty { item, kind } => {
                write!(
                    f,
                    "{item} is a {kind}, a model's root holds properties only"
                )
            }
            ModelError::Array { item } => write!(f, "{item} is an array of properties"),
            ModelError::Observed { item } => write!(f, "{item} is observable"),
            ModelError::DuplicateId { item, id } => write!(f, "{item} takes id {id} a second time"),
            ModelError::Encode(e) => write!(f, "the model doesn't encode: {e:?}"),
        }
    }
}

impl core::error::Error for ModelError {}

impl From<ShrinkWrapError> for ModelError {
    fn from(e: ShrinkWrapError) -> Self {
        ModelError::Encode(e)
    }
}

/// A property of the model, as the module routes it.
#[derive(Clone, Copy)]
struct Entry {
    id: u32,
    readable: bool,
    writable: bool,
    omitted: bool,
}

/// A [Module] serving a model built at run time: its root's properties are read and written through `T`.
///
/// Requests get the answers a generated server of the same API sends: `Value` and `Written`, `BadPath` for an id
/// the model doesn't have, `OperationNotSupported` for a write to a read-only property, a call or a stream open,
/// and the [PropertyRefusal] of the table. `Introspect` at the root sends the model with its docs in chunks of
/// [INTROSPECT_CHUNK_MAX] bytes, as many as fit the slot's event buffer (`OUT` of the
/// [ModuleSlot](super::ModuleSlot)) at a time and the rest at the slot's next polls: `OUT` must hold one chunk
/// with its event, 160 bytes. A request without a seq gets no answer, a write without one is still written;
/// `Introspect`, which a client sends without one, is answered all the same.
pub struct ModelModule<T> {
    model: ApiBundleOwned,
    table: T,
    entries: Vec<Entry>,
    /// The model without docs and uncompressed: what [Module::model] gives the slot to hash.
    no_docs: Vec<u8>,
    /// The model with docs: the answer to `Introspect`.
    with_docs: Vec<u8>,
    /// The value a read takes from the table, kept for the next one.
    value: Vec<u8>,
    /// `Introspect` requests not answered whole yet: the seq and the bytes of the model sent.
    introspecting: Vec<(u32, usize)>,
}

impl<T: PropertyTable> ModelModule<T> {
    /// Serve `model` with the values of `table`.
    ///
    /// # Errors
    ///
    /// [ModelError] when the root holds something other than flat properties that aren't observed, two items share
    /// an id, or the model isn't one.
    pub fn new(model: ApiBundleOwned, table: T) -> Result<Self, ModelError> {
        if model.magic != MAGIC {
            return Err(ModelError::NotAModel { magic: model.magic });
        }
        let omitted = model.root_omitted.as_deref().unwrap_or_default();
        let mut entries: Vec<Entry> = Vec::with_capacity(model.root.items.len());
        for item in &model.root.items {
            let (readable, writable) = match &item.kind {
                ApiItemKindOwned::Property {
                    access,
                    batched: None,
                    ..
                } => match access {
                    PropertyAccess::Const | PropertyAccess::ReadOnly { observe: false } => {
                        (true, false)
                    }
                    PropertyAccess::ReadWrite { observe: false } => (true, true),
                    PropertyAccess::WriteOnly => (false, true),
                    PropertyAccess::ReadOnly { observe: true }
                    | PropertyAccess::ReadWrite { observe: true } => {
                        return Err(ModelError::Observed {
                            item: item.ident.clone(),
                        });
                    }
                },
                ApiItemKindOwned::Property { .. } => {
                    return Err(ModelError::Observed {
                        item: item.ident.clone(),
                    });
                }
                other => {
                    return Err(ModelError::NotAProperty {
                        item: item.ident.clone(),
                        kind: kind_name(other),
                    });
                }
            };
            if item.multiplicity != Multiplicity::Flat {
                return Err(ModelError::Array {
                    item: item.ident.clone(),
                });
            }
            let id = item.id.0;
            if entries.iter().any(|e| e.id == id) {
                return Err(ModelError::DuplicateId {
                    item: item.ident.clone(),
                    id,
                });
            }
            entries.push(Entry {
                id,
                readable,
                writable,
                omitted: omitted.iter().any(|o| o.0 == id),
            });
        }
        let with_docs = model.to_ww_bytes_owned()?;
        let mut stripped = model.clone();
        ww_self::signature::drop_docs(&mut stripped);
        let no_docs = stripped.to_ww_bytes_owned()?;
        Ok(ModelModule {
            model,
            table,
            entries,
            no_docs,
            with_docs,
            value: Vec::new(),
            introspecting: Vec::new(),
        })
    }

    /// The values the module serves.
    pub fn table(&self) -> &T {
        &self.table
    }

    /// The values the module serves, to change them outside of a request.
    pub fn table_mut(&mut self) -> &mut T {
        &mut self.table
    }

    /// The model the module serves, with its docs; [Module::model] gives its bytes without them.
    pub fn bundle(&self) -> &ApiBundleOwned {
        &self.model
    }

    /// Bytes of the model with docs: what an `Introspect` request sends in chunks.
    pub fn introspection_len(&self) -> usize {
        self.with_docs.len()
    }

    /// The answer to `request` in `reply`; empty when it has none.
    fn answer<'r>(
        &mut self,
        request: &Request<'_>,
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ShrinkWrapError> {
        let seq = request.seq.0;
        let refuse =
            |reply: &'r mut [u8], es: u32, kind: ErrorKind<'_>| refuse(reply, seq, es, kind);
        let PathKind::Absolute { path } = &request.path_kind else {
            // the slot turns global paths into absolute ones before they reach a module
            return refuse(
                reply,
                err_seq::LEVEL_NOT_SUPPORTED,
                ErrorKind::PathKindNotSupported,
            );
        };
        let mut ids = path.iter();
        let first = match ids.next() {
            None => None,
            Some(Ok(id)) => Some(id.get().0),
            Some(Err(_)) => {
                return refuse(reply, err_seq::LEVEL_BAD_PATH, ErrorKind::PathDesFailed);
            }
        };
        if let RequestKind::Observe { .. } = request.kind {
            return refuse(reply, err_seq::OBSERVE_PATH, ErrorKind::BadPath);
        }
        let Some(id) = first else {
            return match request.kind {
                RequestKind::Introspect if self.introspecting.len() >= INTROSPECTIONS_MAX => {
                    refuse(reply, err_seq::INTROSPECT, ErrorKind::Overloaded)
                }
                // a client introspects without a seq: the answer is stream data at the root
                RequestKind::Introspect => {
                    self.introspecting.push((seq, 0));
                    self.introspect(events);
                    Ok(&[])
                }
                RequestKind::Unknown(_) => refuse(
                    reply,
                    err_seq::REQUEST_KIND_UNKNOWN,
                    ErrorKind::OperationNotSupported,
                ),
                _ => refuse(
                    reply,
                    err_seq::LEVEL_NOT_SUPPORTED,
                    ErrorKind::OperationNotSupported,
                ),
            };
        };
        let Some(entry) = self.entries.iter().find(|e| e.id == id).copied() else {
            return refuse(reply, err_seq::LEVEL_BAD_PATH, ErrorKind::BadPath);
        };
        if entry.omitted {
            return refuse(reply, err_seq::LEVEL_OMITTED, ErrorKind::Unimplemented);
        }
        if ids.next().is_some() {
            // a property has nothing below it
            return refuse(reply, err_seq::LEVEL_BAD_PATH, ErrorKind::BadPath);
        }
        match &request.kind {
            RequestKind::Read if entry.readable => {
                if seq == 0 {
                    return Ok(&[]);
                }
                self.value.clear();
                match self.table.read(id, &mut self.value) {
                    Ok(()) => ser_value_event(reply, seq, &self.value),
                    Err(refusal) => refused(reply, seq, &refusal),
                }
            }
            RequestKind::Write { data } if entry.writable => {
                match self.table.write(id, data.as_slice()) {
                    _ if seq == 0 => Ok(&[]),
                    Ok(()) => ser_ok_event(reply, seq, EventKind::Written),
                    Err(refusal) => refused(reply, seq, &refusal),
                }
            }
            RequestKind::Unknown(_) => refuse(
                reply,
                err_seq::REQUEST_KIND_UNKNOWN,
                ErrorKind::OperationNotSupported,
            ),
            _ => refuse(
                reply,
                err_seq::KIND_NOT_TAKEN,
                ErrorKind::OperationNotSupported,
            ),
        }
    }

    /// The model with docs in `StreamData` chunks at the root under each pending `Introspect`'s seq, then `Close`:
    /// a generated server's answer to `Introspect`. Sends what fits `events`, the rest at the next call.
    fn introspect(&mut self, events: &mut Outbox<'_>) {
        let mut scratch = [0u8; INTROSPECT_CHUNK_MAX + CHUNK_EVENT_HEAD_MAX];
        while let Some((seq, sent)) = self.introspecting.first_mut() {
            let rest = self.with_docs.get(*sent..).unwrap_or_default();
            let chunk = rest.get(..INTROSPECT_CHUNK_MAX).unwrap_or(rest);
            let event = if chunk.is_empty() {
                ser_stream_sideband_event(&mut scratch, *seq, &[], StreamSideband::Close)
            } else {
                ser_stream_data_bytes_event(&mut scratch, *seq, &[], chunk)
            };
            let Ok(event) = event else {
                // can't happen with the head's margin: the client's request times out
                self.introspecting.remove(0);
                continue;
            };
            if event.len() > events.room() || events.push(event).is_err() {
                return;
            }
            if chunk.is_empty() {
                self.introspecting.remove(0);
            } else {
                *sent += chunk.len();
            }
        }
    }
}

/// The error event of `kind` at `es` under `seq`; nothing for a request without a seq.
fn refuse<'r>(
    reply: &'r mut [u8],
    seq: u32,
    es: u32,
    kind: ErrorKind<'_>,
) -> Result<&'r [u8], ShrinkWrapError> {
    if seq == 0 {
        return Ok(&[]);
    }
    ser_err_event(reply, seq, Error::new(es, kind))
}

/// The error event of `refusal` under `seq`.
fn refused<'r>(
    reply: &'r mut [u8],
    seq: u32,
    refusal: &PropertyRefusal,
) -> Result<&'r [u8], ShrinkWrapError> {
    match refusal {
        PropertyRefusal::Common(common) => {
            // the protocol carries the borrowed form: the owned one goes through its bytes
            let bytes = common.to_ww_bytes_owned()?;
            let common = CommonError::from_ww_bytes(&bytes)?;
            let error = Error::new(err_seq::property::HANDLER, ErrorKind::Common(common));
            ser_err_event(reply, seq, error)
        }
        PropertyRefusal::Undecodable => ser_err_event(
            reply,
            seq,
            Error::new(
                err_seq::property::WRITE_DECODE,
                ErrorKind::PropertyDesFailed,
            ),
        ),
        PropertyRefusal::Unimplemented => ser_err_event(
            reply,
            seq,
            Error::new(err_seq::property::HANDLER, ErrorKind::Unimplemented),
        ),
    }
}

/// What an item that isn't a property is, for [ModelError::NotAProperty].
fn kind_name(kind: &ApiItemKindOwned) -> &'static str {
    match kind {
        ApiItemKindOwned::Method { .. } => "method",
        ApiItemKindOwned::Property { .. } => "property",
        ApiItemKindOwned::Stream { .. } => "stream",
        ApiItemKindOwned::Trait { .. } => "trait",
        ApiItemKindOwned::FlowSink { .. } => "sink",
        ApiItemKindOwned::StreamFn { .. } => "stream function",
        ApiItemKindOwned::Keys { .. } => "keyed collection",
        ApiItemKindOwned::Mount { .. } => "mount slot",
    }
}

impl<T: PropertyTable> Module for ModelModule<T> {
    fn model(&self) -> &[u8] {
        &self.no_docs
    }

    fn poll(&mut self, events: &mut Outbox<'_>) -> Result<(), ModuleError> {
        self.introspect(events);
        Ok(())
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        // a request that doesn't decode is answered `ResponseSerFailed` by the slot, as for a generated server
        let request = Request::from_ww_bytes(request).map_err(|_| ModuleError::ReplyTooLong)?;
        self.answer(&request, events, reply)
            .map_err(|_| ModuleError::ReplyTooLong)
    }
}

#[cfg(test)]
mod tests;
