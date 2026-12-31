//! Shared paths of the generated server dispatcher (SRV-51, SRV-52): what every arm of every level would otherwise
//! carry inline lives here once, `#[inline(never)]`, so a firmware pays for it once instead of per resource.
//!
//! The generated code calls these; they are public for it, not meant to be called by hand. Each takes the
//! handler's whole result and does what every arm did with it: start the reply's event kind, serialize the value,
//! write a user error, or answer `Unimplemented`.
//!
//! A firmware has one copy of each path, whatever the types of its resources (SRV-55): the generic entry points are
//! `#[inline(always)]` and only match the result and hand the value on as an [ErasedValue], a pointer and the
//! type's serializer. What is left per type is that serializer's thunk, [des] and the type's own serdes.
//!
//! Errors are written where they happen (SRV-52): [err] rewinds the writer to where the reply starts
//! ([Dispatch::before]) and writes the [Error] there, and the level returns [WrAction::WrittenErr]. Nothing but a
//! one or two byte [WrAction] goes up through the levels, so no `Result` is copied from level to level.

use crate::builder::ErrorBuilder;
#[cfg(feature = "std")]
use crate::builder::{EventBuilder, EventKindBuilder};
use crate::stream::StreamOpened;
use crate::{
    Error, ErrorKind, ErrorKindDiscriminants, Request, RequestKind, ResourceIndex, StreamSideband,
    err_seq,
};
use core::marker::PhantomData;
use wire_weaver::shrink_wrap::{
    BufReader, BufWriter, DeserializeShrinkWrap, ElementSize, Error as ShrinkWrapError, RawUnsized,
    RefVec, SerializeShrinkWrap,
    buf_writer::{BufWriterState, UnsizedBuilder},
};
use wire_weaver::{Encoded, Error as HandlerError, Failure, GetResult, RpcResult, SetResult};
use ww_error::{CommonError, Detail, RawCommonError, WriteDetail};

/// What a level of the generated dispatcher did with a request. The reply, value or error, is in the writer the
/// level got; the root fills in the event kind and the result flag.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WrAction {
    /// An `Ok` reply was written: its event kind's nibble at [Dispatch::before] (not in a multi request's
    /// element), then the value if it has one.
    WrittenOk,
    /// An error was written at [Dispatch::before].
    WrittenErr,
    /// Request handled, nothing to send back but an acknowledgement: answered with `Written`.
    Acknowledged,
    /// Nothing to send now: the handler answers later, or the reply was sent as a whole event.
    Deferred,
    /// The writer holds the whole reply event from its start ([write_whole]): the root sends it as it is.
    Whole,
    /// Not even the error fits into the writer: the server returns this error and sends nothing.
    Failed(ShrinkWrapError),
}

/// What a request asks of an item that may answer it through the `&self` handlers: the generated `is_shared` and
/// `runs_beside` walk its path with it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SharedAsk {
    /// `Call`, `MultiCall`: a method.
    Call,
    /// `Read`, `MultiRead`: a readable property.
    Read,
    /// `SinkWrite`, `SinkWriteUnits`: a credit sink takes an item (SRV-116).
    SinkItem,
    /// `Ack`, `Resend`: a counted or reliable stream (SRV-116).
    StreamAck,
    /// `Query`: such a stream or a credit sink (SRV-116).
    Query,
}

impl SharedAsk {
    /// What `kind` asks; `None` for a request that only the `&mut self` handlers answer.
    pub fn of(kind: &RequestKind<'_>) -> Option<SharedAsk> {
        match kind {
            RequestKind::Call { .. } => Some(SharedAsk::Call),
            RequestKind::Read => Some(SharedAsk::Read),
            #[cfg(feature = "multi")]
            RequestKind::MultiCall { .. } => Some(SharedAsk::Call),
            #[cfg(feature = "multi")]
            RequestKind::MultiRead { .. } => Some(SharedAsk::Read),
            #[cfg(feature = "streams")]
            RequestKind::SinkWrite { .. } | RequestKind::SinkWriteUnits { .. } => {
                Some(SharedAsk::SinkItem)
            }
            #[cfg(feature = "streams")]
            RequestKind::StreamSideband {
                sideband: StreamSideband::Ack { .. } | StreamSideband::Resend { .. },
            } => Some(SharedAsk::StreamAck),
            #[cfg(feature = "streams")]
            RequestKind::StreamSideband {
                sideband: StreamSideband::Query { .. },
            } => Some(SharedAsk::Query),
            _ => None,
        }
    }

    /// Whether it is a call or a read, which run side by side; anything else runs beside them, one at a time.
    pub fn is_call_or_read(self) -> bool {
        matches!(self, SharedAsk::Call | SharedAsk::Read)
    }
}

/// What a level needs to know about the request it handles besides the path ahead: passed down by reference.
/// `MULTI` is the server's `multi_req`: without it no code for elements of a multi request is linked.
#[derive(Clone, Copy)]
pub struct Dispatch<'d, const MULTI: bool> {
    /// The request, or in a multi request the element's (`Read`, `Call`, `Write`).
    pub request: &'d Request<'d>,
    /// The whole path of the resource.
    pub path: &'d [ResourceIndex],
    /// Where the reply starts in the writer: its event kind, or a multi request's element.
    pub before: BufWriterState,
    /// The request is an element of a multi request: no event kind of its own, values written as elements.
    pub in_multi: bool,
    /// The API the request says it was built for, see [api](Self::api).
    #[cfg(feature = "mounts")]
    pub(crate) api: Option<crate::mount::ApiTag>,
}

impl<'d, const MULTI: bool> Dispatch<'d, MULTI> {
    /// A request of its own for the resource at `path`, its reply starting at `before`.
    #[inline(always)]
    pub fn new(
        request: &'d Request<'d>,
        path: &'d [ResourceIndex],
        before: BufWriterState,
    ) -> Self {
        Dispatch {
            request,
            path,
            before,
            in_multi: false,
            #[cfg(feature = "mounts")]
            api: None,
        }
    }

    /// The same as an element of a multi request.
    #[inline(always)]
    pub fn element(self) -> Self {
        Dispatch {
            in_multi: true,
            ..self
        }
    }

