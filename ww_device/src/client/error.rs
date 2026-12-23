//! Why a call failed.

use core::convert::Infallible;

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
    /// The answer isn't what this API says, or an argument is out of its range.
    Malformed,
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
pub(super) enum Failure {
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
            Failure::Malformed => Self::Malformed,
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
