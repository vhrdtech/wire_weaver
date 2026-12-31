//! The answers of an API without a generated server whose items all sit at its root (SRV-123): what a generated
//! server of the same API sends, for [ModelModule](super::ModelModule) on a host and `ww_registry` in a firmware.
//!
//! A [FlatApi] owns the values and functions; [answer] routes a request to it by the item's id, checks what the item
//! takes and writes the reply. `Introspect` is handed back ([Answered::Introspect]), as only the caller knows how
//! many events it can send at once: [introspect_chunk] gives them one by one.

use shrink_wrap::BufWriter;
use shrink_wrap::prelude::{DeserializeShrinkWrap, ShrinkWrapError};
use wire_weaver::BlockingEventOut;
use wire_weaver::CommonError;
use wire_weaver::ww_api::ww_error::RawCommonError;
use ww_client_server::builder::{EventBuilder, EventKindBuilder};
use ww_client_server::util::{
    ser_err_event, ser_ok_event, ser_stream_data_bytes_event, ser_stream_sideband_event,
};
use ww_client_server::{
    Error, ErrorKind, EventKind, EventKindDiscriminants, PathKind, Request, RequestKind,
    StreamSideband, err_seq,
};

use super::{IN_FLIGHT_MAX, Outbox};

/// Bytes of the model in one `StreamData` event of an `Introspect` answer: what a generated server sends.
pub const INTROSPECT_CHUNK_MAX: usize = 128;

/// Bytes of the longest event of an `Introspect` answer: a chunk with the seq, the flags, the kind, the empty path
/// and their sizes around it.
pub const INTROSPECT_EVENT_MAX: usize = INTROSPECT_CHUNK_MAX + 32;

/// What an item takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlatItem {
    /// A property, by what a client may do with it.
    Property {
        /// It answers a read.
        readable: bool,
        /// It takes a write.
        writable: bool,
    },
    /// A method.
    Method,
    /// The model has it, this device leaves it out: answered `Unimplemented`.
    Omitted,
}

/// Why a [FlatApi] refuses a request, or can't answer it. `C` is the common error it can name.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal<C = CommonError<'static>> {
    /// An error every item can answer with: `Busy`, `Refused`, `InvalidArgument`.
    Common(C),
    /// The written value or the arguments aren't of the item's type, or outside its range.
    Undecodable,
    /// Nothing stands behind the item.
    Unimplemented,
    /// The value read or returned doesn't fit the reply.
    TooLong,
    /// No room for the call among those that wait for their turn.
    Overloaded,
}

/// How a [FlatApi] took a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Called {
    /// It ran, its return value is written.
    Returned,
    /// It runs later: its answer is the event of [late_reply], under the call's seq.
    Later,
}

/// The items of an API, all at its root, reached by their ids.
pub trait FlatApi {
    /// The common error the items refuse with.
    type Common: AsCommon;

    /// What the item `id` takes, `None` when there is none.
    fn item(&self, id: u32) -> Option<FlatItem>;

    /// Whether it can take another `Introspect`: `false` while the answers of others still wait for room.
    fn can_introspect(&self) -> bool {
        true
    }

    /// Write the value of the property `id`, as its type's own serializer does.
    ///
    /// # Errors
    ///
    /// The refusal the client gets in place of the value.
    fn read(&mut self, id: u32, value: &mut BufWriter<'_>) -> Result<(), Refusal<Self::Common>>;

    /// Set the property `id` to `value`, bytes of its type.
    ///
    /// # Errors
    ///
    /// The refusal the client gets in place of `Written`.
    fn write(&mut self, id: u32, value: &[u8]) -> Result<(), Refusal<Self::Common>>;

    /// Call the method `id` with the serialized `args`, its return value goes to `output`; nothing by default. `seq` is
    /// the request's, for an answer that comes [Later](Called::Later); 0 when the client wants none.
    ///
    /// # Errors
    ///
    /// The refusal the client gets in place of the return value.
    fn call(
        &mut self,
        seq: u32,
        id: u32,
        args: &[u8],
        output: &mut BufWriter<'_>,
    ) -> Result<Called, Refusal<Self::Common>> {
        _ = (seq, id, args, output);
        Err(Refusal::Unimplemented)
    }
}

/// A common error a [FlatApi] keeps in its own form.
pub trait AsCommon {
    /// Hand the borrowed form, which the protocol carries, to `write`.
    ///
    /// # Errors
    ///
    /// Those of `write`, or of getting the borrowed form.
    fn with_common<'r>(
        &self,
        write: impl FnOnce(RawCommonError<'_>) -> Result<&'r [u8], ShrinkWrapError>,
    ) -> Result<&'r [u8], ShrinkWrapError>;
}

impl AsCommon for CommonError<'_> {
    fn with_common<'r>(
        &self,
        write: impl FnOnce(RawCommonError<'_>) -> Result<&'r [u8], ShrinkWrapError>,
    ) -> Result<&'r [u8], ShrinkWrapError> {
        write(self.clone().with_detail_type())
    }
}

