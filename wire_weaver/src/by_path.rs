//! An API reached by paths with the bytes of arguments and values, as the wire carries them (CLT-87): what a mount
//! slot's backend serves in process ([crate::slot]), whatever it is (a client of a device, a local implementation).
//!
//! A path is the resource indices from the API's root, an array's element index right after the array's id, as
//! [Place::Absolute](crate::authorize::Place::Absolute) has them. The bytes are shrink_wrap's: a method's arguments
//! as the struct of its arguments, its answer as its return type (a `Result` included), a property's value as its
//! type.

use std::sync::Arc;
use std::vec::Vec;

use ww_self::ApiBundleOwned;

use crate::CallContext;
use crate::authorize::{Access, PayloadKind};
use crate::call::{BoxFuture, Error, ItemStream};

/// What a request by path does, with its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathOp {
    /// Calls the method at the path with the bytes of its arguments.
    Call(Vec<u8>),
    /// Reads the property at the path, or an array's valid indices at the array's path.
    Read,
    /// Writes the bytes of a value to the property at the path.
    Write(Vec<u8>),
    /// Opens the plain stream at the path, with the bytes of its stream function's arguments (none for a bare
    /// `stream!`).
    Open(Vec<u8>),
}

impl PathOp {
    /// The bytes it carries and what they are, as an authorization hook sees them: none for a read.
    pub fn payload(&self) -> Option<(PayloadKind, &[u8])> {
        match self {
            PathOp::Call(args) | PathOp::Open(args) => Some((PayloadKind::Args, args)),
            PathOp::Write(value) => Some((PayloadKind::Value, value)),
            PathOp::Read => None,
        }
    }

    /// What it does as an authorization hook sees it.
    pub fn access(&self) -> Access {
        match self {
            PathOp::Call(_) => Access::Call,
            PathOp::Read => Access::Read,
            PathOp::Write(_) => Access::Write,
            PathOp::Open(_) => Access::Stream,
        }
    }
}

/// The answer to a [PathOp].
pub enum PathAnswer {
    /// A call's return value or a read's value; empty for a write and for a method that returns nothing. Also the
    /// result of a stream function that didn't open its stream (an `Err`).
    Bytes(Vec<u8>),
    /// An opened stream.
    Stream {
        /// The bytes of its stream function's result, empty for a function without one and for a `stream!`.
        opened: Vec<u8>,
        /// Its items, each as its bytes.
        items: ItemStream<Vec<u8>>,
    },
}

impl core::fmt::Debug for PathAnswer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PathAnswer::Bytes(bytes) => f.debug_tuple("Bytes").field(bytes).finish(),
            PathAnswer::Stream { opened, .. } => f
                .debug_struct("Stream")
                .field("opened", opened)
                .finish_non_exhaustive(),
        }
    }
}

impl PathAnswer {
    /// The bytes of a value; an error for a stream.
    ///
    /// # Errors
    ///
    /// [ErrorKind::Internal](crate::call::ErrorKind::Internal) when the answer is a stream.
    pub fn into_bytes(self) -> Result<Vec<u8>, Error> {
        match self {
            PathAnswer::Bytes(bytes) => Ok(bytes),
            PathAnswer::Stream { .. } => Err(Error::internal(
                "a stream answered where a value was expected",
            )),
        }
    }

    /// The items of an opened stream; an error for a value.
    ///
    /// # Errors
    ///
    /// [ErrorKind::Internal](crate::call::ErrorKind::Internal) when the answer is a value.
    pub fn into_stream(self) -> Result<ItemStream<Vec<u8>>, Error> {
        match self {
            PathAnswer::Stream { items, .. } => Ok(items),
            PathAnswer::Bytes(_) => Err(Error::internal(
                "a value answered where a stream was expected",
            )),
        }
    }
}

/// An API that takes requests by path ([PathOp]) and describes itself with its model.
pub trait ByPath: Send + Sync {
    /// The API's model, with the effects its items declare; `None` when it isn't known (a device with
    /// introspection off, nothing mounted).
    fn api(&self) -> Option<Arc<ApiBundleOwned>>;

    /// Does `op` at `path` for `cx`.
    fn request<'a>(
        &'a self,
        cx: &'a CallContext,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>>;
}

impl<B: ByPath + ?Sized> ByPath for Arc<B> {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        (**self).api()
    }

    fn request<'a>(
        &'a self,
        cx: &'a CallContext,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        (**self).request(cx, path, op)
    }
}
