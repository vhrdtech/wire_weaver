//! An API reached by paths with the bytes of arguments and values, as the wire carries them (CLT-87): what a mount
//! slot's backend serves in process ([crate::slot]), whatever it is (a client of a device, a local implementation).
//!
//! A path is the resource indices from the API's root, an array's element index right after the array's id, as
//! [Place::Absolute](crate::authorize::Place::Absolute) has them. The bytes are shrink_wrap's: a method's arguments
//! as the struct of its arguments, its answer as its return type (a `Result` included), a property's value as its
//! type, a sink's item as its type (a byte slice's item as the bytes themselves).
//!
//! A path that goes into a mount slot has ids of two APIs. [PathOp::in_mount] names the one mounted there, so that the
//! slot refuses the request once it has another (SRV-129).

use std::boxed::Box;
use std::format;
use std::sync::Arc;
use std::vec::Vec;

use shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned};

use ww_api::mount::ApiTag;
use ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, Multiplicity, PropertyAccess,
    TypeOwned, ValueOwned,
};

use crate::CallContext;
use crate::authorize::{Access, PayloadKind};
use crate::call::{BoxFuture, CallError, Error, ErrorKind, ItemSource, ItemStream};
use crate::observe::{Observable, Observation, ObserveProperty};
use crate::slot::TaggedApi;
use crate::stream::{Cursor, Positioned, Timed};

/// What a request by path does, with its bytes.
pub enum PathOp {
    /// Calls the method at the path with the bytes of its arguments.
    Call(Vec<u8>),
    /// Reads the property at the path, or an array's valid indices at the array's path.
    Read,
    /// Writes the bytes of a value to the property at the path. A property with an error type ([write_error])
    /// answers its `Result<(), E>`, so `Ok` alone doesn't say that the value was written: read the answer with
    /// [PathAnswer::into_written] (CLT-114).
    Write(Vec<u8>),
    /// Opens the stream at the path, with the bytes of its stream function's arguments (none for a bare `stream!`):
    /// a plain one answers [PathAnswer::Stream], a counted or reliable one [PathAnswer::Positioned].
    Open(Vec<u8>),
    /// Continues the counted or reliable stream at the path from a cursor, with the arguments its session was opened
    /// with: answers [PathAnswer::Positioned] (CLT-88).
    Resume(Cursor),
    /// Writes items, each as its bytes, to the sink at the path: opens it, sends them in order and closes it once
    /// they end. Answers empty bytes when the sink closed.
    Sink(ItemSource<Vec<u8>>),
    /// Observes properties of the trait level at the path (the root: an empty path), which [observable] lists:
    /// answers [PathAnswer::Observed] (CLT-111).
    Observe(Vec<ObserveProperty>),
    /// Asks which API is mounted in the slot whose `api` is at the path: answers [PathAnswer::Api] (SRV-130). It needs
    /// no [PathOp::InMount] for that slot; with one the slot answers only for that API. A hook in front of a slot asks
    /// it of the slot's backend, to judge a request into a slot further in.
    Introspect,
    /// Does `op` in a mount slot the path goes into, which refuses it unless the API with the tag `api` is mounted
    /// there (SRV-129). [PathOp::in_mount] makes it. Who decides by what a request does looks at [PathOp::innermost].
    InMount {
        /// Tag of the API that the path below the slot was read from.
        api: ApiTag,
        /// What is done there: another layer for a slot further in.
        op: Box<PathOp>,
    },
}

impl core::fmt::Debug for PathOp {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PathOp::Call(args) => f.debug_tuple("Call").field(args).finish(),
            PathOp::Read => f.write_str("Read"),
            PathOp::Write(value) => f.debug_tuple("Write").field(value).finish(),
            PathOp::Open(args) => f.debug_tuple("Open").field(args).finish(),
            PathOp::Resume(cursor) => f.debug_tuple("Resume").field(cursor).finish(),
            PathOp::Sink(_) => f.debug_tuple("Sink").finish_non_exhaustive(),
            PathOp::Observe(properties) => f.debug_tuple("Observe").field(properties).finish(),
            PathOp::Introspect => f.write_str("Introspect"),
            PathOp::InMount { api, op } => f
                .debug_struct("InMount")
                .field("api", api)
                .field("op", op)
                .finish(),
        }
    }
}