/// What [answer] made of a request.
#[derive(Debug, PartialEq, Eq)]
pub enum Answered<'r> {
    /// Send this, nothing when it is empty.
    Reply(&'r [u8]),
    /// The client asks for the model: send every event of [introspect_chunk] under this seq.
    Introspect {
        /// The seq of the request, often 0: the answer is stream data at the root.
        seq: u32,
        /// The buffer given to [answer], unused: for [introspect_failed].
        reply: &'r mut [u8],
    },
}

/// The answer of `api` to the encoded `request`, written into `reply`. A request without a seq gets no reply; its
/// write or call still runs.
///
/// # Errors
///
/// When the request doesn't decode, or not even an error fits `reply`.
pub fn answer<'r, A: FlatApi>(
    api: &mut A,
    request: &[u8],
    reply: &'r mut [u8],
) -> Result<Answered<'r>, ShrinkWrapError> {
    answer_request(api, &Request::from_ww_bytes(request)?, reply)
}

/// [answer] for a request that is decoded already: an API that takes some of the kinds itself looks at them first.
///
/// # Errors
///
/// When not even an error fits `reply`.
pub fn answer_request<'r, A: FlatApi>(
    api: &mut A,
    request: &Request<'_>,
    reply: &'r mut [u8],
) -> Result<Answered<'r>, ShrinkWrapError> {
    let seq = request.seq.0;
    let id = match route(request) {
        Ok(Some(id)) => id,
        Ok(None) => return at_root(request, api.can_introspect(), reply),
        Err((es, kind)) => return refuse(reply, seq, es, kind),
    };
    let item = match api.item(id) {
        Some(FlatItem::Omitted) => {
            return refuse(reply, seq, err_seq::LEVEL_OMITTED, ErrorKind::Unimplemented);
        }
        Some(item) if is_leaf(request) => item,
        // an item has nothing below it
        Some(_) | None => return refuse(reply, seq, err_seq::LEVEL_BAD_PATH, ErrorKind::BadPath),
    };
    match (&request.kind, item) {
        (RequestKind::Read, FlatItem::Property { readable: true, .. }) if seq == 0 => {
            Ok(Answered::Reply(&[]))
        }
        (RequestKind::Read, FlatItem::Property { readable: true, .. }) => {
            value_reply(reply, seq, item, |value| {
                api.read(id, value).map(|()| Called::Returned)
            })
        }
        (RequestKind::Write { data }, FlatItem::Property { writable: true, .. }) => {
            match api.write(id, data.as_slice()) {
                _ if seq == 0 => Ok(Answered::Reply(&[])),
                Ok(()) => ser_ok_event(reply, seq, EventKind::Written).map(Answered::Reply),
                Err(refusal) => refused(reply, seq, item, &refusal),
            }
        }
        (RequestKind::Call { args }, FlatItem::Method) => value_reply(reply, seq, item, |output| {
            api.call(seq, id, args.as_slice(), output)
        }),
        (RequestKind::Unknown(_), _) => refuse(
            reply,
            seq,
            err_seq::REQUEST_KIND_UNKNOWN,
            ErrorKind::OperationNotSupported,
        ),
        _ => refuse(
            reply,
            seq,
            err_seq::KIND_NOT_TAKEN,
            ErrorKind::OperationNotSupported,
        ),
    }
}

/// The event of an `Introspect` answer that carries the bytes of `model` from `sent` on, and how many of them; with
/// none left it is the `Close` that ends the answer. [INTROSPECT_EVENT_MAX] bytes of `scratch` hold any of them.
///
/// # Errors
///
/// When the event doesn't fit `scratch`.
pub fn introspect_chunk<'s>(
    scratch: &'s mut [u8],
    seq: u32,
    model: &[u8],
    sent: usize,
) -> Result<(&'s [u8], usize), ShrinkWrapError> {
    let rest = model.get(sent..).unwrap_or_default();
    let chunk = rest.get(..INTROSPECT_CHUNK_MAX).unwrap_or(rest);
    let event = if chunk.is_empty() {
        ser_stream_sideband_event(scratch, seq, &[], StreamSideband::Close)
    } else {
        ser_stream_data_bytes_event(scratch, seq, &[], chunk)
    };
    Ok((event?, chunk.len()))
}