    /// The same for a request that names the API of its mount slot (SRV-129).
    #[cfg(feature = "mounts")]
    #[inline(always)]
    pub fn built_for(self, api: Option<crate::mount::ApiTag>) -> Self {
        Dispatch { api, ..self }
    }

    /// The API of the mount slot the request says it was built for, `None` when it doesn't say.
    #[cfg(feature = "mounts")]
    #[inline(always)]
    pub fn api(&self) -> Option<crate::mount::ApiTag> {
        self.api
    }

    #[inline(always)]
    fn in_multi(&self) -> bool {
        MULTI && self.in_multi
    }
}

/// The error `(err_seq, kind)` as the reply, written where the reply starts: the one cold path of every error site
/// of the dispatcher, so each site is two constants and a call.
#[inline(always)]
pub fn err<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    err_seq: u32,
    kind: ErrorKindDiscriminants,
) -> WrAction {
    write_err(wr, &d.before, err_seq, kind)
}

/// The answer to a request into a mount slot that was built for another API than the mounted one
/// ([MountAnswer::Changed](crate::mount::MountAnswer::Changed)): `MountChanged`, or `Unavailable` from a firmware built
/// without the feature `mounts`, which has no such error.
pub fn mount_changed<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    err_seq: u32,
) -> WrAction {
    #[cfg(feature = "mounts")]
    let kind = ErrorKindDiscriminants::MountChanged;
    #[cfg(not(feature = "mounts"))]
    let kind = ErrorKindDiscriminants::Unavailable;
    err(wr, d, err_seq, kind)
}

/// [err] for a site whose [ErrorKind] is only known at run time.
#[inline(always)]
pub fn err_kind<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    err_seq: u32,
    kind: ErrorKind<'_>,
) -> WrAction {
    write_error_at(wr, &d.before, &Error::new(err_seq, kind))
}

#[cold]
#[inline(never)]
fn write_err(
    wr: &mut BufWriter<'_>,
    before: &BufWriterState,
    err_seq: u32,
    kind: ErrorKindDiscriminants,
) -> WrAction {
    use ErrorKindDiscriminants as D;
    let kind = match kind {
        D::OperationNotSupported => ErrorKind::OperationNotSupported,
        D::BadPath => ErrorKind::BadPath,
        D::BadIndex => ErrorKind::BadIndex,
        D::ExpectedArrayIndexGotNone => ErrorKind::ExpectedArrayIndexGotNone,
        D::ArrayIndexDesFailed => ErrorKind::ArrayIndexDesFailed,
        D::ArgsDesFailed => ErrorKind::ArgsDesFailed,
        D::PathDesFailed => ErrorKind::PathDesFailed,
        D::PropertyDesFailed => ErrorKind::PropertyDesFailed,
        D::ResponseSerFailed => ErrorKind::ResponseSerFailed,
        D::Unimplemented => ErrorKind::Unimplemented,
        D::ReadPropertyWithSeqZero => ErrorKind::ReadPropertyWithSeqZero,
        D::PathKindNotSupported => ErrorKind::PathKindNotSupported,
        D::UserBytes => ErrorKind::UserBytes(RefVec::new_bytes(&[])),
        D::UserStr => ErrorKind::UserStr(""),
        D::TraitNotFound => ErrorKind::TraitNotFound,
        D::StreamNoSession => ErrorKind::StreamNoSession,
        D::StreamStoreFailed => ErrorKind::StreamStoreFailed,
        D::Overloaded => ErrorKind::Overloaded,
        D::Unavailable => ErrorKind::Unavailable,
        D::ClockNotLocked => ErrorKind::ClockNotLocked,
        D::AtQueueFull => ErrorKind::AtQueueFull,
        #[cfg(feature = "mounts")]
        D::MountChanged => ErrorKind::MountChanged,
        // written with its payload by `common_error`, never through here; nor is a kind of a newer version
        D::Common | D::Unknown(_) => ErrorKind::OperationNotSupported,
        // a host server's own answers (SRV-47), never a dispatcher's
        #[cfg(feature = "std")]
        D::DeadlineExceeded | D::Cancelled | D::Internal => ErrorKind::OperationNotSupported,
        // a locked device's is written with its reason by `write_denied`
        #[cfg(any(feature = "std", feature = "lock"))]
        D::Denied => ErrorKind::OperationNotSupported,
    };
    write_error_at(wr, before, &Error::new(err_seq, kind))
}

/// What a device's detail type of its common errors is (`ww_error::Detail::Typed`): `Infallible` for one that only
/// names things by text. Its value reaches [common_error] through [WriteDetail], so one copy of that function
/// serves every item whatever `D`.
pub trait DetailType: WriteDetail + SerializeShrinkWrap {}
impl<D: WriteDetail + SerializeShrinkWrap> DetailType for D {}

/// A handler's common error as the reply, written where the reply starts: one copy for every item of a firmware,
/// whatever its types.
#[inline(never)]
pub fn common_error<const MULTI: bool, D: DetailType>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    err_seq: u32,
    error: &CommonError<'_, D>,
) -> WrAction {
    write_error_at(
        wr,
        &d.before,
        &Error::new(err_seq, ErrorKind::Common(error.as_raw())),
    )
}

/// A deferred method's common error as its reply event: `reply_to` is `cx.reply_to()` of the call.
pub async fn send_common_error<M>(
    out: &mut impl wire_weaver::EventOut,
    reply_to: wire_weaver::ReplyTo<M>,
    error: &RawCommonError<'_>,
) -> Result<(), wire_weaver::SendError> {
    out.send_reply_with(reply_to.route(), |scratch| {
        ser_common_error_event(scratch, reply_to.seq, error)
    })
    .await
}

/// [send_common_error] of a blocking server.
pub fn send_common_error_blocking<M>(
    out: &mut impl wire_weaver::BlockingEventOut,
    reply_to: wire_weaver::ReplyTo<M>,
    error: &RawCommonError<'_>,
) -> Result<(), wire_weaver::SendError> {
    out.send_reply_with_blocking(reply_to.route(), |scratch| {
        ser_common_error_event(scratch, reply_to.seq, error)
    })
}