impl PathOp {
    /// The same for a path into a mount slot, built for the API with this tag there: the one that
    /// [SlotView::api_with_tag](crate::slot::SlotView::api_with_tag) answers with the model, or [ApiTag::of_owned] of
    /// the hash that a slot's presence has. The slot answers [MountChanged](crate::slot::MountChanged) while another
    /// API is mounted, and nothing runs.
    ///
    /// A path through several slots takes one layer for each, the innermost slot's first:
    /// `op.in_mount(inner).in_mount(outer)`.
    #[must_use]
    pub fn in_mount(self, api: ApiTag) -> PathOp {
        PathOp::InMount {
            api,
            op: Box::new(self),
        }
    }

    /// What it does in the innermost mount slot it goes into: the operation inside every [PathOp::InMount], itself for
    /// any other. A write into a slot is found as a write only here.
    pub fn innermost(&self) -> &PathOp {
        let mut op = self;
        while let PathOp::InMount { op: inside, .. } = op {
            op = inside;
        }
        op
    }

    /// What it does in the innermost slot, and the layers around that, the outermost slot's first.
    pub(crate) fn without_mounts(self) -> (PathOp, Vec<ApiTag>) {
        let mut layers = Vec::new();
        let mut op = self;
        while let PathOp::InMount { api, op: inside } = op {
            layers.push(api);
            op = *inside;
        }
        (op, layers)
    }

    /// Puts the layers of [Self::without_mounts] around it again.
    pub(crate) fn with_mounts(self, layers: &[ApiTag]) -> PathOp {
        layers.iter().rev().fold(self, |op, api| op.in_mount(*api))
    }

    /// The bytes it carries and what they are, as an authorization hook sees them: empty arguments for a resume, none
    /// for a read or an observe, and none for a sink's open, whose items are asked one by one. In a mount slot those of
    /// what is done there.
    pub fn payload(&self) -> Option<(PayloadKind, &[u8])> {
        match self {
            PathOp::Call(args) | PathOp::Open(args) => Some((PayloadKind::Args, args)),
            PathOp::Resume(_) => Some((PayloadKind::Args, &[])),
            PathOp::Write(value) => Some((PayloadKind::Value, value)),
            PathOp::Read | PathOp::Sink(_) | PathOp::Observe(_) | PathOp::Introspect => None,
            PathOp::InMount { op, .. } => op.payload(),
        }
    }

    /// Whether it reads the property at the path, or an array's valid indices. A read in a mount slot is none of the
    /// API the path starts in, so it doesn't count.
    pub fn is_read(&self) -> bool {
        matches!(self, PathOp::Read)
    }

    /// What it does as an authorization hook sees it. An observe is also asked as the read of each of its properties.
    pub fn access(&self) -> Access {
        match self {
            PathOp::Call(_) => Access::Call,
            PathOp::Read => Access::Read,
            PathOp::Write(_) => Access::Write,
            // a sink's open, as a server asks it; each item is then asked as a write
            PathOp::Open(_) | PathOp::Resume(_) | PathOp::Sink(_) => Access::Stream,
            PathOp::Observe(_) => Access::Observe,
            PathOp::Introspect => Access::Introspect,
            PathOp::InMount { op, .. } => op.access(),
        }
    }
}

