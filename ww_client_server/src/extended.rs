//! Request kinds past the 16 a [RequestKind] has numbers for: [RequestKind::Extended] carries one.

use wire_weaver::prelude::derive_shrink_wrap;
#[cfg(feature = "std")]
use wire_weaver::shrink_wrap;

use crate::RequestKind;
use crate::hold::HoldOp;
#[cfg(feature = "std")]
use crate::hold::HoldOpOwned;

/// The wire discriminant of [RequestKind::Extended].
pub(crate) const EXTENDED_DISCRIMINANT: u32 = 15;

/// A request kind that has no number in [RequestKind], whose 16 are all taken. Every new kind goes in here.
///
/// A device answers one it doesn't know with [ErrorKind::OperationNotSupported](crate::ErrorKind), as it does an
/// unknown [RequestKind].
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), ww_repr = unib32)]
pub enum ExtendedKind<'i> {
    /// Take, feed or end a hold on the trait level at the path, or ask what the level does without its host
    /// (SRV-118), see [hold](crate::hold). Answered with [EventKind::Value](crate::EventKind::Value) holding the type
    /// `op` names. A firmware that serves no holds answers
    /// [ErrorKind::OperationNotSupported](crate::ErrorKind::OperationNotSupported).
    Hold { op: HoldOp<'i> } = 0,
}

impl<'i> RequestKind<'i> {
    /// What a request about a hold asks, `None` for any other request and for one that can't be read.
    pub fn hold(&self) -> Option<HoldOp<'i>> {
        let RequestKind::Extended { op } = self else {
            return None;
        };
        match op.read() {
            Ok(ExtendedKind::Hold { op }) => Some(op),
            Ok(ExtendedKind::Unknown(_)) | Err(_) => None,
        }
    }
}

#[cfg(feature = "std")]
mod owned {
    use super::{ExtendedKind, ExtendedKindOwned, shrink_wrap};
    use crate::RequestKindOwned;
    use crate::hold::HoldOpOwned;
    use std::boxed::Box;

    impl ExtendedKind<'_> {
        /// Its owned form.
        ///
        /// # Errors
        ///
        /// When a part that is decoded on reading doesn't decode.
        pub fn make_owned(&self) -> Result<ExtendedKindOwned, shrink_wrap::Error> {
            Ok(match self {
                ExtendedKind::Hold { op } => ExtendedKindOwned::Hold {
                    op: op.make_owned()?,
                },
                ExtendedKind::Unknown(d) => ExtendedKindOwned::Unknown(*d),
            })
        }
    }

    impl RequestKindOwned {
        /// A request about a hold.
        pub fn from_hold(op: HoldOpOwned) -> Self {
            RequestKindOwned::Extended {
                op: Box::new(ExtendedKindOwned::Hold { op }),
            }
        }

        /// What a request about a hold asks, `None` for any other request.
        pub fn hold(&self) -> Option<&HoldOpOwned> {
            match self {
                RequestKindOwned::Extended { op } => match &**op {
                    ExtendedKindOwned::Hold { op } => Some(op),
                    ExtendedKindOwned::Unknown(_) => None,
                },
                _ => None,
            }
        }
    }
}
