//! An API reached by paths with the bytes of arguments and values, as the wire carries them (CLT-87): what a mount
//! slot's backend serves in process ([crate::slot]), whatever it is (a client of a device, a local implementation).
//!
//! A path is the resource indices from the API's root, an array's element index right after the array's id, as
//! [Place::Absolute](crate::authorize::Place::Absolute) has them. The bytes are shrink_wrap's: a method's arguments
//! as the struct of its arguments, its answer as its return type (a `Result` included), a property's value as its
//! type.

use std::boxed::Box;
use std::format;
use std::sync::Arc;
use std::vec::Vec;

use shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned};

use ww_self::ApiBundleOwned;

use crate::CallContext;
use crate::authorize::{Access, PayloadKind};
use crate::call::{BoxFuture, CallError, Error, ErrorKind, ItemStream};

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
    /// [ErrorKind::Internal] when the answer is a stream.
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
    /// [ErrorKind::Internal] when the answer is a value.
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

// The pieces of a dispatch by path the generated `<Root>ByPath` of a local trait is made of (CLT-90).

/// The path's rest after an item that takes no more ids: an error naming `path` when ids follow.
///
/// # Errors
///
/// [ErrorKind::Unimplemented] when `rest` isn't empty: no item has the path.
pub fn ends(path: &[u32], rest: &[u32]) -> Result<(), Error> {
    if rest.is_empty() {
        Ok(())
    } else {
        Err(no_item(path))
    }
}

/// The error of a path that names no item.
pub fn no_item(path: &[u32]) -> Error {
    Error::unimplemented(format!("no item at the path {path:?}"))
}

/// The error of an item that doesn't take `op`: a read of a method, a call of a property.
pub fn not_done(op: &PathOp, path: &[u32]) -> Error {
    let what = match op {
        PathOp::Call(_) => "called",
        PathOp::Read => "read",
        PathOp::Write(_) => "written",
        PathOp::Open(_) => "opened",
    };
    Error::unimplemented(format!("the item at the path {path:?} isn't {what}"))
}

/// The element's index that follows an array's id in `rest`, and the ids after it.
///
/// # Errors
///
/// [ErrorKind::BadIndex] when the path ends at the array.
pub fn split_index<'p>(path: &[u32], rest: &'p [u32]) -> Result<(u32, &'p [u32]), Error> {
    match rest.split_first() {
        Some((&index, rest)) => Ok((index, rest)),
        None => Err(Error::new(
            ErrorKind::BadIndex,
            format!("the path {path:?} ends before the element's index"),
        )),
    }
}

/// An array's own index type from the path's `u32`.
///
/// # Errors
///
/// [ErrorKind::BadIndex] when `index` doesn't convert.
pub fn own_index<I: TryFrom<u32>>(index: u32) -> Result<I, Error> {
    I::try_from(index).map_err(|_| Error::from_kind(ErrorKind::BadIndex))
}

/// A value from its bytes: arguments, a written value.
///
/// # Errors
///
/// [ErrorKind::Internal] when the bytes aren't a `T`.
pub fn decode<T: DeserializeShrinkWrapOwned>(bytes: &[u8]) -> Result<T, Error> {
    T::from_ww_bytes_owned(bytes)
        .map_err(|e| Error::internal(format!("the bytes don't decode: {e:?}")))
}

/// The bytes of a value: a return value, a read value, a stream's item.
///
/// # Errors
///
/// [ErrorKind::Internal] when it doesn't encode.
pub fn encode<T: SerializeShrinkWrapOwned + ?Sized>(value: &T) -> Result<Vec<u8>, Error> {
    value
        .to_ww_bytes_owned()
        .map_err(|e| Error::internal(format!("the value doesn't encode: {e:?}")))
}

/// The `Result<T, E>` a method declared `-> Result<T, E>` puts on the wire, from its call through a local trait:
/// the API's error is a value, any other error stays one.
///
/// # Errors
///
/// The call's error other than the API's.
pub fn api_result<T, E>(result: Result<T, CallError<E>>) -> Result<Result<T, E>, Error> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(e) => e.into_api().map(Err),
    }
}

/// The items of `items` as their bytes, each first turned by `f` into what the wire carries.
pub fn encode_items<T, U>(items: ItemStream<T>, f: fn(T) -> U) -> ItemStream<Vec<u8>>
where
    T: Send + 'static,
    U: SerializeShrinkWrapOwned + 'static,
{
    Box::pin(EncodeItems { items, f })
}

struct EncodeItems<T, U> {
    items: ItemStream<T>,
    f: fn(T) -> U,
}

impl<T, U: SerializeShrinkWrapOwned> futures_core::Stream for EncodeItems<T, U> {
    type Item = Result<Vec<u8>, Error>;

    fn poll_next(
        mut self: core::pin::Pin<&mut Self>,
        cx: &mut core::task::Context<'_>,
    ) -> core::task::Poll<Option<Self::Item>> {
        let f = self.f;
        self.items
            .as_mut()
            .poll_next(cx)
            .map(|item| item.map(|item| item.and_then(|item| encode(&f(item)))))
    }
}
