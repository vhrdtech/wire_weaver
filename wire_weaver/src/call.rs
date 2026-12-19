//! What a call through an API's local trait (CLT-57) gives besides its value, without the client runtime (SRV-48):
//! [Error] and [CallError] for the ways a call fails, [ItemStream] for the items of a stream, [ItemSource] for the
//! items written to a sink (CLT-76), [BoxFuture] for the trait's `Dyn` companion; [LocalItemStream],
//! [LocalItemSource] and [LocalBoxFuture] for a trait made with `local_trait_send = false` (SRV-73).
//!
//! The generated client, a local implementation and (later) a trait server all speak these types, so an API crate's
//! `local` feature needs `wire_weaver` with `std` only. `wire_weaver_client`'s errors convert into them and stay
//! reachable as their [source](std::error::Error::source).

use exact_units::Bytes;
use std::convert::Infallible;
use std::fmt::{Debug, Display, Formatter};
use std::future::Future;
use std::pin::Pin;
use ww_api::ww_error::{CommonErrorOwned, RawCommonErrorOwned};

/// Future of a function of a local trait's `Dyn` companion.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Items of a stream opened through a local trait: from a device (`wire_weaver_client::Stream::into_item_stream`)
/// or from a local implementation ([item_stream]). Ends when the stream is closed; an error is the last item.
pub type ItemStream<T> = Pin<Box<dyn futures_core::Stream<Item = Result<T, Error>> + Send>>;

/// An [ItemStream] of a local implementation, e.g. from `futures_lite::stream::iter` or a channel receiver.
pub fn item_stream<T>(
    stream: impl futures_core::Stream<Item = Result<T, Error>> + Send + 'static,
) -> ItemStream<T> {
    Box::pin(stream)
}

/// Future of a function of the `Dyn` companion of a local trait without `Send` (`local_trait_send = false`).
pub type LocalBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// [ItemStream] of a local trait without `Send` (`local_trait_send = false`): its items may come from `Rc` /
/// `RefCell` state. An [ItemStream] coerces into it.
pub type LocalItemStream<T> = Pin<Box<dyn futures_core::Stream<Item = Result<T, Error>>>>;

/// A [LocalItemStream] of a local implementation, from any stream, `Send` or not.
pub fn local_item_stream<T>(
    stream: impl futures_core::Stream<Item = Result<T, Error>> + 'static,
) -> LocalItemStream<T> {
    Box::pin(stream)
}

/// Items written to a sink through a local trait (CLT-76): the implementation reads them as a stream, and how fast
/// it reads is the flow control. Ends when the writer closes the sink.
///
/// A server forwarding to the trait feeds it the host's writes, a caller of a local implementation any stream
/// ([item_source]); the generated client sends each item to the device's sink.
pub type ItemSource<T> = Pin<Box<dyn futures_core::Stream<Item = T> + Send>>;

/// An [ItemSource] from any `Send` stream, e.g. `futures_lite::stream::iter` or a channel receiver.
pub fn item_source<T>(
    stream: impl futures_core::Stream<Item = T> + Send + 'static,
) -> ItemSource<T> {
    Box::pin(stream)
}

/// [ItemSource] of a local trait without `Send` (`local_trait_send = false`). An [ItemSource] coerces into it.
pub type LocalItemSource<T> = Pin<Box<dyn futures_core::Stream<Item = T>>>;

/// A [LocalItemSource] from any stream, `Send` or not.
pub fn local_item_source<T>(
    stream: impl futures_core::Stream<Item = T> + 'static,
) -> LocalItemSource<T> {
    Box::pin(stream)
}

/// The next item of `items`, None once they ended: a stream's `next` without a combinator crate, for generated
/// code.
pub async fn next_item<S: futures_core::Stream + Unpin + ?Sized>(items: &mut S) -> Option<S::Item> {
    std::future::poll_fn(|cx| Pin::new(&mut *items).poll_next(cx)).await
}

/// The cause a call error carries: a message, another error (the client's, kept whole), or nothing.
pub type Source = Box<dyn std::error::Error + Send + Sync + 'static>;