/// The error event of a deferred method's common error in `scratch`: its length.
pub fn ser_common_error_event(
    scratch: &mut [u8],
    seq: u32,
    error: &RawCommonError<'_>,
) -> Result<usize, ShrinkWrapError> {
    let error = Error::new(err_seq::method::HANDLER, ErrorKind::Common(error.clone()));
    Ok(crate::util::ser_err_event(scratch, seq, error)?.len())
}

/// Writes `event`, a whole reply event (a mount slot's [Replied](crate::mount::MountAnswer::Replied)), in place of the
/// reply the root started: [WrAction::Whole]. `false` when it doesn't fit, then the started reply is still there.
#[inline(never)]
pub fn write_whole(wr: &mut BufWriter<'_>, event: &[u8]) -> bool {
    let started = wr.save_state();
    wr.reset();
    // nothing is copied when it doesn't fit
    if wr.write_raw_slice(event).is_ok() {
        return true;
    }
    wr.restore_state(started);
    false
}

/// The whole reply event to `request` in a buffer of its own, for an answer that didn't fit the scratch buffer: a
/// value (`ok`) or an error, which `ser` writes as it did into the scratch buffer. Feature `std`.
///
/// # Errors
///
/// The error of `ser`.
#[cfg(feature = "std")]
pub fn reply_event(
    request: &Request<'_>,
    ok: bool,
    mut ser: impl FnMut(&mut BufWriter<'_>) -> Result<(), ShrinkWrapError>,
) -> Result<Vec<u8>, ShrinkWrapError> {
    wire_weaver::grow::written_bytes(|buf| {
        let mut wr = BufWriter::new(buf);
        let event = EventBuilder::new(request.seq.0, &mut wr)?;
        if ok {
            let kind = EventKindBuilder::new(&mut wr)?;
            ser(&mut wr)?;
            kind.finish_with_kind(request.kind.discriminants(), &mut wr);
        } else {
            ser(&mut wr)?;
        }
        event.finish(ok, &mut wr);
        Ok(wr.finish_and_take()?.len())
    })
}

/// Refuses what acts at a level that must be armed, on a server without armed levels (SRV-122): written at `before`.
#[cold]
#[inline(never)]
pub fn write_needs_hold(wr: &mut BufWriter<'_>, before: &BufWriterState) -> WrAction {
    write_error_at(wr, before, &crate::needs_hold())
}

/// Refuses what would leave a lasting change on a device whose lock is closed (CBUS-26): written at `before`.
#[cfg(feature = "lock")]
#[cold]
#[inline(never)]
pub fn write_denied(wr: &mut BufWriter<'_>, before: &BufWriterState) -> WrAction {
    write_error_at(wr, before, &crate::locked())
}

/// The error of a call of `ww_arming::Arming` that is not run as it arrives (SRV-122), or that no table of armed levels
/// was there for.
pub fn arming_refusal() -> Error<'static> {
    let reason = Detail::text("arm, ping and disarm run only as they arrive");
    Error::new(
        err_seq::ARM_AT_ONCE,
        ErrorKind::Common(CommonError::Refused { reason }),
    )
}

/// Refuses the item `id` of a `ww_arming::Arming` that reached the dispatcher: written at `before`.
#[cold]
#[inline(never)]
pub fn write_arming_refused(wr: &mut BufWriter<'_>, before: &BufWriterState, id: u32) -> WrAction {
    let error = match id {
        0..=2 => arming_refusal(),
        3 => Error::new(err_seq::LEVEL_OMITTED, ErrorKind::Unimplemented),
        _ => Error::new(err_seq::LEVEL_BAD_PATH, ErrorKind::BadPath),
    };
    write_error_at(wr, before, &error)
}

/// The request behind a write of the program itself, which nobody sent: no `seq`, an empty path.
pub fn own_request() -> Request<'static> {
    let path = crate::RefVec::Slice { slice: &[] };
    let data = crate::TailBytes(&[]);
    Request {
        seq: crate::UVlq32Backfill(0),
        priority: wire_weaver::Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: crate::PathKind::Absolute { path },
        kind: RequestKind::Write { data },
    }
}

/// `write_start_values` of a server without armed levels (SRV-122) could not write every value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartNotWritten {
    /// The first property it is about, `supply.voltage`.
    pub property: &'static str,
}

impl StartNotWritten {
    /// Notes that `property` was not written, unless another one is noted already.
    #[doc(hidden)]
    pub fn note(written: &mut Result<(), Self>, property: &'static str) {
        if written.is_ok() {
            *written = Err(StartNotWritten { property });
        }
    }
}

impl core::fmt::Display for StartNotWritten {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "the start value of `{}` was not written", self.property)
    }
}

impl core::error::Error for StartNotWritten {}

/// `error` written at `before`, the start of the reply.
#[inline(never)]
pub fn write_error_at(
    wr: &mut BufWriter<'_>,
    before: &BufWriterState,
    error: &Error<'_>,
) -> WrAction {
    // a handler or a reply path could have started to write before it failed
    wr.restore_state(*before);
    match wr.write(error) {
        Ok(()) => WrAction::WrittenErr,
        Err(e) => WrAction::Failed(e),
    }
}

/// Starts an `Ok` answer: its event kind's nibble, filled in at the root (in a multi request's element, nothing).
#[inline(never)]
pub fn start<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
) -> Result<(), ShrinkWrapError> {
    if d.in_multi() {
        Ok(())
    } else {
        wr.write_nib_masked(0)
    }
}

// --8<-- [start:erased]
/// A value to write with its type erased (SRV-55): a pointer to it and its type's serializer. The reply paths take
/// this instead of being generic over the value's type, so a firmware has one copy of each path; what it has per
/// type is only a small thunk around the type's own `ser_shrink_wrap`.
///
/// `SerializeShrinkWrap` has associated constants and isn't dyn-compatible, and a `&dyn` of a helper trait would
/// add a vtable per type to flash: a plain `fn` pointer is the smallest handle.
#[derive(Clone, Copy)]
pub struct ErasedValue<'a> {
    value: *const (),
    ser: ErasedSer,
    _value: PhantomData<&'a ()>,
}