/// The answer to a [PathOp].
pub enum PathAnswer {
    /// A call's return value or a read's value; empty for a method that returns nothing. For a write the
    /// `Result<(), E>` of a property with an error type, empty for one without ([PathAnswer::into_written]). Also the
    /// result of a stream function that didn't open its stream (an `Err`).
    Bytes(Vec<u8>),
    /// An opened plain stream.
    Stream {
        /// The bytes of its stream function's result, empty for a function without one and for a `stream!`.
        opened: Vec<u8>,
        /// Its items, each as its bytes.
        items: ItemStream<Vec<u8>>,
    },
    /// An opened or resumed counted or reliable stream (CLT-88).
    Positioned {
        /// The bytes of its stream function's result, empty for a function without one, for a `stream!` and for a
        /// resume.
        opened: Vec<u8>,
        /// Its items, values as their bytes: first the [Session](crate::stream::Session), then values at their
        /// positions and gaps. A session and the position after the last value taken are the [Cursor] of a later
        /// [PathOp::Resume].
        items: ItemStream<Positioned<Vec<u8>>>,
    },
    /// Properties being observed (CLT-111).
    Observed(Observation),
    /// The API mounted in a slot (SRV-130).
    Api(TaggedApi),
}

impl core::fmt::Debug for PathAnswer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PathAnswer::Bytes(bytes) => f.debug_tuple("Bytes").field(bytes).finish(),
            PathAnswer::Stream { opened, .. } => f
                .debug_struct("Stream")
                .field("opened", opened)
                .finish_non_exhaustive(),
            PathAnswer::Positioned { opened, .. } => f
                .debug_struct("Positioned")
                .field("opened", opened)
                .finish_non_exhaustive(),
            PathAnswer::Observed(observation) => {
                f.debug_tuple("Observed").field(observation).finish()
            }
            PathAnswer::Api(api) => f.debug_tuple("Api").field(api).finish(),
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
            PathAnswer::Stream { .. } | PathAnswer::Positioned { .. } => Err(Error::internal(
                "a stream answered where a value was expected",
            )),
            PathAnswer::Observed(_) => Err(Error::internal(
                "an observation answered where a value was expected",
            )),
            PathAnswer::Api(_) => Err(Error::internal(
                "an API's model answered where a value was expected",
            )),
        }
    }

    /// What a write did, from its answer.
    ///
    /// # Errors
    ///
    /// [ErrorKind::Internal] when the answer is a stream.
    pub fn into_written(self) -> Result<Written, Error> {
        let bytes = self.into_bytes()?;
        // a `Result`'s first bit is set for `Ok`
        Ok(match bytes.first() {
            Some(first) if first & 0x80 == 0 => Written::Refused(bytes),
            _ => Written::Done,
        })
    }

    /// The items of an opened plain stream; an error for a value or a stream with positions.
    ///
    /// # Errors
    ///
    /// [ErrorKind::Internal] when the answer is anything else.
    pub fn into_stream(self) -> Result<ItemStream<Vec<u8>>, Error> {
        match self {
            PathAnswer::Stream { items, .. } => Ok(items),
            PathAnswer::Bytes(_) => Err(Error::internal(
                "a value answered where a stream was expected",
            )),
            PathAnswer::Positioned { .. } => Err(Error::internal(
                "a counted or reliable stream answered where a plain one was expected",
            )),
            PathAnswer::Observed(_) => Err(Error::internal(
                "an observation answered where a stream was expected",
            )),
            PathAnswer::Api(_) => Err(Error::internal(
                "an API's model answered where a stream was expected",
            )),
        }
    }

    /// The items of an opened or resumed counted or reliable stream; an error for a value or a plain stream.
    ///
    /// # Errors
    ///
    /// [ErrorKind::Internal] when the answer is anything else.
    pub fn into_positioned(self) -> Result<ItemStream<Positioned<Vec<u8>>>, Error> {
        match self {
            PathAnswer::Positioned { items, .. } => Ok(items),
            PathAnswer::Bytes(_) => Err(Error::internal(
                "a value answered where a stream was expected",
            )),
            PathAnswer::Stream { .. } => Err(Error::internal(
                "a plain stream answered where a counted or reliable one was expected",
            )),
            PathAnswer::Observed(_) => Err(Error::internal(
                "an observation answered where a stream was expected",
            )),
            PathAnswer::Api(_) => Err(Error::internal(
                "an API's model answered where a stream was expected",
            )),
        }
    }

    /// The properties being observed; an error for a value or a stream.
    ///
    /// # Errors
    ///
    /// [ErrorKind::Internal] when the answer is anything else.
    pub fn into_observation(self) -> Result<Observation, Error> {
        match self {
            PathAnswer::Observed(observation) => Ok(observation),
            PathAnswer::Bytes(_) => Err(Error::internal(
                "a value answered where an observation was expected",
            )),
            PathAnswer::Stream { .. } | PathAnswer::Positioned { .. } => Err(Error::internal(
                "a stream answered where an observation was expected",
            )),
            PathAnswer::Api(_) => Err(Error::internal(
                "an API's model answered where an observation was expected",
            )),
        }
    }

    /// The API mounted in a slot; an error for anything else.
    ///
    /// # Errors
    ///
    /// [ErrorKind::Internal] when the answer is anything else.
    pub fn into_api(self) -> Result<TaggedApi, Error> {
        match self {
            PathAnswer::Api(api) => Ok(api),
            PathAnswer::Bytes(_)
            | PathAnswer::Stream { .. }
            | PathAnswer::Positioned { .. }
            | PathAnswer::Observed(_) => Err(Error::internal(
                "another answer came where an API's model was expected",
            )),
        }
    }
}