/// What went wrong with a call, without the API's own error ([CallError::Api]).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The callee doesn't implement the item: a handler that answered `Unimplemented`, a device whose API has no
    /// such item, an item a local implementation leaves out.
    Unimplemented,
    /// The caller may not call it (SRV-46).
    Denied,
    /// The callee can't be reached or went away: not connected, disconnected, the transport failed. Trying again
    /// later may work.
    Unavailable,
    /// The call's deadline passed, or the client's timeout, before the answer came.
    DeadlineExceeded,
    /// The call was cancelled before it finished.
    Cancelled,
    /// The callee is busy: too many calls in flight. Trying again later may work.
    Overloaded,
    /// The index names no element of the resource array (CLT-58): the wire's `BadIndex`.
    BadIndex,
    /// A request or reply is longer than the link's message limit (CLT-55): which one, how long, and the limit.
    /// Trying again won't help; a smaller request, or a result in pieces (a stream, pages), does.
    MessageTooBig(MessageTooBig),
    /// The callee answered with a common error other than `Busy`, `Timeout` and `Unsupported`, which are
    /// [Overloaded](ErrorKind::Overloaded), [DeadlineExceeded](ErrorKind::DeadlineExceeded) and
    /// [Unimplemented](ErrorKind::Unimplemented): `InUse`, `Refused`, `WrongState`, `NoPower`, `InvalidArgument`,
    /// `Fault`. The error itself is the cause ([Error::common], [CallError::Common]).
    Common,
    /// Anything else: a broken reply, an incompatible API, a bug.
    Internal,
}

/// Which message of a call was over the link's limit ([ErrorKind::MessageTooBig]).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum MessageKind {
    /// The caller's request: refused before it is sent.
    Request,
    /// The callee's reply: the callee answers with this error instead.
    Reply,
}

/// A request or reply over the link's message limit ([ErrorKind::MessageTooBig]).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub struct MessageTooBig {
    pub message: MessageKind,
    /// The message's length, None where the side that refused it doesn't say (a device refusing its reply).
    pub len: Option<Bytes<u32>>,
    /// The link's limit: the smaller of the two sides'.
    pub limit: Bytes<u32>,
}

impl MessageTooBig {
    pub const fn new(message: MessageKind, len: Option<Bytes<u32>>, limit: Bytes<u32>) -> Self {
        MessageTooBig {
            message,
            len,
            limit,
        }
    }
}

/// `request` or `reply`
impl Display for MessageKind {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            MessageKind::Request => "request",
            MessageKind::Reply => "reply",
        })
    }
}

impl Display for MessageTooBig {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let what = self.message;
        match self.len {
            Some(len) => write!(
                f,
                "{what} of {len} over the link's message limit of {}",
                self.limit
            ),
            None => write!(f, "{what} over the link's message limit of {}", self.limit),
        }
    }
}

impl ErrorKind {
    /// What trying again later can get past: [Unavailable](ErrorKind::Unavailable),
    /// [Overloaded](ErrorKind::Overloaded) and [DeadlineExceeded](ErrorKind::DeadlineExceeded).
    pub fn is_transient(self) -> bool {
        matches!(
            self,
            ErrorKind::Unavailable | ErrorKind::Overloaded | ErrorKind::DeadlineExceeded
        )
    }

    /// The kind a common error folds into: `Busy` is [Overloaded](ErrorKind::Overloaded), `Timeout`
    /// [DeadlineExceeded](ErrorKind::DeadlineExceeded), `Unsupported` [Unimplemented](ErrorKind::Unimplemented), so
    /// retry logic reads one field; the rest is [Common](ErrorKind::Common).
    pub fn of_common<D>(e: &CommonErrorOwned<D>) -> ErrorKind {
        match e {
            CommonErrorOwned::Busy => ErrorKind::Overloaded,
            CommonErrorOwned::Timeout => ErrorKind::DeadlineExceeded,
            CommonErrorOwned::Unsupported => ErrorKind::Unimplemented,
            _ => ErrorKind::Common,
        }
    }

    fn describe(self) -> &'static str {
        match self {
            ErrorKind::Unimplemented => "not implemented",
            ErrorKind::Denied => "denied",
            ErrorKind::Unavailable => "unavailable",
            ErrorKind::DeadlineExceeded => "deadline exceeded",
            ErrorKind::Cancelled => "cancelled",
            ErrorKind::Overloaded => "overloaded",
            ErrorKind::BadIndex => "no element at that index",
            ErrorKind::MessageTooBig(_) => "message too big",
            ErrorKind::Common => "common error",
            ErrorKind::Internal => "internal error",
        }
    }
}

