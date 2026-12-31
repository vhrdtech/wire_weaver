//! Why a call failed.

use core::convert::Infallible;

use wire_weaver::ww_api::ww_error::Detail;
use wire_weaver::{CommonError, DisconnectReason, shrink_wrap};
use ww_client_server::ErrorKindDiscriminants;
use ww_client_server::ww_si::Bytes;
use ww_link::WireVersion;
use ww_link::hello::Mismatch;

use crate::fmt::warn;

/// Why a call failed.
///
/// `E` is the own error of the method or property, `D` the detail type of the device's common errors; both are
/// [Infallible] where there is none, so that the variant can't happen.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum CallError<'i, E, D = Infallible> {
    /// The call ran and returned its own error.
    Api(E),
    /// The call was refused with an error every API shares: busy, not ready, an argument out of range.
    Common(CommonError<'i, D>),
    /// The device's generated code refused the request, before a handler saw it.
    Refused(Refusal),
    /// No answer in time. The request or its answer was lost, or the device is slow: the call may have run.
    Timeout,
    /// The link ended while the call waited, or since the one before. The call may have run.
    Disconnected(DisconnectCause),
    /// There is no link: connect again.
    NotConnected,
    /// The device runs another API, or another wire line of this one.
    Incompatible {
        /// The wire version this client was generated from.
        ours: WireVersion,
        /// The device's, `None` when it didn't get to say it.
        theirs: Option<WireVersion>,
    },
    /// A foundation layer of the device is of another generation.
    Generation(Mismatch),
    /// The device is older than the item: nothing was sent.
    NotInRevision {
        /// The wire version that brought the item.
        since: WireVersion,
    },
    /// Every place for a request, or every number, is taken: nothing was sent.
    NoFreeSlot,
    /// The request doesn't fit this client's buffer or the device's: nothing was sent.
    TooLong {
        /// Its length, `None` when it didn't even fit the client's buffer.
        len: Option<Bytes<u32>>,
        /// The longest message that fits.
        max: Bytes<u32>,
    },
    /// The answer isn't what this API says, or is longer than a slot whose `slot_len` was given by hand; or an argument
    /// is out of its range.
    Malformed,
}

impl<E, D> CallError<'_, E, D> {
    /// The same error without what it borrows from the answer: the text of a common error. Its typed detail stays.
    pub(crate) fn into_static(self) -> CallError<'static, E, D> {
        match self {
            Self::Common(error) => CallError::Common(without_text(error)),
            Self::Api(error) => CallError::Api(error),
            Self::Refused(refusal) => CallError::Refused(refusal),
            Self::Timeout => CallError::Timeout,
            Self::Disconnected(cause) => CallError::Disconnected(cause),
            Self::NotConnected => CallError::NotConnected,
            Self::Incompatible { ours, theirs } => CallError::Incompatible { ours, theirs },
            Self::Generation(mismatch) => CallError::Generation(mismatch),
            Self::NotInRevision { since } => CallError::NotInRevision { since },
            Self::NoFreeSlot => CallError::NoFreeSlot,
            Self::TooLong { len, max } => CallError::TooLong { len, max },
            Self::Malformed => CallError::Malformed,
        }
    }
}

/// A common error with every text left empty.
pub(super) fn without_text<D>(error: CommonError<'_, D>) -> CommonError<'static, D> {
    let bare = |detail| match detail {
        Detail::Typed(detail) => Detail::Typed(detail),
        _ => Detail::text(""),
    };
    match error {
        CommonError::Unsupported => CommonError::Unsupported,
        CommonError::InvalidArgument { arg, reason } => CommonError::InvalidArgument {
            arg,
            reason: bare(reason),
        },
        CommonError::InUse { by } => CommonError::InUse { by: bare(by) },
        CommonError::Busy => CommonError::Busy,
        CommonError::WrongState { reason } => CommonError::WrongState {
            reason: bare(reason),
        },
        CommonError::NoPower { rail } => CommonError::NoPower { rail: bare(rail) },
        CommonError::Refused { reason } => CommonError::Refused {
            reason: bare(reason),
        },
        CommonError::Timeout => CommonError::Timeout,
        CommonError::Fault { code } => CommonError::Fault { code },
        CommonError::Unknown(discriminant) => CommonError::Unknown(discriminant),
    }
}

/// Why the link ended.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DisconnectCause {
    /// The device ended it.
    Device(DisconnectReason),
    /// The device sent nothing for the peer timeout.
    Silent,
    /// The line's driver failed.
    Line,
    /// This side ended it: the loop was stopped, or the device sent something that can't be read.
    Client,
}

/// A request refused by the device's generated code.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Refusal {
    /// What was wrong, the discriminant of an [ErrorKind](ww_client_server::ErrorKind). A number, for a newer device
    /// has kinds this build doesn't know.
    pub kind: u8,
    /// Which site of the generated code raised it.
    pub err_seq: u32,
}

impl Refusal {
    /// Whether it is this kind.
    pub fn is(&self, kind: ErrorKindDiscriminants) -> bool {
        self.kind == kind.discriminant()
    }
}

/// Every [CallError] that is not an answer: one type for the loop, whatever the call returns.
#[derive(Copy, Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub(crate) enum Failure {
    Timeout,
    Disconnected(DisconnectCause),
    NotConnected,
    Incompatible {
        ours: WireVersion,
        theirs: Option<WireVersion>,
    },
    Generation(Mismatch),
    NotInRevision {
        since: WireVersion,
    },
    NoFreeSlot,
    TooLong {
        len: Option<Bytes<u32>>,
        max: Bytes<u32>,
    },
    Malformed,
    /// The answer is longer than the slot: [CallError::Malformed] to a call.
    AnswerTooLong,
}

impl<E, D> From<Failure> for CallError<'_, E, D> {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Timeout => Self::Timeout,
            Failure::Disconnected(cause) => Self::Disconnected(cause),
            Failure::NotConnected => Self::NotConnected,
            Failure::Incompatible { ours, theirs } => Self::Incompatible { ours, theirs },
            Failure::Generation(mismatch) => Self::Generation(mismatch),
            Failure::NotInRevision { since } => Self::NotInRevision { since },
            Failure::NoFreeSlot => Self::NoFreeSlot,
            Failure::TooLong { len, max } => Self::TooLong { len, max },
            Failure::Malformed | Failure::AnswerTooLong => Self::Malformed,
        }
    }
}

/// An answer that can't be decoded.
impl<E, D> From<shrink_wrap::Error> for CallError<'_, E, D> {
    fn from(e: shrink_wrap::Error) -> Self {
        warn!("malformed answer: {:?}", e);
        Self::Malformed
    }
}
