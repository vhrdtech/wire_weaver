//! What a generated client knows about each request it makes, without IO, allocation or `std`: the item, the types of
//! its arguments and answer, and the longest messages (CLT-117).
//!
//! `ww_codegen!(.., client = ..)` makes a `request` module per trait, in it a module per item with a type for each
//! request of the item, `request::<item>::Call`, which implements [RequestInfo], and `path(..)`, the path the request
//! goes to. The host's client builds its requests from it; `client = "requests"` generates it alone, for a firmware
//! that writes requests with [write_request](crate::builder::write_request) and reads answers with
//! [read_reply](crate::util::read_reply).

use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, MaxSize, SerializeShrinkWrap};

use crate::max_len::{self, RequestPath};

/// The form of a request, what its [RequestKind](crate::RequestKind) is made from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestForm {
    /// A method call.
    Call,
    /// A read of a property or of a stream's state.
    Read,
    /// A read of an array's indices, answered with [ValidIndices](wire_weaver::ValidIndices). Its longest answer is
    /// that of a range: a device whose array has gaps answers with a list, which has no longest length.
    ReadIndices,
    /// A property write: answered with `Written`.
    Write,
    /// A commit of staged properties: answered with `Written`.
    Commit,
    /// A stream open with the arguments of its stream function.
    StreamOpen,
    /// A stream open from a cursor, without arguments.
    StreamResume,
    /// Observing a level, the number of its observable properties.
    Observe {
        /// How many properties of the level can be observed.
        props: usize,
    },
    /// A [HoldOp](crate::hold::HoldOp) to a trait level (SRV-118), written by
    /// [write_hold](crate::hold::write_hold) and answered with the type its operation names.
    Hold,
}

/// A request of a generated client: its item, types and longest messages.
///
/// The types are the borrowed ones, also in a client that hands out owned values: both are the same bytes.
///
/// The lengths are `None` when a type of the request has no bound (see `shrink_wrap::MaxLen`), or when the path is
/// known only at run time. They hold for a device with this API: a newer one can answer with fields added since.
pub trait RequestInfo {
    /// `Trait::item`, as errors name it.
    const RESOURCE: &'static str;
    /// The form of the request.
    const FORM: RequestForm;
    /// The path of the request, as far as its length depends on it.
    const PATH: RequestPath<'static>;

    /// What the request carries: a call's or stream open's arguments struct, a write's value, `()` for nothing.
    type Args<'i>: SerializeShrinkWrap;
    /// What the answer carries: the `T` of a `Result<T, E>`, `()` for nothing.
    type Output<'i>: SerializeShrinkWrap + DeserializeShrinkWrap<'i>;
    /// The API's own error of the item, `Infallible` without one.
    type Error<'i>: SerializeShrinkWrap + DeserializeShrinkWrap<'i>;
    /// The detail type of the device's common errors, `Infallible` without one.
    type Detail: SerializeShrinkWrap;

    /// Whether the answer's value is a whole `Result<Output, Error>`. A write's error arrives apart, as
    /// [ErrorKind::UserBytes](crate::ErrorKind::UserBytes).
    const VALUE_IS_RESULT: bool = false;

    /// `MAX_SIZE` of the answer's value.
    const VALUE_MAX_SIZE: Option<MaxSize> = {
        let value = if Self::VALUE_IS_RESULT {
            <Result<Self::Output<'static>, Self::Error<'static>> as SerializeShrinkWrap>::MAX_SIZE
        } else {
            <Self::Output<'static> as SerializeShrinkWrap>::MAX_SIZE
        };
        match Self::FORM {
            RequestForm::StreamOpen | RequestForm::StreamResume => max_len::stream_opened(value),
            RequestForm::Observe { props } => max_len::observe_granted(props),
            RequestForm::ReadIndices => Some(max_len::VALID_INDICES_RANGE),
            RequestForm::Call
            | RequestForm::Read
            | RequestForm::Write
            | RequestForm::Commit
            | RequestForm::Hold => value,
        }
    };

    /// `MAX_SIZE` of the item's own error where it is sent apart from the value.
    const ERROR_MAX_SIZE: Option<MaxSize> = if Self::VALUE_IS_RESULT {
        Some(MaxSize::ZERO)
    } else {
        <Self::Error<'static> as SerializeShrinkWrap>::MAX_SIZE
    };