/// What a [PathOp::Write] did (CLT-114). A transport error and a common error are the request's `Err`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "a refused write is an answer, not an `Err`"]
pub enum Written {
    /// The property has the value.
    Done,
    /// The API refused the value with the property's own error: the bytes of its `Result<(), E>`, as a method's
    /// `Err` comes. [Written::error] decodes them.
    Refused(Vec<u8>),
}

impl Written {
    /// The error a refused write came with, decoded with the model `api` of the API that has the property at `path`;
    /// `None` when the write was done.
    ///
    /// # Errors
    ///
    /// [ErrorKind::Internal] when `api` has no error type for the property, or the bytes aren't of it.
    pub fn error(&self, api: &ApiBundleOwned, path: &[u32]) -> Result<Option<ValueOwned>, Error> {
        let Written::Refused(bytes) = self else {
            return Ok(None);
        };
        let ty = write_error(api, path).ok_or_else(|| {
            Error::internal(format!(
                "no error type is known for a write at the path {path:?}"
            ))
        })?;
        match ValueOwned::des_shrink_wrap_dyn(bytes, &write_result(ty), api) {
            Ok(ValueOwned::Result(Err(error))) => Ok(Some(*error)),
            Ok(other) => Err(Error::internal(format!(
                "the write's error can't be read: {other:?}"
            ))),
            Err(e) => Err(Error::internal(format!(
                "the write's error can't be read: {e:#}"
            ))),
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
        PathOp::Resume(_) => "resumed",
        PathOp::Sink(_) => "written as a sink",
        PathOp::Observe(_) => "a level to observe",
        PathOp::Introspect => "the API in a mount slot",
        PathOp::InMount { .. } => "in a mount slot",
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

/// A value from its bytes: a written value, a sink's item.
///
/// # Errors
///
/// [ErrorKind::Internal] when the bytes aren't a `T`.
pub fn decode<T: DeserializeShrinkWrapOwned>(bytes: &[u8]) -> Result<T, Error> {
    T::from_ww_bytes_owned(bytes).map_err(|e| {
        Error::internal(format!(
            "the device could not read the value: a value it does not accept, or a number type it was built \
             without ({e:?})"
        ))
    })
}

/// A call's arguments from their bytes.
///
/// # Errors
///
/// [ErrorKind::Internal] when the bytes aren't a `T`.
pub fn decode_args<T: DeserializeShrinkWrapOwned>(bytes: &[u8]) -> Result<T, Error> {
    T::from_ww_bytes_owned(bytes).map_err(|e| {
        Error::internal(format!(
            "the device could not read the arguments: a value it does not accept, or a number type it was built \
             without ({e:?})"
        ))
    })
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
    Box::pin(MapItems {
        items,
        map: move |item| encode(&f(item)),
    })
}

/// The items of a counted or reliable stream with their values as bytes (CLT-88).
pub fn encode_positioned<T>(items: ItemStream<Positioned<T>>) -> ItemStream<Positioned<Vec<u8>>>
where
    T: SerializeShrinkWrapOwned + Send + 'static,
{
    Box::pin(MapItems {
        items,
        map: |item: Positioned<T>| item.try_map(|value| encode(&value)),
    })
}

/// The items of a counted or reliable timed batched stream, each value the bytes of its `Timed` value, time and
/// value, as one item of its batches (CLT-89).
pub fn encode_positioned_timed<T, Tf>(
    items: ItemStream<Positioned<T, Tf>>,
) -> ItemStream<Positioned<Vec<u8>>>
where
    T: Send + 'static,
    Tf: Send + 'static,
    Timed<T, Tf>: SerializeShrinkWrapOwned,
{
    Box::pin(MapItems {
        items,
        map: |item: Positioned<T, Tf>| {
            item.try_map_timed(|t, value| {
                let t =
                    t.ok_or_else(|| Error::internal("a timed batched item without its time"))?;
                Ok((None, encode(&Timed::new(t, value))?))
            })
        },
    })
}

/// Each item of `items` turned by `map`, whose error is the item's.
struct MapItems<T, F> {
    items: ItemStream<T>,
    map: F,
}

impl<T, U, F> futures_core::Stream for MapItems<T, F>
where
    F: FnMut(T) -> Result<U, Error> + Unpin,
{
    type Item = Result<U, Error>;

    fn poll_next(
        mut self: core::pin::Pin<&mut Self>,
        cx: &mut core::task::Context<'_>,
    ) -> core::task::Poll<Option<Self::Item>> {
        let this = &mut *self;
        this.items
            .as_mut()
            .poll_next(cx)
            .map(|item| item.map(|item| item.and_then(&mut this.map)))
    }
}

/// The item at `path` in `api`, an array's element index skipped; `None` past a mount slot.
pub fn item_at<'a>(api: &'a ApiBundleOwned, path: &[u32]) -> Option<&'a ApiItemOwned> {
    let mut level = &api.root;
    let mut rest = path;
    loop {
        let (id, after) = rest.split_first()?;
        let item = level.items.iter().find(|item| item.id.0 == *id)?;
        rest = match item.is_array() {
            true => after.split_first().map_or(after, |(_, after)| after),
            false => after,
        };
        if rest.is_empty() {
            return Some(item);
        }
        level = item.get_as_level(api).ok()?;
    }
}

/// The trait level at `path` in `api`, the root for an empty path; `None` when there is none, the path ends before
/// an array's element index, or past a mount slot.
pub fn level_at<'a>(api: &'a ApiBundleOwned, path: &[u32]) -> Option<&'a ApiLevelOwned> {
    let mut level = &api.root;
    let mut rest = path;
    while let Some((id, after)) = rest.split_first() {
        let item = level.items.iter().find(|item| item.id.0 == *id)?;
        rest = match item.is_array() {
            true => after.split_first()?.1,
            false => after,
        };
        level = item.get_as_level(api).ok()?;
    }
    Some(level)
}