impl Display for ErrorKind {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            ErrorKind::MessageTooBig(m) => Display::fmt(m, f),
            _ => f.write_str(self.describe()),
        }
    }
}

/// A common error the callee answered with (`ww_error::CommonError`), and the text of its typed detail when the
/// caller's client could read it with the callee's detail type (API-80, CLT-93).
///
/// `Display` is the text a generated or dynamic client prints, `In use by the LEDs`; without the text the detail is
/// shown as its bytes. [Self::common] is the error as it came, and `typed::<D>()` on it reads the detail.
#[derive(Clone, PartialEq)]
pub struct CommonCall {
    common: RawCommonErrorOwned,
    text: Option<String>,
}

impl CommonCall {
    /// A common error with the text its typed detail renders as, the whole error's `Display`.
    pub fn rendered(common: RawCommonErrorOwned, text: String) -> Self {
        CommonCall {
            common,
            text: Some(text),
        }
    }

    /// The common error as the callee sent it, a typed detail as its bytes.
    pub fn common(&self) -> &RawCommonErrorOwned {
        &self.common
    }

    pub fn into_common(self) -> RawCommonErrorOwned {
        self.common
    }
}

/// The common error alone: the text is only how a client showed it.
impl core::fmt::Debug for CommonCall {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(&self.common, f)
    }
}

impl From<RawCommonErrorOwned> for CommonCall {
    /// A common error whose detail has no text: shown as its bytes.
    fn from(common: RawCommonErrorOwned) -> Self {
        CommonCall { common, text: None }
    }
}

impl Display for CommonCall {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match &self.text {
            Some(text) => f.write_str(text),
            None => Display::fmt(&self.common, f),
        }
    }
}

impl std::error::Error for CommonCall {}

/// A call failed on its way, or the callee couldn't serve it: an [ErrorKind] and what caused it.
///
/// `Display` is the cause's text where there is one (`'gpio[].set_high' is not implemented by the connected
/// device`), else the kind's (`denied`); [source](std::error::Error::source) is the cause's own source.
pub struct Error {
    kind: ErrorKind,
    source: Option<Source>,
}

impl Error {
    pub fn new(kind: ErrorKind, source: impl Into<Source>) -> Self {
        Error {
            kind,
            source: Some(source.into()),
        }
    }

    /// An error of `kind` without a cause.
    pub const fn from_kind(kind: ErrorKind) -> Self {
        Error { kind, source: None }
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The cause, e.g. a `wire_weaver_client::Error` to downcast to.
    pub fn cause(&self) -> Option<&(dyn std::error::Error + Send + Sync + 'static)> {
        self.source.as_deref()
    }

    /// Takes the cause out, e.g. to downcast it by value.
    pub fn into_cause(self) -> Option<Source> {
        self.source
    }

    pub fn unimplemented(what: impl Into<Source>) -> Self {
        Self::new(ErrorKind::Unimplemented, what)
    }

    pub fn denied(why: impl Into<Source>) -> Self {
        Self::new(ErrorKind::Denied, why)
    }

    /// The reason an authorization hook gave for denying the call (SRV-94): of a [Denied](crate::authorize::Denied)
    /// cause, in the same process or as a client read it from the error answer. `None` for another kind of error and
    /// for a denial without a reason. A remote reason is the peer's text: escape it before a terminal shows it.
    pub fn deny_reason(&self) -> Option<&str> {
        self.source
            .as_deref()?
            .downcast_ref::<crate::authorize::Denied>()?
            .reason()
    }

    pub fn unavailable(why: impl Into<Source>) -> Self {
        Self::new(ErrorKind::Unavailable, why)
    }

    pub fn internal(why: impl Into<Source>) -> Self {
        Self::new(ErrorKind::Internal, why)
    }

    /// A request or reply over the link's limit, without a cause: its text says which, how long and the limit.
    pub const fn message_too_big(too_big: MessageTooBig) -> Self {
        Self::from_kind(ErrorKind::MessageTooBig(too_big))
    }

    /// A common error the callee answered with: its kind through [ErrorKind::of_common], the error as the cause. A
    /// typed detail is its bytes (`CommonErrorOwned::to_raw` makes them), or [CommonCall::rendered] has its text.
    pub fn common(e: impl Into<CommonCall>) -> Self {
        let e = e.into();
        Self::new(ErrorKind::of_common(e.common()), e)
    }

    /// The common error the callee answered with, for an error made by [Error::common] or converted from a
    /// client's error that carries one; `None` otherwise.
    pub fn common_error(&self) -> Option<&RawCommonErrorOwned> {
        self.source
            .as_deref()
            .and_then(|s| s.downcast_ref::<CommonCall>())
            .map(CommonCall::common)
    }

    /// The common error with the text of its typed detail, see [CommonCall].
    pub fn common_call(&self) -> Option<&CommonCall> {
        self.source.as_deref()?.downcast_ref::<CommonCall>()
    }

    /// Which message was over the link's limit, how long and the limit, for [ErrorKind::MessageTooBig].
    pub fn too_big(&self) -> Option<MessageTooBig> {
        match self.kind {
            ErrorKind::MessageTooBig(m) => Some(m),
            _ => None,
        }
    }
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Error::from_kind(kind)
    }
}