type ErasedSer = unsafe fn(*const (), &mut BufWriter<'_>) -> Result<(), ShrinkWrapError>;
// --8<-- [end:erased]

impl<'a> ErasedValue<'a> {
    // --8<-- [start:erased_new]
    /// `value` and its type's serializer.
    #[inline(always)]
    pub fn new<T: SerializeShrinkWrap>(value: &'a T) -> Self {
        ErasedValue {
            value: (value as *const T).cast(),
            ser: ser_erased::<T>,
            _value: PhantomData,
        }
    }
    // --8<-- [end:erased_new]

    /// The value as the root of what follows, [SerializeShrinkWrap::ser_shrink_wrap].
    #[inline(always)]
    fn ser(self, wr: &mut BufWriter<'_>) -> Result<(), ShrinkWrapError> {
        // SAFETY: `value` and `ser` were made together by `new` from a `&'a T` and `ser_erased::<T>`, and the
        // `'a` of `self` keeps that reference alive
        unsafe { (self.ser)(self.value, wr) }
    }

    /// The value as an element, [BufWriter::write]: an unsized one (`is_unsized`) behind its size.
    #[inline(always)]
    fn write(self, wr: &mut BufWriter<'_>, is_unsized: bool) -> Result<(), ShrinkWrapError> {
        if is_unsized {
            let builder = UnsizedBuilder::new(wr)?;
            self.ser(wr)?;
            builder.finish(wr)
        } else {
            self.ser(wr)
        }
    }
}

/// `T` is [ElementSize::Unsized]: as an element (of a multi request, in a user error) it is written behind its
/// size. Not in [ErasedValue], which is then two words: a separate argument is dropped by LLVM from the paths that
/// don't use it (every value path of a server without `multi_req`), a field is built at every call site.
#[inline(always)]
const fn is_unsized<T: SerializeShrinkWrap>() -> bool {
    matches!(T::ELEMENT_SIZE, ElementSize::Unsized)
}

/// The per-type part of an [ErasedValue].
///
/// # Safety
/// `value` points to a live `T`.
unsafe fn ser_erased<T: SerializeShrinkWrap>(
    value: *const (),
    wr: &mut BufWriter<'_>,
) -> Result<(), ShrinkWrapError> {
    // SAFETY: the caller's contract
    unsafe { &*value.cast::<T>() }.ser_shrink_wrap(wr)
}

/// Writes an answer's value: as the root of what follows, or as an element of a multi request.
#[inline(always)]
fn ser_value<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    value: ErasedValue<'_>,
    is_unsized: bool,
) -> Result<(), ShrinkWrapError> {
    if d.in_multi() {
        value.write(wr, is_unsized)
    } else {
        value.ser(wr)
    }
}

/// What a handler may give as the value of an item of type `T`: the `T` itself, or its bytes made at build time
/// ([Encoded], SRV-121).
#[diagnostic::on_unimplemented(
    message = "this item answers `{T}`, its handler gives `{Self}`",
    label = "expected `{T}` or `Encoded<{T}>`"
)]
pub trait Answer<T: SerializeShrinkWrap> {
    /// The value is bytes already.
    const READY: bool;
    /// The value inside a `Result`.
    type Nested<'a>: SerializeShrinkWrap
    where
        Self: 'a;

    /// The value as the root of what follows, or an element of a multi request.
    fn erased(&self) -> ErasedValue<'_>;
    /// The value inside a `Result`.
    fn nested(&self) -> Self::Nested<'_>;
}

impl<T: SerializeShrinkWrap> Answer<T> for T {
    const READY: bool = false;
    type Nested<'a>
        = &'a T
    where
        T: 'a;

    #[inline(always)]
    fn erased(&self) -> ErasedValue<'_> {
        ErasedValue::new(self)
    }

    #[inline(always)]
    fn nested(&self) -> &T {
        self
    }
}

impl<T: SerializeShrinkWrap> Answer<T> for Encoded<T> {
    const READY: bool = true;
    type Nested<'a>
        = &'a RawUnsized<'static>
    where
        T: 'a;

    /// The bytes as they are: a reply's value starts at a byte and ends the event, so it is what `to_ww_bytes` gives.
    /// One serializer for every `T`.
    #[inline(always)]
    fn erased(&self) -> ErasedValue<'_> {
        ErasedValue::new(self.raw())
    }

    #[inline(always)]
    fn nested(&self) -> &RawUnsized<'static> {
        const {
            assert!(
                is_unsized::<T>(),
                "a method that returns a `Result` takes `Encoded<T>` only of a struct or enum that can grow: not one \
                 that is `sized`, `self_describing` or `final_structure`, not a list, string or number"
            );
        }
        self.raw()
    }
}

/// Refuses bytes made at build time where they can't be copied in: an element of a multi request has a size of its own
/// only when its type is `Unsized`.
const fn check_multi<const MULTI: bool, T: SerializeShrinkWrap, V: Answer<T>>() {
    assert!(
        !MULTI || !V::READY || is_unsized::<T>(),
        "a server with `multi_req` takes `Encoded<T>` only of a struct or enum that can grow: not one that is \
         `sized`, `self_describing` or `final_structure`, not a list, string or number"
    );
}

/// What the handler of a method declared without a `Result` may answer: a value ([Answer]), or a `Result` of one and
/// the common error it can fail with.
#[diagnostic::on_unimplemented(
    message = "this method answers `{T}`, its handler gives `{Self}`",
    label = "expected `{T}`, `Encoded<{T}>`, or a `Result` of one of them and `CommonError`"
)]
pub trait CallOutput<'i, T: SerializeShrinkWrap, D> {
    /// The value, as the handler gives it.
    type Value: Answer<T>;

    /// The value, or the common error the method answers with instead.
    fn into_result(self) -> Result<Self::Value, CommonError<'i, D>>;
}

impl<'i, T: SerializeShrinkWrap, D> CallOutput<'i, T, D> for T {
    type Value = T;

    #[inline(always)]
    fn into_result(self) -> Result<T, CommonError<'i, D>> {
        Ok(self)
    }
}

impl<'i, T: SerializeShrinkWrap, D> CallOutput<'i, T, D> for Result<T, CommonError<'i, D>> {
    type Value = T;

    #[inline(always)]
    fn into_result(self) -> Result<T, CommonError<'i, D>> {
        self
    }
}

