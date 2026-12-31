//! What an answer says, for every front end. [returned] knows no type of the API, so a client links it once;
//! [decode] is there once for each set of types, not once for each method.

use wire_weaver::CommonError;
use wire_weaver::shrink_wrap::{BufReader, BufWriter, DeserializeShrinkWrap, SerializeShrinkWrap};
use ww_client_server::ErrorKindDiscriminants;
use ww_client_server::util::{ErrorBytes, Reply, read_reply};

use super::error::{Failure, without_text};
use super::{CallError, Refusal};
use crate::fmt::warn;

/// An answer, its values not decoded yet.
#[derive(Debug)]
pub(crate) enum Returned<'i> {
    /// The value, or a whole `Result` where the method returns one.
    Value(&'i [u8]),
    /// The API's own error of a write.
    Own(&'i [u8]),
    /// A common error.
    Common(BufReader<'i>),
    /// An error of the protocol.
    Refused(Refusal),
}

/// Reads an answer up to its value.
pub(super) fn returned(event: &[u8]) -> Result<Returned<'_>, Failure> {
    match read_reply(event) {
        Ok((_, Reply::Ran(value))) => Ok(Returned::Value(value)),
        Ok((_, Reply::Failed(error))) => failed(&error),
        Ok((_, Reply::Other)) => Err(Failure::Malformed),
        Err(e) => {
            warn!("malformed answer: {:?}", e);
            Err(Failure::Malformed)
        }
    }
}

/// What a failed request's error is.
pub(crate) fn failed<'i>(error: &ErrorBytes<'i>) -> Result<Returned<'i>, Failure> {
    let read = || {
        let mut rd = BufReader::new(error.kind);
        let kind = rd.read_u8()?;
        Ok(
            if kind == ErrorKindDiscriminants::UserBytes.discriminant() {
                Returned::Own(rd.read_bytes()?)
            } else if kind == ErrorKindDiscriminants::Common.discriminant() {
                Returned::Common(rd)
            } else {
                Returned::Refused(Refusal {
                    kind,
                    err_seq: error.err_seq,
                })
            },
        )
    };
    match read() {
        Ok(returned) => Ok(returned),
        Err::<_, wire_weaver::shrink_wrap::Error>(e) => {
            warn!("malformed answer: {:?}", e);
            Err(Failure::Malformed)
        }
    }
}

/// What is kept of an answer longer than the slot it goes to: a common error without its text, as [Returned::Common]
/// reads it. Gives its length in `buf`, `None` for any other answer.
///
/// A typed detail is counted in a slot's length, so an error that doesn't fit has a text.
#[inline(never)]
pub(super) fn cut(event: &[u8], buf: &mut [u8]) -> Option<usize> {
    let Ok(Returned::Common(mut rd)) = returned(event) else {
        return None;
    };
    let error: CommonError<'_> = rd.read().ok()?;
    let mut wr = BufWriter::new(buf);
    wr.write(&without_text(error)).ok()?;
    Some(wr.finish_and_take().ok()?.len())
}

/// Decodes the values of an answer. `is_result`: the value is a whole `Result`.
pub(crate) fn decode<'i, T, E, D>(
    returned: Returned<'i>,
    is_result: bool,
) -> Result<T, CallError<'i, E, D>>
where
    T: DeserializeShrinkWrap<'i>,
    E: DeserializeShrinkWrap<'i>,
    D: SerializeShrinkWrap + DeserializeShrinkWrap<'i>,
{
    match returned {
        Returned::Value(value) if is_result => {
            Result::<T, E>::from_ww_bytes(value)?.map_err(CallError::Api)
        }
        Returned::Value(value) => Ok(T::from_ww_bytes(value)?),
        Returned::Own(error) => Err(CallError::Api(E::from_ww_bytes(error)?)),
        Returned::Common(mut rd) => Err(CallError::Common(rd.read()?)),
        Returned::Refused(refusal) => Err(CallError::Refused(refusal)),
    }
}