    /// Longest request in bytes.
    const REQUEST_MAX_LEN: Option<usize> = {
        let args = <Self::Args<'static> as SerializeShrinkWrap>::MAX_SIZE;
        match Self::FORM {
            RequestForm::Call
            | RequestForm::Read
            | RequestForm::ReadIndices
            | RequestForm::Write
            | RequestForm::Commit => max_len::data_request(Self::PATH, args),
            RequestForm::StreamOpen => max_len::stream_open_request(Self::PATH, args),
            RequestForm::StreamResume => max_len::stream_resume_request(Self::PATH),
            RequestForm::Observe { props } => max_len::observe_request(Self::PATH, props),
            // a name and a list of values: no longest length
            RequestForm::Hold => None,
        }
    };

    /// Longest answer in bytes as it arrives, a common error with its text included.
    const ANSWER_MAX_LEN: Option<usize> = max_len::answer(
        Self::VALUE_MAX_SIZE,
        Self::ERROR_MAX_SIZE,
        max_len::common_error::<Self::Detail>(),
    );

    /// Longest answer in bytes with a common error's text left out: its typed part is what a client keeps. The
    /// item's own error counts whole.
    const ANSWER_SLOT_LEN: Option<usize> = max_len::answer(
        Self::VALUE_MAX_SIZE,
        Self::ERROR_MAX_SIZE,
        max_len::common_error_typed::<Self::Detail>(),
    );
}

/// The requests of a hold on a trait level (SRV-118), one type for each answer. Their path is known at run time.
#[cfg(feature = "lifecycle")]
pub mod hold {
    use core::convert::Infallible;

    use super::{RequestForm, RequestInfo, RequestPath};
    use crate::hold::{HoldDescription, HoldGranted, HoldOp, HoldState, ValuesKept};

    macro_rules! hold_request {
        ($(#[doc = $doc:literal])* $name:ident, $resource:literal, $i:lifetime, $output:ty) => {
            $(#[doc = $doc])*
            #[derive(Debug, Clone, Copy)]
            pub enum $name {}

            impl RequestInfo for $name {
                const RESOURCE: &'static str = $resource;
                const FORM: RequestForm = RequestForm::Hold;
                const PATH: RequestPath<'static> = RequestPath::Unknown;

                type Args<$i> = HoldOp<$i>;
                type Output<$i> = $output;
                type Error<$i> = Infallible;
                type Detail = Infallible;
            }
        };
    }

    hold_request!(
        /// [HoldOp::Take].
        Take, "hold::take", 'i, HoldGranted
    );
    hold_request!(
        /// [HoldOp::Feed] and [HoldOp::End].
        State, "hold::state", 'i, HoldState<'i>
    );
    hold_request!(
        /// [HoldOp::Values].
        Values, "hold::values", 'i, ValuesKept<'i>
    );
    hold_request!(
        /// [HoldOp::Describe].
        Describe, "hold::describe", 'i, HoldDescription<'i>
    );
}

/// The longest messages of a set of requests, in bytes, `None` when one of them has no bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lengths {
    /// Longest request or answer on the wire: what a receive or reassembly buffer holds.
    pub message: Option<usize>,
    /// The same with a common error's text left out: what a slot for a request and its answer holds.
    pub slot: Option<usize>,
}

impl Lengths {
    /// No request at all.
    pub const NONE: Self = Self {
        message: Some(0),
        slot: Some(0),
    };

    /// The lengths of one request.
    pub const fn of<R: RequestInfo>() -> Self {
        Self {
            message: max_len::longest(R::REQUEST_MAX_LEN, R::ANSWER_MAX_LEN),
            slot: max_len::longest(R::REQUEST_MAX_LEN, R::ANSWER_SLOT_LEN),
        }
    }

    /// The lengths of all `sets` together.
    pub const fn all(sets: &[Self]) -> Self {
        let mut all = Self::NONE;
        let mut i = 0;
        while i < sets.len() {
            all = all.and(sets[i]);
            i += 1;
        }
        all
    }

    /// The lengths of both sets together.
    pub const fn and(self, other: Self) -> Self {
        Self {
            message: max_len::longest(self.message, other.message),
            slot: max_len::longest(self.slot, other.slot),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_with_an_unbounded_request_has_no_longest_length() {
        let bounded = Lengths {
            message: Some(80),
            slot: Some(20),
        };
        let unbounded = Lengths {
            message: None,
            slot: Some(30),
        };
        assert_eq!(
            Lengths::all(&[bounded, Lengths::NONE]),
            bounded,
            "nothing adds nothing"
        );
        assert_eq!(
            bounded.and(unbounded),
            Lengths {
                message: None,
                slot: Some(30)
            },
            "each length on its own"
        );
    }
}