/// The error type `E` of the property at `path` of `api`, whose [PathOp::Write] answers `Result<(), E>`; `None` when
/// its writes have no error of their own, no property is there, or it is past a mount slot, whose own model has it.
pub fn write_error<'a>(api: &'a ApiBundleOwned, path: &[u32]) -> Option<&'a TypeOwned> {
    match &item_at(api, path)?.kind {
        ApiItemKindOwned::Property { write_err_ty, .. } => write_err_ty.as_ref(),
        _ => None,
    }
}

/// `Result<(), E>` of a write whose error type is `error`.
fn write_result(error: &TypeOwned) -> TypeOwned {
    TypeOwned::Result {
        ok_ty: Box::new(TypeOwned::Tuple(Vec::new())),
        err_ty: Box::new(error.clone()),
    }
}

/// The bytes of a refused write's `Result<(), E>` from those of its `E` alone, as a device's reply has them, with
/// `ty` the error type in `api` ([write_error]).
///
/// # Errors
///
/// [ErrorKind::Internal] when `error` isn't a `ty`.
pub fn refused_write(api: &ApiBundleOwned, ty: &TypeOwned, error: &[u8]) -> Result<Vec<u8>, Error> {
    let encoded = ValueOwned::des_shrink_wrap_dyn(error, ty, api).and_then(|error| {
        ValueOwned::Result(Err(Box::new(error))).ser_shrink_wrap_dyn(&write_result(ty), api)
    });
    encoded.map_err(|e| Error::internal(format!("the write's error can't be read: {e:#}")))
}