impl Debug for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match &self.source {
            Some(source) => write!(f, "{:?}({source:?})", self.kind),
            None => write!(f, "{:?}", self.kind),
        }
    }
}

impl Display for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match &self.source {
            Some(source) => Display::fmt(source, f),
            None => Display::fmt(&self.kind, f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.as_deref()?.source()
    }
}

impl From<Infallible> for Error {
    fn from(e: Infallible) -> Self {
        match e {}
    }
}

/// A call to a function returning `Result<T, E>` failed: with the API's error ([CallError::Api]), or on its way or
/// unserved (the other variants, one per [ErrorKind], each with its cause if there is one).
///
/// One `?` takes an [Error] into a `Result<_, CallError<E>>`, and a match tells the outcomes apart:
///
/// ```
/// # use wire_weaver::call::{CallError, Error, ErrorKind};
/// # #[derive(Debug)] enum CounterError { DivByZero }
/// fn report(r: Result<u32, CallError<CounterError>>) -> &'static str {
///     match r {
///         Ok(_) => "ok",
///         Err(CallError::Api(CounterError::DivByZero)) => "division by zero",
///         Err(CallError::Unimplemented(_)) => "not there",
///         Err(_) => "failed on its way",
///     }
/// }
/// assert_eq!(report(Err(CallError::Api(CounterError::DivByZero))), "division by zero");
/// assert_eq!(report(Err(Error::from_kind(ErrorKind::Unimplemented).into())), "not there");
/// ```
///
/// `Display` and [source](std::error::Error::source) are transparent: the inner error's text, once.
#[non_exhaustive]
pub enum CallError<E> {
    /// The callee answered with the API's error: the `Err(e)` of the method (or of the property write).
    Api(E),
    /// The callee answered with a common error (`ww_error::CommonError`): [kind](CallError::kind) is what it folds
    /// into ([ErrorKind::of_common]). A typed detail is its bytes, with its text when the client could read it
    /// ([CommonCall]): `typed::<D>()` on [CommonCall::common] reads it.
    Common(CommonCall),
    /// [ErrorKind::Unimplemented]
    Unimplemented(Option<Source>),
    /// [ErrorKind::Denied]
    Denied(Option<Source>),
    /// [ErrorKind::Unavailable]
    Unavailable(Option<Source>),
    /// [ErrorKind::DeadlineExceeded]
    DeadlineExceeded(Option<Source>),
    /// [ErrorKind::Cancelled]
    Cancelled(Option<Source>),
    /// [ErrorKind::Overloaded]
    Overloaded(Option<Source>),
    /// [ErrorKind::BadIndex]
    BadIndex(Option<Source>),
    /// [ErrorKind::MessageTooBig]: which message, how long and the link's limit.
    MessageTooBig(MessageTooBig, Option<Source>),
    /// [ErrorKind::Internal]
    Internal(Option<Source>),
}

impl<E> CallError<E> {
    /// The API's error, if the callee answered with one.
    pub fn api(&self) -> Option<&E> {
        match self {
            CallError::Api(e) => Some(e),
            _ => None,
        }
    }

    /// The common error the callee answered with; `typed::<D>()` on it reads a typed detail.
    pub fn common(&self) -> Option<&RawCommonErrorOwned> {
        match self {
            CallError::Common(c) => Some(c.common()),
            _ => None,
        }
    }