impl<'i, T: SerializeShrinkWrap, D> CallOutput<'i, T, D> for Encoded<T> {
    type Value = Encoded<T>;

    #[inline(always)]
    fn into_result(self) -> Result<Encoded<T>, CommonError<'i, D>> {
        Ok(self)
    }
}

impl<'i, T: SerializeShrinkWrap, D> CallOutput<'i, T, D>
    for Result<Encoded<T>, CommonError<'i, D>>
{
    type Value = Encoded<T>;

    #[inline(always)]
    fn into_result(self) -> Result<Encoded<T>, CommonError<'i, D>> {
        self
    }
}

/// An `Ok` answer with `value`: the event kind started, the value written (`err_seq` names the site when it doesn't
/// fit). A read of a property or a constant, the valid indices of an array.
#[inline(always)]
pub fn reply_value<const MULTI: bool, T: SerializeShrinkWrap>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    value: &T,
    err_seq: u32,
) -> WrAction {
    reply_erased(wr, d, ErasedValue::new(value), is_unsized::<T>(), err_seq)
}

/// [reply_value] of an [Answer], the value of a getter or of a `const` item: a `T` or its bytes.
#[inline(always)]
pub fn reply_answer<const MULTI: bool, T: SerializeShrinkWrap, V: Answer<T>>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    value: &V,
    err_seq: u32,
) -> WrAction {
    const { check_multi::<MULTI, T, V>() };
    reply_erased(wr, d, value.erased(), is_unsized::<T>(), err_seq)
}

/// [reply_value] of an [ErasedValue]: the one copy every value type shares.
#[inline(never)]
fn reply_erased<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    value: ErasedValue<'_>,
    is_unsized: bool,
    err_seq: u32,
) -> WrAction {
    if start(wr, d).is_err() {
        return err(
            wr,
            d,
            err_seq::REPLY_START,
            ErrorKindDiscriminants::ResponseSerFailed,
        );
    }
    if ser_value(wr, d, value, is_unsized).is_err() {
        return err(wr, d, err_seq, ErrorKindDiscriminants::ResponseSerFailed);
    }
    WrAction::WrittenOk
}

/// A call's answer from its handler's result, a [CallOutput] of a method declared without a `Result`: the
/// output (not written when the request's seq is 0, no answer is sent), the common error the handler answered with
/// instead, nothing for a deferred call (it answers later), or `Unimplemented`.
///
/// A handler that returns the value itself folds to the output path: the `Err` arm costs nothing then.
#[inline(always)]
pub fn reply_call<'i, const MULTI: bool, T, D, O>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    result: RpcResult<O>,
) -> WrAction
where
    T: SerializeShrinkWrap,
    D: DetailType + 'i,
    O: CallOutput<'i, T, D>,
{
    const { check_multi::<MULTI, T, O::Value>() };
    match result {
        RpcResult::Ready(output) => match output.into_result() {
            Ok(output) => reply_output(wr, d, output.erased(), is_unsized::<T>()),
            Err(e) => common_error(wr, d, err_seq::method::HANDLER, &e),
        },
        RpcResult::Deferred => WrAction::Deferred,
        RpcResult::Unimplemented => unimplemented_call(wr, d),
        RpcResult::Failed(f) => failed(wr, d, err_seq::method::HANDLER, &f),
    }
}

/// [reply_call] of a method declared `-> Result<T, E>`: the API's own error `E` is the `Err` of the `Result` in
/// the value, a common error is an error event instead. The `Result` is written through the same thunk whichever
/// way it went, by reference, so the `Ok` path moves nothing.
#[inline(always)]
pub fn reply_call_result<
    const MULTI: bool,
    T: SerializeShrinkWrap,
    E: SerializeShrinkWrap,
    D: DetailType,
    V: Answer<T>,
>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    result: RpcResult<Result<V, HandlerError<'_, E, D>>>,
) -> WrAction {
    match result {
        RpcResult::Ready(output) => {
            let output: Result<V::Nested<'_>, &E> = match &output {
                Ok(value) => Ok(value.nested()),
                Err(HandlerError::Api(e)) => Err(e),
                Err(HandlerError::Common(c)) => {
                    return common_error(wr, d, err_seq::method::HANDLER, c);
                }
            };
            reply_output(
                wr,
                d,
                ErasedValue::new(&output),
                is_unsized::<Result<T, E>>(),
            )
        }
        RpcResult::Deferred => WrAction::Deferred,
        RpcResult::Unimplemented => unimplemented_call(wr, d),
        RpcResult::Failed(f) => failed(wr, d, err_seq::method::HANDLER, &f),
    }
}

/// A call's output as its answer, not written when the request's seq is 0 (no answer is sent).
#[inline(never)]
fn reply_output<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    output: ErasedValue<'_>,
    is_unsized: bool,
) -> WrAction {
    if start(wr, d).is_err() {
        return err(
            wr,
            d,
            err_seq::REPLY_START,
            ErrorKindDiscriminants::ResponseSerFailed,
        );
    }
    if d.request.seq.0 != 0 && ser_value(wr, d, output, is_unsized).is_err() {
        return err(
            wr,
            d,
            err_seq::method::OUTPUT,
            ErrorKindDiscriminants::ResponseSerFailed,
        );
    }
    WrAction::WrittenOk
}

/// A method's handler answered `Unimplemented`.
#[inline(never)]
fn unimplemented_call<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
) -> WrAction {
    err(
        wr,
        d,
        err_seq::method::HANDLER,
        ErrorKindDiscriminants::Unimplemented,
    )
}

/// A property read's answer from its getter's result: the value, the API's own error `E` written in place, a
/// common error, or `Unimplemented` written in place.
#[inline(always)]
pub fn reply_get<
    const MULTI: bool,
    T: SerializeShrinkWrap,
    E: SerializeShrinkWrap,
    D: DetailType,
    V: Answer<T>,