/// The properties a [PathOp::Observe] can observe in the trait level at `level` of `api`; `None` when no level is
/// there, or it is past a mount slot, whose own model has it. An array of properties (`name[]`) can't be observed.
pub fn observable<'a>(api: &'a ApiBundleOwned, level: &[u32]) -> Option<Vec<Observable<'a>>> {
    let items = &level_at(api, level)?.items;
    Some(items.iter().filter_map(observable_item).collect())
}

fn observable_item(item: &ApiItemOwned) -> Option<Observable<'_>> {
    match &item.kind {
        ApiItemKindOwned::Property {
            ty,
            access:
                PropertyAccess::ReadOnly { observe: true } | PropertyAccess::ReadWrite { observe: true },
            batched,
            ..
        } if matches!(item.multiplicity, Multiplicity::Flat) => Some(Observable {
            index: item.id.0,
            ident: &item.ident,
            ty,
            batched: batched.is_some(),
        }),
        _ => None,
    }
}

/// How a sink's item is asked of an authorization hook: a credit sink's as an item, a plain sink's as the value it
/// writes, as a server sees them; a plain sink's when the model isn't known.
pub fn sink_payload_kind(api: Option<&ApiBundleOwned>, path: &[u32]) -> PayloadKind {
    match api
        .and_then(|api| item_at(api, path))
        .map(|item| &item.kind)
    {
        Some(ApiItemKindOwned::FlowSink { .. }) => PayloadKind::Item,
        _ => PayloadKind::Value,
    }
}

/// Runs `call` on the items of a sink by path, each decoded by `decode`. An item that doesn't decode ends the items,
/// and is the result once `call` returned `Ok`.
///
/// # Errors
///
/// The call's error, or the first item that didn't decode.
pub async fn sink<T, F>(
    items: ItemSource<Vec<u8>>,
    decode: fn(Vec<u8>) -> Result<T, Error>,
    call: impl FnOnce(ItemSource<T>) -> F,
) -> Result<(), Error>
where
    T: Send + 'static,
    F: core::future::Future<Output = Result<(), Error>>,
{
    let failed = Arc::new(std::sync::Mutex::new(None));
    let decoded = DecodeItems {
        items,
        decode,
        failed: failed.clone(),
    };
    call(Box::pin(decoded)).await?;
    let failed = failed
        .lock()
        .expect("no code panics while holding it")
        .take();
    match failed {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

struct DecodeItems<T> {
    items: ItemSource<Vec<u8>>,
    decode: fn(Vec<u8>) -> Result<T, Error>,
    /// The first item that didn't decode: the items end there.
    failed: Arc<std::sync::Mutex<Option<Error>>>,
}

impl<T> futures_core::Stream for DecodeItems<T> {
    type Item = T;

    fn poll_next(
        mut self: core::pin::Pin<&mut Self>,
        cx: &mut core::task::Context<'_>,
    ) -> core::task::Poll<Option<T>> {
        let this = &mut *self;
        let mut failed = this.failed.lock().expect("no code panics while holding it");
        if failed.is_some() {
            return core::task::Poll::Ready(None);
        }
        let core::task::Poll::Ready(bytes) = this.items.as_mut().poll_next(cx) else {
            return core::task::Poll::Pending;
        };
        let Some(bytes) = bytes else {
            return core::task::Poll::Ready(None);
        };
        match (this.decode)(bytes) {
            Ok(item) => core::task::Poll::Ready(Some(item)),
            Err(e) => {
                *failed = Some(e);
                core::task::Poll::Ready(None)
            }
        }
    }
}