    /// What went wrong on the way, None for the API's error. A common error gives what it folds into
    /// ([ErrorKind::of_common]: `Busy` is `Overloaded`, `Timeout` `DeadlineExceeded`, `Unsupported` `Unimplemented`,
    /// the rest `Common`), so retry logic reads one field.
    pub fn kind(&self) -> Option<ErrorKind> {
        Some(match self {
            CallError::Api(_) => return None,
            CallError::Common(c) => ErrorKind::of_common(c.common()),
            CallError::Unimplemented(_) => ErrorKind::Unimplemented,
            CallError::Denied(_) => ErrorKind::Denied,
            CallError::Unavailable(_) => ErrorKind::Unavailable,
            CallError::DeadlineExceeded(_) => ErrorKind::DeadlineExceeded,
            CallError::Cancelled(_) => ErrorKind::Cancelled,
            CallError::Overloaded(_) => ErrorKind::Overloaded,
            CallError::BadIndex(_) => ErrorKind::BadIndex,
            CallError::MessageTooBig(m, _) => ErrorKind::MessageTooBig(*m),
            CallError::Internal(_) => ErrorKind::Internal,
        })
    }

    /// The callee doesn't implement the item ([ErrorKind::Unimplemented]), or answered `Unsupported`.
    pub fn is_unimplemented(&self) -> bool {
        self.kind() == Some(ErrorKind::Unimplemented)
    }

    /// The API's error as `Ok`, or the call's error as an [Error] (a common error as [Error::common]).
    pub fn into_api(self) -> Result<E, Error> {
        let Some(kind) = self.kind() else {
            let CallError::Api(e) = self else {
                unreachable!("only Api has no kind")
            };
            return Ok(e);
        };
        let source = match self {
            CallError::Api(e) => return Ok(e),
            CallError::Common(c) => return Err(Error::common(c)),
            CallError::Unimplemented(s)
            | CallError::Denied(s)
            | CallError::Unavailable(s)
            | CallError::DeadlineExceeded(s)
            | CallError::Cancelled(s)
            | CallError::Overloaded(s)
            | CallError::BadIndex(s)
            | CallError::MessageTooBig(_, s)
            | CallError::Internal(s) => s,
        };
        Err(Error { kind, source })
    }

    fn cause(&self) -> Option<&Source> {
        match self {
            CallError::Api(_) | CallError::Common(_) => None,
            CallError::Unimplemented(s)
            | CallError::Denied(s)
            | CallError::Unavailable(s)
            | CallError::DeadlineExceeded(s)
            | CallError::Cancelled(s)
            | CallError::Overloaded(s)
            | CallError::BadIndex(s)
            | CallError::MessageTooBig(_, s)
            | CallError::Internal(s) => s.as_ref(),
        }
    }

    /// The API's error through `f`, the others as they are.
    pub fn map_api<F>(self, f: impl FnOnce(E) -> F) -> CallError<F> {
        match self.into_api() {
            Ok(e) => CallError::Api(f(e)),
            Err(e) => e.into(),
        }
    }
}

/// An [Error] made by [Error::common] (or converted from a client error carrying a common error) is
/// [CallError::Common] again.
impl<E> From<Error> for CallError<E> {
    fn from(e: Error) -> Self {
        if let Some(c) = e.common_call() {
            return CallError::Common(c.clone());
        }
        let s = e.source;
        match e.kind {
            ErrorKind::Unimplemented => CallError::Unimplemented(s),
            ErrorKind::Denied => CallError::Denied(s),
            ErrorKind::Unavailable => CallError::Unavailable(s),
            ErrorKind::DeadlineExceeded => CallError::DeadlineExceeded(s),
            ErrorKind::Cancelled => CallError::Cancelled(s),
            ErrorKind::Overloaded => CallError::Overloaded(s),
            ErrorKind::BadIndex => CallError::BadIndex(s),
            ErrorKind::MessageTooBig(m) => CallError::MessageTooBig(m, s),
            ErrorKind::Common | ErrorKind::Internal => CallError::Internal(s),
        }
    }
}

impl<E> From<ErrorKind> for CallError<E> {
    fn from(kind: ErrorKind) -> Self {
        Error::from_kind(kind).into()
    }
}

impl<E: Debug> Debug for CallError<E> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        if let CallError::Common(c) = self {
            return f.debug_tuple("Common").field(c).finish();
        }
        match (self.kind(), self.cause()) {
            (None, _) => f.debug_tuple("Api").field(self.api().unwrap()).finish(),
            (Some(kind), Some(cause)) => write!(f, "{kind:?}({cause:?})"),
            (Some(kind), None) => write!(f, "{kind:?}"),
        }
    }
}