>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    result: GetResult<V, HandlerError<'_, E, D>>,
) -> WrAction {
    match result {
        GetResult::Value(value) => {
            reply_answer::<MULTI, T, V>(wr, d, &value, err_seq::property::VALUE)
        }
        GetResult::GetError(HandlerError::Api(user_err)) => {
            write_user_error(wr, d, ErasedValue::new(&user_err), is_unsized::<E>())
        }
        GetResult::GetError(HandlerError::Common(c)) => {
            common_error(wr, d, err_seq::property::HANDLER, &c)
        }
        GetResult::Unimplemented => unimplemented_property(wr, d),
        GetResult::Failed(f) => failed(wr, d, err_seq::property::HANDLER, &f),
    }
}

/// [reply_get] of a property without an error type of its own: its getter fails with a common error.
#[inline(always)]
pub fn reply_get_common<const MULTI: bool, T: SerializeShrinkWrap, D: DetailType, V: Answer<T>>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    result: GetResult<V, CommonError<'_, D>>,
) -> WrAction {
    match result {
        GetResult::Value(value) => {
            reply_answer::<MULTI, T, V>(wr, d, &value, err_seq::property::VALUE)
        }
        GetResult::GetError(c) => common_error(wr, d, err_seq::property::HANDLER, &c),
        GetResult::Unimplemented => unimplemented_property(wr, d),
        GetResult::Failed(f) => failed(wr, d, err_seq::property::HANDLER, &f),
    }
}

/// A property write's answer from its setter's result: an `Ok` with nothing, the API's own error `E` written in
/// place, a common error, or `Unimplemented`. Errors are always sent back, even when seq is 0: they won't reach a
/// call site, but they show up in logs.
#[inline(always)]
pub fn reply_set<const MULTI: bool, E: SerializeShrinkWrap, D: DetailType>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    result: SetResult<HandlerError<'_, E, D>>,
) -> WrAction {
    match result {
        SetResult::Set => reply_ok(wr, d),
        SetResult::SetError(HandlerError::Api(user_err)) => {
            write_user_error(wr, d, ErasedValue::new(&user_err), is_unsized::<E>())
        }
        SetResult::SetError(HandlerError::Common(c)) => {
            common_error(wr, d, err_seq::property::HANDLER, &c)
        }
        SetResult::Unimplemented => unimplemented_property(wr, d),
        SetResult::Failed(f) => failed(wr, d, err_seq::property::HANDLER, &f),
    }
}

/// [reply_set] of a property without an error type of its own: its setter fails with a common error.
#[inline(always)]
pub fn reply_set_common<const MULTI: bool, D: DetailType>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    result: SetResult<CommonError<'_, D>>,
) -> WrAction {
    match result {
        SetResult::SetError(c) => reply_set_raw(wr, d, SetResult::SetError(c.as_raw())),
        SetResult::Set => reply_set_raw(wr, d, SetResult::Set),
        SetResult::Unimplemented => reply_set_raw(wr, d, SetResult::Unimplemented),
        SetResult::Failed(f) => reply_set_raw(wr, d, SetResult::Failed(f)),
    }
}

/// [reply_set_common] once per firmware, whatever the detail type.
#[inline(never)]
fn reply_set_raw<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    result: SetResult<RawCommonError<'_>>,
) -> WrAction {
    match result {
        SetResult::Set => reply_ok(wr, d),
        SetResult::SetError(c) => common_error(wr, d, err_seq::property::HANDLER, &c),
        SetResult::Unimplemented => unimplemented_property(wr, d),
        SetResult::Failed(f) => failed(wr, d, err_seq::property::HANDLER, &f),
    }
}

/// An `Ok` answer without a value: a property or a sink written.
#[inline(never)]
pub fn reply_ok<const MULTI: bool>(wr: &mut BufWriter<'_>, d: &Dispatch<'_, MULTI>) -> WrAction {
    match start(wr, d) {
        Ok(()) => WrAction::WrittenOk,
        Err(_) => err(
            wr,
            d,
            err_seq::REPLY_START,
            ErrorKindDiscriminants::ResponseSerFailed,
        ),
    }
}

/// A handler's [Failure] (SRV-49) as the answer: the common error the call answered with, or the kind of its
/// error (`Denied`, `DeadlineExceeded`, `Cancelled`, `Overloaded`, `Unimplemented`; the rest is `Internal`).
/// Without `std` there is no failure to write: the variant has no value then.
#[inline(always)]
pub fn failed<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    err_seq: u32,
    failure: &Failure,
) -> WrAction {
    failure.inhabited();
    write_failure(wr, d, err_seq, failure)
}

/// [failed], out of line.
#[cold]
#[inline(never)]
fn write_failure<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    err_seq: u32,
    failure: &Failure,
) -> WrAction {
    #[cfg(feature = "std")]
    {
        write_error_at(wr, &d.before, &failure_error(err_seq, failure))
    }
    #[cfg(not(feature = "std"))]
    {
        let _ = failure;
        err(
            wr,
            d,
            err_seq,
            ErrorKindDiscriminants::OperationNotSupported,
        )
    }
}

/// The error a host is answered for `failure` at `err_seq`: its common error, or its kind (`Unavailable`,
/// `MessageTooBig` and `Internal` as `Internal`).
pub fn failure_error(err_seq: u32, failure: &Failure) -> Error<'_> {
    #[cfg(feature = "std")]
    {
        use wire_weaver::call::ErrorKind as K;
        if let Some(c) = failure.common() {
            return Error::new(err_seq, ErrorKind::Common(c));
        }
        let kind = match failure.error().kind() {
            K::Unimplemented => ErrorKind::Unimplemented,
            K::Denied => ErrorKind::Denied {
                reason: failure.error().deny_reason(),
            },
            K::DeadlineExceeded => ErrorKind::DeadlineExceeded,
            K::Cancelled => ErrorKind::Cancelled,
            K::Overloaded => ErrorKind::Overloaded,
            K::BadIndex => ErrorKind::BadIndex,
            K::Unavailable => ErrorKind::Unavailable,
            _ => ErrorKind::Internal,
        };
        Error::new(err_seq, kind)
    }
    #[cfg(not(feature = "std"))]
    {
        failure.inhabited();
        Error::new(err_seq, ErrorKind::OperationNotSupported)
    }
}