/// The error event of an `Introspect` whose events the medium doesn't take, as a generated server answers it; nothing
/// for a request without a seq.
///
/// # Errors
///
/// When it doesn't fit `reply`.
pub fn introspect_failed(reply: &mut [u8], seq: u32) -> Result<&[u8], ShrinkWrapError> {
    if seq == 0 {
        return Ok(&[]);
    }
    let error = Error::new(err_seq::INTROSPECT, ErrorKind::ResponseSerFailed);
    ser_err_event(reply, seq, error)
}

/// `Introspect` requests of a module in a mount slot not answered whole yet: the model goes out in as many events as
/// the slot's buffer has room for, the rest at the next polls.
#[derive(Debug, Default)]
pub struct Introspections {
    /// The seq and the bytes of the model sent, oldest first.
    pending: [(u32, usize); IN_FLIGHT_MAX],
    len: usize,
}

impl Introspections {
    /// Whether no other request fits: [FlatApi::can_introspect] says no then. The slot itself holds no more requests
    /// in flight.
    pub fn is_full(&self) -> bool {
        self.len == self.pending.len()
    }

    /// Take the request with this seq; without room it is dropped, see [is_full](Self::is_full).
    pub fn add(&mut self, seq: u32) {
        if let Some(place) = self.pending.get_mut(self.len) {
            *place = (seq, 0);
            self.len += 1;
        }
    }

    /// Send what fits `events` of `model`, under each request's seq, then its `Close`.
    pub fn send(&mut self, model: &[u8], events: &mut Outbox<'_>) {
        while self.len > 0 {
            let mut scratch = [0u8; INTROSPECT_EVENT_MAX];
            let [(seq, sent), ..] = &mut self.pending;
            let Ok((event, len)) = introspect_chunk(&mut scratch, *seq, model, *sent) else {
                // can't happen with the head's margin: the client's request times out
                self.remove_first();
                continue;
            };
            // one the slot never passes on goes to it all the same: it answers the request with an error
            let event_len = event.len().min(events.max_message_len());
            if event_len > events.room() || events.push(event).is_err() {
                return;
            }
            *sent += len;
            if len == 0 {
                self.remove_first();
            }
        }
    }

    fn remove_first(&mut self) {
        self.pending.rotate_left(1);
        self.len = self.len.saturating_sub(1);
    }
}

/// The id at the root the request is for, `None` for the root itself; the error of a path no item can have.
fn route(request: &Request<'_>) -> Result<Option<u32>, (u32, ErrorKind<'static>)> {
    let PathKind::Absolute { path } = &request.path_kind else {
        // a mount slot turns global paths into absolute ones before they get here
        return Err((
            err_seq::LEVEL_NOT_SUPPORTED,
            ErrorKind::PathKindNotSupported,
        ));
    };
    let first = match path.iter().next() {
        None => None,
        Some(Ok(id)) => Some(id.get().0),
        Some(Err(_)) => return Err((err_seq::LEVEL_BAD_PATH, ErrorKind::PathDesFailed)),
    };
    if let RequestKind::Observe { .. } = request.kind {
        return Err((err_seq::OBSERVE_PATH, ErrorKind::BadPath));
    }
    Ok(first)
}

/// Whether the request's path ends at its first id.
fn is_leaf(request: &Request<'_>) -> bool {
    matches!(&request.path_kind, PathKind::Absolute { path } if path.iter().nth(1).is_none())
}

/// The answer to a request for the root itself.
fn at_root<'r>(
    request: &Request<'_>,
    can_introspect: bool,
    reply: &'r mut [u8],
) -> Result<Answered<'r>, ShrinkWrapError> {
    let seq = request.seq.0;
    let es = match request.kind {
        RequestKind::Introspect if !can_introspect => {
            return refuse(reply, seq, err_seq::INTROSPECT, ErrorKind::Overloaded);
        }
        RequestKind::Introspect => return Ok(Answered::Introspect { seq, reply }),
        RequestKind::Unknown(_) => err_seq::REQUEST_KIND_UNKNOWN,
        _ => err_seq::LEVEL_NOT_SUPPORTED,
    };
    refuse(reply, seq, es, ErrorKind::OperationNotSupported)
}