impl<E: Display> Display for CallError<E> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match (self, self.cause()) {
            (CallError::Api(e), _) => Display::fmt(e, f),
            (CallError::Common(c), _) => Display::fmt(c, f),
            (_, Some(cause)) => Display::fmt(cause, f),
            (_, None) => Display::fmt(&self.kind().unwrap(), f),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for CallError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CallError::Api(e) => e.source(),
            CallError::Common(_) => None,
            _ => self.cause()?.source(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_is_the_cause_or_the_kind() {
        assert_eq!(Error::from_kind(ErrorKind::Denied).to_string(), "denied");
        assert_eq!(Error::denied("uid 1001").to_string(), "uid 1001");
        let e: CallError<std::fmt::Error> = Error::internal("broken reply").into();
        assert_eq!(e.to_string(), "broken reply");
        assert!(matches!(e, CallError::Internal(Some(_))));
        assert_eq!(e.kind(), Some(ErrorKind::Internal));
        assert!(CallError::<u8>::from(ErrorKind::Unimplemented).is_unimplemented());
        assert_eq!(CallError::<u8>::Denied(None).to_string(), "denied");
        assert_eq!(CallError::<u8>::Api(3).into_api().unwrap(), 3);
        let back = CallError::<u8>::Cancelled(None).into_api().unwrap_err();
        assert_eq!(back.kind(), ErrorKind::Cancelled);
    }

    #[test]
    fn cause_is_kept() {
        #[derive(Debug)]
        struct Inner;
        impl Display for Inner {
            fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
                f.write_str("inner")
            }
        }
        impl std::error::Error for Inner {}

        let e = Error::unavailable(Inner);
        assert!(e.cause().unwrap().downcast_ref::<Inner>().is_some());
        assert!(e.into_cause().unwrap().downcast::<Inner>().is_ok());
    }

    #[test]
    fn message_too_big_carries_its_numbers() {
        let m = MessageTooBig::new(
            MessageKind::Reply,
            Some(Bytes::new(70_000)),
            Bytes::new(65_536),
        );
        let e = Error::message_too_big(m);
        assert_eq!(e.kind(), ErrorKind::MessageTooBig(m));
        assert_eq!(e.too_big(), Some(m));
        assert_eq!(
            e.to_string(),
            "reply of 70000 B over the link's message limit of 65536 B"
        );
        let c: CallError<u8> = e.into();
        assert!(matches!(c, CallError::MessageTooBig(got, None) if got == m));
        assert_eq!(c.into_api().unwrap_err().too_big(), Some(m));
        let request = MessageTooBig::new(MessageKind::Request, None, Bytes::new(512));
        assert_eq!(
            request.to_string(),
            "request over the link's message limit of 512 B"
        );
    }

    #[test]
    fn common_errors_fold_into_kinds() {
        let busy: CallError<u8> = CallError::Common(CommonErrorOwned::Busy.into());
        assert_eq!(busy.kind(), Some(ErrorKind::Overloaded));
        assert!(CallError::<u8>::Common(CommonErrorOwned::Unsupported.into()).is_unimplemented());
        let in_use = CommonErrorOwned::InUse {
            by: ww_api::ww_error::DetailOwned::text("USART2"),
        };
        let e: CallError<u8> = CallError::Common(in_use.clone().into());
        assert_eq!(e.kind(), Some(ErrorKind::Common));
        assert_eq!(e.to_string(), "In use by USART2");
        assert_eq!(format!("{e:?}"), format!("Common({in_use:?})"));
        // through the light error and back
        let light = e.into_api().unwrap_err();
        assert_eq!(light.kind(), ErrorKind::Common);
        assert_eq!(light.common_error(), Some(&in_use));
        assert_eq!(light.to_string(), "In use by USART2");
        let back: CallError<u8> = light.into();
        assert_eq!(back.common(), Some(&in_use));
        assert_eq!(
            Error::common(CommonErrorOwned::Timeout).kind(),
            ErrorKind::DeadlineExceeded
        );
    }

    #[test]
    fn question_mark_into_call_error() {
        fn inner() -> Result<(), Error> {
            Err(ErrorKind::Overloaded.into())
        }
        fn outer() -> Result<(), CallError<u8>> {
            inner()?;
            Ok(())
        }
        assert_eq!(outer().unwrap_err().kind(), Some(ErrorKind::Overloaded));
    }
}