/// Why the generated `observe_request` refused an `Observe` request, nothing applied: an error of its own, or the
/// failure of a call it made to the local trait (CLT-58: valid indices, opening a property's watch). Without `std`
/// there is no failure, so it is the error alone.
#[derive(Debug)]
pub enum ObserveFailed {
    /// Refused by the generated code itself.
    Refused(Error<'static>),
    /// A call to the local trait failed, answered at `err_seq`. Not in firmware, which has no local trait: the
    /// type stays the size of an `Error` there.
    #[cfg(feature = "std")]
    Failed { err_seq: u32, failure: Failure },
}

impl ObserveFailed {
    /// Write the error the host is answered with.
    pub fn write(&self, wr: &mut BufWriter<'_>) -> Result<(), ShrinkWrapError> {
        match self {
            ObserveFailed::Refused(e) => wr.write(e),
            #[cfg(feature = "std")]
            ObserveFailed::Failed { err_seq, failure } => {
                wr.write(&failure_error(*err_seq, failure))
            }
        }
    }
}

impl From<Error<'static>> for ObserveFailed {
    fn from(e: Error<'static>) -> Self {
        ObserveFailed::Refused(e)
    }
}

/// A getter or setter answered `Unimplemented`.
#[inline(never)]
fn unimplemented_property<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
) -> WrAction {
    err(
        wr,
        d,
        err_seq::property::HANDLER,
        ErrorKindDiscriminants::Unimplemented,
    )
}

/// A user error written in place, inside [ErrorKind::UserBytes].
#[inline(never)]
fn write_user_error<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    user_err: ErasedValue<'_>,
    is_unsized: bool,
) -> WrAction {
    let es = err_seq::USER_ERROR;
    let failed = |wr: &mut BufWriter<'_>| err(wr, d, es, ErrorKindDiscriminants::ResponseSerFailed);
    let Ok(builder) = ErrorBuilder::new(es, wr) else {
        return failed(wr);
    };
    if user_err.write(wr, is_unsized).is_err() {
        return failed(wr);
    }
    match builder.finish_with_kind(ErrorKindDiscriminants::UserBytes, wr) {
        Ok(()) => WrAction::WrittenErr,
        Err(_) => failed(wr),
    }
}

/// A stream open's answer: the session in `opened` (its head) and the stream function's `output`.
#[inline(always)]
pub fn reply_opened<const MULTI: bool, T: SerializeShrinkWrap>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    opened: &StreamOpened<'_>,
    output: &T,
) -> WrAction {
    reply_opened_erased(wr, d, opened, ErasedValue::new(output))
}

/// [reply_opened] of an [ErasedValue].
#[inline(never)]
fn reply_opened_erased<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    opened: &StreamOpened<'_>,
    output: ErasedValue<'_>,
) -> WrAction {
    if start(wr, d).is_err() {
        return err(
            wr,
            d,
            err_seq::REPLY_START,
            ErrorKindDiscriminants::ResponseSerFailed,
        );
    }
    if opened.ser_head(wr).is_err() || output.ser(wr).is_err() {
        return err(
            wr,
            d,
            err_seq::stream::OPENED,
            ErrorKindDiscriminants::ResponseSerFailed,
        );
    }
    WrAction::WrittenOk
}

/// The open answer of a plain stream (no session, nothing kept) from its stream function's result,
/// [RpcResult::output] of a function declared without a `Result`: the closed head and the output, or the common
/// error the function refused the open with; a stream function can't defer, a deferred one is refused.
#[inline(always)]
pub fn reply_open_plain<const MULTI: bool, T: SerializeShrinkWrap, D: DetailType>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    result: RpcResult<Result<T, CommonError<'_, D>>>,
) -> WrAction {
    match result {
        RpcResult::Ready(Ok(output)) => reply_opened_plain(wr, d, ErasedValue::new(&output)),
        RpcResult::Ready(Err(e)) => common_error(wr, d, err_seq::stream::OPEN, &e),
        RpcResult::Deferred => refuse_open(wr, d, ErrorKindDiscriminants::OperationNotSupported),
        RpcResult::Unimplemented => refuse_open(wr, d, ErrorKindDiscriminants::Unimplemented),
        RpcResult::Failed(f) => failed(wr, d, err_seq::stream::OPEN, &f),
    }
}

/// [reply_open_plain] of a stream function declared `-> Result<T, E>`: `E` is the `Err` of the `Result` in the
/// answer, a common error an error event instead.
#[inline(always)]
pub fn reply_open_plain_result<
    const MULTI: bool,
    T: SerializeShrinkWrap,
    E: SerializeShrinkWrap,
    D: DetailType,
>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    result: RpcResult<Result<T, HandlerError<'_, E, D>>>,
) -> WrAction {
    match result {
        RpcResult::Ready(output) => {
            let output: Result<&T, &E> = match &output {
                Ok(value) => Ok(value),
                Err(HandlerError::Api(e)) => Err(e),
                Err(HandlerError::Common(c)) => {
                    return common_error(wr, d, err_seq::stream::OPEN, c);
                }
            };
            reply_opened_plain(wr, d, ErasedValue::new(&output))
        }
        RpcResult::Deferred => refuse_open(wr, d, ErrorKindDiscriminants::OperationNotSupported),
        RpcResult::Unimplemented => refuse_open(wr, d, ErrorKindDiscriminants::Unimplemented),
        RpcResult::Failed(f) => failed(wr, d, err_seq::stream::OPEN, &f),
    }
}

/// [reply_opened] with the closed head of a plain stream, built here once instead of at every call site.
#[inline(never)]
fn reply_opened_plain<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    output: ErasedValue<'_>,
) -> WrAction {
    reply_opened_erased(wr, d, &StreamOpened::closed(), output)
}

/// A plain stream's open refused: its function deferred or is unimplemented.
#[inline(never)]
fn refuse_open<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    kind: ErrorKindDiscriminants,
) -> WrAction {
    err(wr, d, err_seq::stream::OPEN, kind)
}

