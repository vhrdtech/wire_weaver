//! Types of the local trait an API gets with `ww_codegen!(crate :: Api, local_trait = "Name")` (CLT-57): the
//! trait is implemented by the generated client and by local types, so a call site generic over it works with both.
//! The types live in [wire_weaver::call] (SRV-48), so an API crate names them without the client; they are
//! re-exported here.

use crate::client::batch::{BatchItem, ItemTime};
use crate::observe::{LevelUpdate, Observer};
use crate::{PositionedStream, Priority, RawStreamEvent, Stream, StreamError, StreamEvent};
use futures_lite::StreamExt;
use std::collections::VecDeque;
use std::time::Duration;
use wire_weaver::CallContext;
use ww_client_server::StreamSideband;

pub use wire_weaver::call::{
    BoxFuture, ItemStream, LocalBoxFuture, LocalItemStream, item_stream, local_item_stream,
};
use wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned;
use wire_weaver::stream::{Positioned, Timed};

impl<T: DeserializeShrinkWrapOwned + Send + 'static> Stream<T> {
    /// This stream as the [ItemStream] of a local trait: each [Stream::recv], ending when the device closes the
    /// stream or the handle's channel is gone ([StreamError::Closed]); any other error is the last item, as a
    /// [wire_weaver::call::Error] with the [StreamError] as its cause.
    pub fn into_item_stream(self) -> ItemStream<T> {
        Box::pin(futures_lite::stream::unfold(
            Some(self),
            |stream| async move {
                let mut stream = stream?;
                match stream.recv().await {
                    Ok(item) => Some((Ok(item), Some(stream))),
                    Err(StreamError::Closed)
                    | Err(StreamError::UnexpectedEvent(RawStreamEvent::Sideband(
                        StreamSideband::Close,
                    ))) => None,
                    Err(e) => Some((Err(e.into()), None)),
                }
            },
        ))
    }
}

impl<T, Tf> Stream<T, Tf>
where
    T: DeserializeShrinkWrapOwned + Send + 'static,
    Tf: ItemTime,
{
    /// This timed batched stream (API-41) as the [ItemStream] of a local trait (CLT-77): each item of each
    /// [Stream::recv_batch] with its time, ending as [Stream::into_item_stream] does. An item without a time (the
    /// stream isn't timed) ends the stream with an error.
    pub fn into_timed_item_stream(self) -> ItemStream<Timed<T, Tf>> {
        let state = (self, VecDeque::<BatchItem<T, Tf>>::new());
        Box::pin(futures_lite::stream::unfold(
            Some(state),
            |state| async move {
                let (mut stream, mut pending) = state?;
                while pending.is_empty() {
                    match stream.recv_batch().await {
                        Ok(batch) => pending.extend(batch),
                        Err(StreamError::Closed)
                        | Err(StreamError::UnexpectedEvent(RawStreamEvent::Sideband(
                            StreamSideband::Close,
                        ))) => return None,
                        Err(e) => return Some((Err(e.into()), None)),
                    }
                }
                let item = pending.pop_front().expect("filled above");
                match item.t {
                    Some(t) => Some((Ok(Timed::new(t, item.value)), Some((stream, pending)))),
                    None => Some((
                        Err(wire_weaver::call::Error::internal(
                            "an item of a timed batched stream came without its time",
                        )),
                        None,
                    )),
                }
            },
        ))
    }
}

impl<T, Tf> PositionedStream<T, Tf>
where
    T: DeserializeShrinkWrapOwned + Send + 'static,
    Tf: ItemTime,
{
    /// This counted or reliable stream as the [ItemStream] of a local trait (CLT-77): first the session it was
    /// opened in ([Positioned::Session]), then each event [PositionedStream::recv_event] gives, a resume as another
    /// [Positioned::Session]. It ends when the device closes the stream or nothing more can come
    /// ([StreamError::Closed]); any other error is the last item, as [Stream::into_item_stream] gives it.
    pub fn into_item_stream(self) -> ItemStream<Positioned<T, Tf>> {
        let first = self.fresh_open().map(Positioned::Session);
        let events = futures_lite::stream::unfold(Some(self), |stream| async move {
            let mut stream = stream?;
            let item = match stream.recv_event().await {
                Ok(StreamEvent::Item {
                    pos,
                    units,
                    t,
                    ext,
                    run,
                    value,
                }) => Positioned::Item {
                    pos,
                    units,
                    t,
                    clock_epoch: ext.and_then(|e| e.clock_epoch).map(|b| b.get().0),
                    run,
                    value,
                },
                Ok(StreamEvent::Gap {
                    run,
                    at,
                    units,
                    cause,
                }) => Positioned::Gap {
                    run,
                    at,
                    units,
                    cause,
                },
                Ok(StreamEvent::Resumed { session, .. }) => Positioned::Session(session),
                Ok(StreamEvent::BackfillDone) => Positioned::BackfillDone,
                Ok(StreamEvent::Disconnected) => Positioned::Disconnected,
                Ok(StreamEvent::Closed) | Err(StreamError::Closed) => return None,
                Err(e) => return Some((Err(e.into()), None)),
            };
            Some((Ok(item), Some(stream)))
        });
        Box::pin(futures_lite::stream::iter(first.map(Ok)).chain(events))
    }
}

impl<U, T> Observer<U, T>
where
    U: LevelUpdate,
    T: Send + 'static,
{
    /// This observer as the [ItemStream] of a local trait's `observe_<name>` (CLT-58): each value [Observer::recv]
    /// gives, ending when the observing ends ([StreamError::Closed]); any other error is the last item, as
    /// [Stream::into_item_stream] gives it.
    pub fn into_item_stream(self) -> ItemStream<T> {
        Box::pin(futures_lite::stream::unfold(
            Some(self),
            |observer| async move {
                let mut observer = observer?;
                match observer.recv().await {
                    Ok(observed) => Some((Ok(observed.value), Some(observer))),
                    Err(StreamError::Closed) => None,
                    Err(e) => Some((Err(e.into()), None)),
                }
            },
        ))
    }
}

/// A stream's error as the item error of an [ItemStream]: [Internal](wire_weaver::call::ErrorKind::Internal), the
/// [StreamError] kept as the cause.
impl From<StreamError> for wire_weaver::call::Error {
    fn from(e: StreamError) -> Self {
        wire_weaver::call::Error::internal(e)
    }
}

/// `with_call_context` of the prepared calls: `cx`'s priority unless it is the default, its deadline as the timeout.
pub(crate) fn apply_call_context<P>(
    prepared: P,
    cx: &CallContext,
    priority: impl FnOnce(P, Priority) -> P,
    timeout: impl FnOnce(P, Duration) -> P,
) -> P {
    let prepared = if cx.priority != Priority::NORMAL {
        priority(prepared, cx.priority)
    } else {
        prepared
    };
    match cx.deadline {
        Some(deadline) => timeout(prepared, Duration::from_millis(deadline.get().into())),
        None => prepared,
    }
}