/// The `Value` event with what `write` writes, or the error event of its refusal.
fn value_reply<'r, C: AsCommon>(
    reply: &'r mut [u8],
    seq: u32,
    item: FlatItem,
    write: impl FnOnce(&mut BufWriter<'_>) -> Result<Called, Refusal<C>>,
) -> Result<Answered<'r>, ShrinkWrapError> {
    // written in place, the value never lies anywhere else
    let mut wr = BufWriter::new(&mut *reply);
    let event = EventBuilder::new(seq, &mut wr)?;
    let kind = EventKindBuilder::new(&mut wr)?;
    let written = write(&mut wr);
    if seq == 0 || matches!(written, Ok(Called::Later)) {
        return Ok(Answered::Reply(&[]));
    }
    let len = written.and_then(|_| {
        kind.finish_with_kind(EventKindDiscriminants::Value, &mut wr);
        event.finish(true, &mut wr);
        wr.finish_and_take()
            .map(<[u8]>::len)
            .map_err(|_| Refusal::TooLong)
    });
    match len {
        Ok(len) => Ok(Answered::Reply(reply.get(..len).unwrap_or_default())),
        Err(refusal) => refused(reply, seq, item, &refusal),
    }
}

/// The answer to a call that a [FlatApi] took for [Later](Called::Later): the event with the value `write` writes, or
/// with its refusal, `ResponseSerFailed` where that doesn't fit `reply`. Empty for the seq 0; `write` runs then too.
///
/// # Errors
///
/// When not even that error fits `reply`.
pub fn late_reply<C: AsCommon>(
    reply: &mut [u8],
    seq: u32,
    write: impl FnOnce(&mut BufWriter<'_>) -> Result<(), Refusal<C>>,
) -> Result<&[u8], ShrinkWrapError> {
    let write = |output: &mut BufWriter<'_>| write(output).map(|()| Called::Returned);
    let len = match value_reply(&mut *reply, seq, FlatItem::Method, write) {
        Ok(Answered::Reply(event)) => Some(event.len()),
        Ok(Answered::Introspect { .. }) | Err(_) => None,
    };
    match len {
        Some(len) => Ok(reply.get(..len).unwrap_or_default()),
        None => {
            let error = Error::new(err_seq::method::OUTPUT, ErrorKind::ResponseSerFailed);
            ser_err_event(reply, seq, error)
        }
    }
}

/// The error event of `kind` at `es` under `seq`; nothing for a request without a seq.
fn refuse<'r>(
    reply: &'r mut [u8],
    seq: u32,
    es: u32,
    kind: ErrorKind<'_>,
) -> Result<Answered<'r>, ShrinkWrapError> {
    if seq == 0 {
        return Ok(Answered::Reply(&[]));
    }
    ser_err_event(reply, seq, Error::new(es, kind)).map(Answered::Reply)
}

/// The error event of `refusal` under `seq`. A property and a method number their steps alike.
fn refused<'r, C: AsCommon>(
    reply: &'r mut [u8],
    seq: u32,
    item: FlatItem,
    refusal: &Refusal<C>,
) -> Result<Answered<'r>, ShrinkWrapError> {
    const { assert!(err_seq::property::WRITE_DECODE == err_seq::method::ARGS) };
    const { assert!(err_seq::property::HANDLER == err_seq::method::HANDLER) };
    const { assert!(err_seq::property::VALUE == err_seq::method::OUTPUT) };
    let (es, kind) = match refusal {
        Refusal::Common(common) => {
            return common
                .with_common(|common| {
                    let kind = ErrorKind::Common(common);
                    ser_err_event(reply, seq, Error::new(err_seq::property::HANDLER, kind))
                })
                .map(Answered::Reply);
        }
        Refusal::Undecodable if item == FlatItem::Method => {
            (err_seq::method::ARGS, ErrorKind::ArgsDesFailed)
        }
        Refusal::Undecodable => (
            err_seq::property::WRITE_DECODE,
            ErrorKind::PropertyDesFailed,
        ),
        Refusal::Unimplemented => (err_seq::property::HANDLER, ErrorKind::Unimplemented),
        Refusal::TooLong => (err_seq::property::VALUE, ErrorKind::ResponseSerFailed),
        Refusal::Overloaded => (err_seq::property::HANDLER, ErrorKind::Overloaded),
    };
    refuse(reply, seq, es, kind)
}