/// A plain sink's or stream's answer to a sideband: the sideband handler's answer with the resource's path, or
/// only an acknowledgement.
#[inline(never)]
pub fn reply_sideband<const MULTI: bool>(
    wr: &mut BufWriter<'_>,
    d: &Dispatch<'_, MULTI>,
    answer: Option<StreamSideband>,
) -> WrAction {
    let Some(sideband) = answer else {
        // nothing to send back, but the host may wait with the request's seq
        return WrAction::Acknowledged;
    };
    if start(wr, d).is_err() {
        return err(
            wr,
            d,
            err_seq::REPLY_START,
            ErrorKindDiscriminants::ResponseSerFailed,
        );
    }
    if wr.write(&RefVec::Slice { slice: d.path }).is_err() || wr.write(&sideband).is_err() {
        return err(
            wr,
            d,
            err_seq::stream::SIDEBAND,
            ErrorKindDiscriminants::ResponseSerFailed,
        );
    }
    WrAction::WrittenOk
}

/// A value decoded from the bytes of a request (a property write's value, a call's arguments); `None` when they
/// don't decode.
#[inline(never)]
pub fn des<'i, T: DeserializeShrinkWrap<'i>>(bytes: &'i [u8]) -> Option<T> {
    let mut rd = BufReader::new(bytes);
    T::des_shrink_wrap(&mut rd).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PathKind, Priority, RequestKind};
    use wire_weaver::prelude::derive_shrink_wrap;
    use wire_weaver::shrink_wrap::UVlq32Backfill;

    #[test]
    fn err_rewinds_and_writes_the_error() {
        let request = Request {
            seq: UVlq32Backfill(1),
            priority: Priority::NORMAL.to_wire(),
            context: Default::default(),
            path_kind: PathKind::absolute(&[]),
            kind: RequestKind::Read,
        };
        let mut buf = [0u8; 32];
        let mut wr = BufWriter::new(&mut buf);
        wr.write_u8(0xAA).unwrap();
        let d = Dispatch::<'_, false>::new(&request, &[], wr.save_state());
        wr.write_u8(0xBB).unwrap();
        assert_eq!(
            err(&mut wr, &d, 42, ErrorKindDiscriminants::BadPath),
            WrAction::WrittenErr
        );
        let bytes = wr.finish_and_take().unwrap();
        let mut expected = [0u8; 32];
        let mut ex = BufWriter::new(&mut expected);
        ex.write_u8(0xAA).unwrap();
        ex.write(&Error::new(42, ErrorKind::BadPath)).unwrap();
        assert_eq!(bytes, ex.finish_and_take().unwrap());
    }

    /// A device's detail type of its common errors (STD-138).
    #[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy), ww_repr = unib32)]
    enum Holder {
        Usb,
        Led { index: u8 },
    }

    /// A typed detail goes out through the [WriteDetail] bridge of [common_error] and comes back as the raw bytes a
    /// host holds, which decode to the device's value.
    #[cfg(feature = "std")]
    #[test]
    fn typed_detail_round_trips() {
        use wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned;
        use ww_error::{CommonErrorOwned, Detail, DetailOwned};
        let request = Request {
            seq: UVlq32Backfill(1),
            priority: Priority::NORMAL.to_wire(),
            context: Default::default(),
            path_kind: PathKind::absolute(&[]),
            kind: RequestKind::Read,
        };
        let mut buf = [0u8; 32];
        let mut wr = BufWriter::new(&mut buf);
        let d = Dispatch::<'_, false>::new(&request, &[], wr.save_state());
        let held = CommonError::InUse {
            by: Detail::Typed(Holder::Led { index: 3 }),
        };
        let result: RpcResult<Result<(), CommonError<'_, Holder>>> = RpcResult::Ready(Err(held));
        assert_eq!(
            reply_call::<_, (), Holder, _>(&mut wr, &d, result),
            WrAction::WrittenErr
        );
        let bytes = wr.finish_and_take().expect("the error fits");
        let error = crate::ErrorOwned::from_ww_bytes_owned(bytes).expect("an error");
        let crate::ErrorKindOwned::Common(raw) = &error.kind else {
            panic!("a common error, got {error:?}");
        };
        assert_eq!(
            raw.typed::<Holder>().expect("a Holder"),
            CommonErrorOwned::InUse {
                by: DetailOwned::Typed(Holder::Led { index: 3 })
            }
        );
        assert_eq!(
            error.to_string(),
            "In use by typed detail [10, 03] (common error at item site 2 (handler))"
        );
    }
}

/// A trait a `GlobalFull` path reaches on a server without introspection (SRV-53): the trait's
/// [ww_global::trait_hash], the version of its crate the server was built with, and the trait's absolute path. The
/// generated server has a `const` table of these instead of the crate and trait names.
#[derive(Clone, Copy, Debug)]
pub struct GlobalTrait {
    /// [ww_global::trait_hash] of the crate id and trait name.
    pub hash: u32,
    /// Major version of the trait's crate.
    pub major: u16,
    /// Minor version of the trait's crate: before 1.0 it has to match too.
    pub minor: u16,
    /// Absolute path of the trait in the API tree.
    pub path: &'static [ResourceIndex],
}

/// Absolute path of the trait `trait_name` of `gid`'s crate in `table`, None when the table has no such trait or
/// only an incompatible version of it (another major, or another minor before 1.0, as
/// `FullVersion::is_protocol_compatible`). Hashes the crate id and trait name of the request, one multiply per byte.
#[inline(never)]
pub fn global_full_path(
    table: &'static [GlobalTrait],
    gid: &wire_weaver::ww_version::FullVersion<'_>,
    trait_name: &str,
) -> Option<&'static [ResourceIndex]> {
    let hash = ww_global::trait_hash(gid.crate_id, trait_name);
    let t = table.iter().find(|t| t.hash == hash)?;
    let (major, minor) = (gid.version.major.0, gid.version.minor.0);
    version_compatible(u32::from(t.major), u32::from(t.minor), major, minor).then_some(t.path)
}

/// Whether the crate version `major.minor` a global path names reaches a trait whose crate was built at
/// `built_major.built_minor`: the same major from 1.0 on, the same major and minor before it, as
/// `FullVersion::is_protocol_compatible`.
pub fn version_compatible(built_major: u32, built_minor: u32, major: u32, minor: u32) -> bool {
    if built_major >= 1 {
        major == built_major
    } else {
        major == 0 && minor == built_minor
    }
}
