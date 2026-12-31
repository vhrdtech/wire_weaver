//! Backends of a local trait's mount slots (CLT-87): a connection ([Commander]) and a view of a device's own slot
//! ([MountView]) are [MountBackend]s, so a local implementation fills its slot with a device or with what a device
//! mounts. Requests by path go out as raw calls, reads, writes, stream opens and sinks of the Commander. One built
//! for an API ([MountBackend::request_for]) is compared with the API the connection or the view learned last, and
//! refused as [MountChanged] when it is another one (SRV-129), as is one that the device's slot refuses. One for a slot
//! inside the device ([PathOp::InMount]) goes through a view of that slot, kept for the next one ([InnerViews]).

use crate::client::dyn_positioned::EntryBytes;
use crate::client::inner_views::InnerViews;
use crate::client::keyed::as_ref;
use crate::client::observe_path;
use crate::client::positioned::Second;
use crate::client::prepared_stream_open::{
    PreparedStreamOpen, RawOpenResult, StreamHandle, StreamOpenResult,
};
use crate::client::sink::byte_units;
use crate::{Commander, ConnectionState, Error, MountView, PositionedStream, Stream};
use futures_lite::StreamExt;
use std::sync::Arc;
use tokio::sync::watch;
use wire_weaver::CallContext;
use wire_weaver::authorize::walk;
use wire_weaver::by_path::{
    ByPath, PathAnswer, PathOp, encode, item_at, refused_write, write_error,
};
use wire_weaver::call::{self, BoxFuture, ItemSource, ItemStream, next_item};
use wire_weaver::observe::Observation;
use wire_weaver::prelude::UNib32;
use wire_weaver::shrink_wrap::BufReader;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::slot::{BuiltFor, MountBackend, MountChanged, TaggedApi};
use wire_weaver::ww_api::mount::{ApiTag, LoadCount, MountPresenceOwned};
use ww_client_server::{ErrorKindOwned, PathKind, PathKindOwned, ResourceIndex};
use ww_self::{ApiBundleOwned, ApiItemKindOwned, Delivery, TypeOwned};

/// A connection as a slot's backend: its device's API, `Up` while connected. A connection made without keeping
/// it up (no [Commander::connection_state]) counts as connected for as long as it lives.
impl ByPath for Commander {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        self.device_introspect().map(|bundle| bundle.api_bundle)
    }

    fn request<'a>(
        &'a self,
        cx: &'a CallContext,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, call::Error>> {
        Box::pin(async move {
            request(self, cx, path, op)
                .await
                .map_err(|e| changed(e, None))
        })
    }
}

impl MountBackend for Commander {
    fn presence(&self) -> MountPresenceOwned {
        let up = self
            .connection_state()
            .map(|state| matches!(*state.borrow(), ConnectionState::Connected { .. }));
        connection_presence(self, up)
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        let Some(state) = self.connection_state() else {
            return Box::pin(futures_lite::stream::once(Ok(self.presence())));
        };
        let cmd = self.clone();
        watch_stream(state, move |state| {
            connection_presence(
                &cmd,
                Some(matches!(state, ConnectionState::Connected { .. })),
            )
        })
    }

    /// The device's API as [ByPath::api] gives it, also while the link is down.
    fn api_tag(&self) -> Option<ApiTag> {
        ApiTag::of_owned(&self.device_api_info().user_api_hash)
    }

    fn request_for<'a>(
        &'a self,
        cx: &'a CallContext,
        built_for: BuiltFor,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, call::Error>> {
        // a connection counts no loads
        Box::pin(request_for(self, cx, (built_for, None), path, op))
    }
}

/// `op` at `path` through `cmd`, refused when `cmd` learned another API than `built_for`, in a slot with the count of
/// loads beside it. What is compared is what the request is sent with, also when the view learns another API meanwhile.
async fn request_for(
    cmd: &Commander,
    cx: &CallContext,
    (built_for, load): (BuiltFor, Option<LoadCount>),
    path: &[u32],
    op: PathOp,
) -> Result<PathAnswer, call::Error> {
    let cmd = &cmd.fixed();
    // who asks which API is there names none
    let asks_which = path.is_empty() && matches!(op, PathOp::Introspect);
    if !(asks_which && built_for == BuiltFor::Unsaid) {
        built_for.check(cmd.api_tag(), load)?;
    }
    let api = built_for.tag();
    let answer = request(cmd, cx, path, op)
        .await
        .map_err(|e| changed(e, api))?;
    Ok(match answer {
        PathAnswer::Bytes(bytes) => PathAnswer::Bytes(bytes),
        PathAnswer::Api(found) if asks_which => PathAnswer::Api(TaggedApi { load, ..found }),
        // of a slot further in, with that one's load
        PathAnswer::Api(found) => PathAnswer::Api(found),
        PathAnswer::Stream { opened, items } => PathAnswer::Stream {
            opened,
            items: ends_changed(items, api),
        },
        PathAnswer::Positioned { opened, items } => PathAnswer::Positioned {
            opened,
            items: ends_changed(items, api),
        },
        PathAnswer::Observed(observation) => PathAnswer::Observed(Observation {
            updates: ends_changed(observation.updates, api),
            granted: observation.granted,
            refused: observation.refused,
        }),
    })
}

/// `items`, an error of theirs told as [changed] tells a request's.
fn ends_changed<T: Send + 'static>(
    items: ItemStream<T>,
    built_for: Option<ApiTag>,
) -> ItemStream<T> {
    Box::pin(items.map(move |item| item.map_err(|e| changed(e, built_for))))
}

/// `error` as [MountChanged] when the view's slot refused the request for its API, else as it is: a slot further in
/// that refuses it ([Error::NeedsMountView]) says nothing of this API, nor does a device about its own.
fn changed(error: call::Error, built_for: Option<ApiTag>) -> call::Error {
    let cause = error.cause().and_then(|cause| cause.downcast_ref());
    let refused = matches!(cause, Some(Error::MountChanged { .. }));
    if refused {
        // the device doesn't say what it has now, and the view may not have learned it yet
        MountChanged::new(built_for, None).into()
    } else {
        error
    }
}

/// A connection's presence as a slot's: `Up` with its device's API unless it is known to be down.
fn connection_presence(cmd: &Commander, connected: Option<bool>) -> MountPresenceOwned {
    match connected {
        Some(false) => MountPresenceOwned::Absent,
        Some(true) | None => {
            let info = cmd.device_api_info();
            MountPresenceOwned::Up {
                api: info.user_api_version,
                hash: info.user_api_hash,
                wire: info.user_api_wire,
                load: None,
            }
        }
    }
}

/// A device's own slot as a local slot's backend: its presence as the view handles it ([MountView::status]), its
/// API as the view learned it.
impl ByPath for MountView {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        match self.presence() {
            MountPresenceOwned::Up { .. } => self.commander().api(),
            _ => None,
        }
    }

    fn request<'a>(
        &'a self,
        cx: &'a CallContext,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, call::Error>> {
        Box::pin(async move {
            self.filled()?;
            self.commander().request(cx, path, op).await
        })
    }
}

impl MountView {
    /// The count of loads of the device's slot, if it counts them; refuses a request while nothing is mounted there.
    fn filled(&self) -> Result<Option<LoadCount>, call::Error> {
        match self.presence() {
            MountPresenceOwned::Up { load, .. } => Ok(load),
            _ => Err(call::Error::unavailable(
                "nothing is mounted in the device's slot",
            )),
        }
    }
}

impl MountBackend for MountView {
    fn presence(&self) -> MountPresenceOwned {
        self.status().borrow().clone()
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        watch_stream(self.status(), MountPresenceOwned::clone)
    }

    /// The API the view learned last, which [ByPath::api] gives: its status follows a moment later.
    fn api_tag(&self) -> Option<ApiTag> {
        match self.presence() {
            MountPresenceOwned::Up { .. } => self.commander().api_tag(),
            _ => None,
        }
    }

    fn request_for<'a>(
        &'a self,
        cx: &'a CallContext,
        built_for: BuiltFor,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, call::Error>> {
        Box::pin(async move {
            let load = self.filled()?;
            request_for(self.commander(), cx, (built_for, load), path, op).await
        })
    }
}

/// The value of `rx` now, then after each change, as `f` gives it; ends when the sender is gone.
fn watch_stream<T, U>(
    rx: watch::Receiver<T>,
    f: impl Fn(&T) -> U + Send + Sync + 'static,
) -> ItemStream<U>
where
    T: Send + Sync + 'static,
    U: Send + 'static,
{
    let f = Arc::new(f);
    Box::pin(futures_lite::stream::unfold(
        (rx, true),
        move |(mut rx, first)| {
            let f = f.clone();
            async move {
                if !first {
                    rx.changed().await.ok()?;
                }
                let value = f(&rx.borrow_and_update());
                Some((Ok(value), (rx, false)))
            }
        },
    ))
}

/// `op` at `path` through `cmd`, its bytes as they are.
async fn request(
    cmd: &Commander,
    cx: &CallContext,
    path: &[u32],
    op: PathOp,
) -> Result<PathAnswer, call::Error> {
    let kind = absolute(path);
    let at = as_ref(&kind);
    Ok(match op {
        PathOp::Call(args) => {
            let value = cmd
                .prepare_call::<TailBytesOwned, Error>(at, Ok(args), "")
                .with_call_context(cx)
                .call()
                .await?;
            PathAnswer::Bytes(value.0)
        }
        PathOp::Read => {
            let value = cmd
                .prepare_read::<TailBytesOwned>(at)
                .with_call_context(cx)
                .read()
                .await?;
            PathAnswer::Bytes(value.0)
        }
        PathOp::Write(value) => {
            let result = cmd
                .prepare_write::<Error>(at, Ok(value), "")
                .with_call_context(cx)
                .write()
                .await;
            PathAnswer::Bytes(written(cmd, path, result)?)
        }
        PathOp::Open(args) => {
            let mut stream = stream_at(cmd, path)?.unwrap_or(StreamAt {
                positioned: None,
                fallible: false,
                entries: None,
            });
            let fallible = stream.fallible;
            match stream.positioned {
                None => {
                    let open = stream.unbatched(cmd.prepare_stream_open(at, None, Ok(args)));
                    match open_raw::<Stream<TailBytesOwned>>(open, cx, fallible).await? {
                        Ok((opened, stream)) => PathAnswer::Stream {
                            opened,
                            items: Box::pin(
                                stream
                                    .into_item_stream()
                                    .map(|item| item.map(|bytes| bytes.0)),
                            ),
                        },
                        Err(refused) => PathAnswer::Bytes(refused),
                    }
                }
                Some(delivery) => {
                    let open =
                        stream.unbatched(cmd.prepare_stream_open(at, Some(delivery), Ok(args)));
                    match open_raw(open, cx, fallible).await? {
                        Ok((opened, stream)) => positioned(opened, stream),
                        Err(refused) => PathAnswer::Bytes(refused),
                    }
                }
            }
        }
        PathOp::Resume(cursor) => {
            let Some((delivery, mut stream)) =
                stream_at(cmd, path)?.and_then(|stream| Some((stream.positioned?, stream)))
            else {
                return Err(call::Error::unimplemented(format!(
                    "the item at the path {path:?} isn't known as a counted or reliable stream, so it isn't resumed"
                )));
            };
            let stream = stream
                .unbatched(cmd.prepare_stream_resume::<TailBytesOwned, Second>(
                    at,
                    delivery,
                    cursor.into(),
                ))
                .with_call_context(cx)
                .call()
                .await?;
            positioned(Vec::new(), stream)
        }
        PathOp::Sink(items) => {
            sink(cmd, at, path, items).await?;
            PathAnswer::Bytes(Vec::new())
        }
        PathOp::Observe(properties) => {
            PathAnswer::Observed(observe_path::observe(cmd, cx, path, properties).await?)
        }
        PathOp::Introspect => PathAnswer::Api(introspected(cmd, cx, path).await?),
        PathOp::InMount { api, op } => in_slot(cmd, cx, path, api, *op).await?,
    })
}

pub(crate) fn absolute(path: &[u32]) -> PathKindOwned {
    PathKindOwned::Absolute {
        path: path
            .iter()
            .map(|&id| ResourceIndex::new(UNib32(id)))
            .collect(),
    }
}

/// The API that `cmd` knows for the empty path, else the one in the mount slot whose `api` is at `path`.
async fn introspected(
    cmd: &Commander,
    cx: &CallContext,
    path: &[u32],
) -> Result<TaggedApi, call::Error> {
    let model = cmd
        .api()
        .ok_or_else(|| call::Error::unavailable("the API there isn't known"))?;
    if path.is_empty() {
        return Ok(TaggedApi {
            model,
            tag: cmd.api_tag(),
            load: None,
        });
    }
    let Some(below) = first_slot(&model, path) else {
        return Err(call::Error::unimplemented(format!(
            "no mount slot has its `api` at the path {path:?}"
        )));
    };
    let view = InnerViews::view(cmd, &path[..below - 1]).await?;
    let op = PathOp::Introspect;
    view.request_for(cx, BuiltFor::Unsaid, &path[below..], op)
        .await?
        .into_api()
}

/// The length of the path to the `api` of the first mount slot of `api` that `path` goes into, the root of the mounted
/// API included.
fn first_slot(api: &ApiBundleOwned, path: &[u32]) -> Option<usize> {
    let below = [path, &[0]].concat();
    let slot = *walk(api, &below, |_| None).slots.first()?;
    Some(slot.at)
}

/// `op` in the first mount slot that `path` goes into, built for the API `built_for` there. A view of the
/// slot knows what is mounted, compares it and names it to the device; streams and observations hold the view, which
/// resumes them. A slot that counts its loads refuses a request for a module that went before the view learned it.
async fn in_slot(
    cmd: &Commander,
    cx: &CallContext,
    path: &[u32],
    built_for: ApiTag,
    op: PathOp,
) -> Result<PathAnswer, call::Error> {
    let Some(api) = cmd.api() else {
        return Err(call::Error::unimplemented(
            "the device's API isn't known, and it tells where the path goes into a mount slot",
        ));
    };
    // the length of the path to the slot's `api`, whose id is the last
    let Some(below) = first_slot(&api, path) else {
        return Err(call::Error::unimplemented(format!(
            "the path {path:?} goes into no mount slot, and the request names the API of one"
        )));
    };
    let slot = &path[..below - 1];
    let view = InnerViews::view_for(cmd, slot, built_for).await?;
    let built_for = BuiltFor::Api(built_for);
    let answer = view.request_for(cx, built_for, &path[below..], op).await?;
    Ok(match answer {
        answer @ (PathAnswer::Bytes(_) | PathAnswer::Api(_)) => answer,
        PathAnswer::Stream { opened, items } => PathAnswer::Stream {
            opened,
            items: keeping(items, view),
        },
        PathAnswer::Positioned { opened, items } => PathAnswer::Positioned {
            opened,
            items: keeping(items, view),
        },
        PathAnswer::Observed(observation) => PathAnswer::Observed(Observation {
            updates: keeping(observation.updates, view),
            granted: observation.granted,
            refused: observation.refused,
        }),
    })
}

/// `items`, with `view` following its slot for as long as they are read.
fn keeping<T: Send + 'static>(items: ItemStream<T>, view: MountView) -> ItemStream<T> {
    Box::pin(futures_lite::stream::unfold(
        (items, view),
        |(mut items, view)| async move {
            let item = items.next().await?;
            Some((item, (items, view)))
        },
    ))
}

/// The bytes a write answers with, as a local implementation's: the `Result<(), E>` of a property with an error type,
/// empty for one without. A device sends the error alone, so without the API's model, or when the model
/// can't read it, a refusal stays an error.
fn written(
    cmd: &Commander,
    path: &[u32],
    result: Result<(), Error>,
) -> Result<Vec<u8>, call::Error> {
    let api = cmd.api();
    let typed = api
        .as_deref()
        .and_then(|api| Some((api, write_error(api, path)?)));
    match (result, typed) {
        (Ok(()), None) => Ok(Vec::new()),
        (Ok(()), Some(_)) => encode(&Ok::<(), ()>(())),
        (Err(Error::RemoteError(remote)), Some((api, ty)))
            if let ErrorKindOwned::UserBytes(error) = &remote.kind
                && let Ok(refused) = refused_write(api, ty, error) =>
        {
            Ok(refused)
        }
        (Err(e), _) => Err(e.into()),
    }
}

/// Writes `items` to the device's sink at `path` as the generated client does: opens it, sends each item's bytes,
/// closes it once they end. A credit sink counts an item of bytes as its bytes, any other item as one; without the
/// API's model the sink is taken as plain.
async fn sink(
    cmd: &Commander,
    at: PathKind<'_>,
    path: &[u32],
    mut items: ItemSource<Vec<u8>>,
) -> Result<(), call::Error> {
    let api = cmd.api();
    let item = api.as_deref().and_then(|api| item_at(api, path));
    let (credit, bytes) = match item.map(|item| &item.kind) {
        Some(ApiItemKindOwned::FlowSink { ty, .. }) => (true, is_bytes(api.as_deref(), ty)),
        Some(ApiItemKindOwned::Stream { is_up: false, ty }) => {
            (false, is_bytes(api.as_deref(), ty))
        }
        Some(_) => {
            return Err(call::Error::unimplemented(format!(
                "the item at the path {path:?} isn't a sink"
            )));
        }
        None => (false, false),
    };
    let mut sink = match credit {
        true => cmd.prepare_credit_sink::<TailBytesOwned>(at).await?,
        false => cmd.prepare_sink::<TailBytesOwned>(at).await?,
    };
    sink.open().await?;
    while let Some(item) = next_item(&mut items).await {
        let units = if bytes { byte_units(&item) } else { 1 };
        sink.send_raw(item, units).await?;
    }
    sink.close().await?;
    Ok(())
}

/// Whether a sink's item type is a byte slice, sent as its bytes.
fn is_bytes(api: Option<&ApiBundleOwned>, ty: &TypeOwned) -> bool {
    api.is_some_and(|api| ty.is_byte_slice(api).unwrap_or(false))
}

/// Opens a stream with its function's result as sent: the result's bytes and the stream, or the bytes of the `Err`
/// that left it closed (`fallible`: the function returns a `Result`).
async fn open_raw<S: StreamHandle>(
    open: PreparedStreamOpen<RawOpenResult, S>,
    cx: &CallContext,
    fallible: bool,
) -> Result<Result<(Vec<u8>, S), Vec<u8>>, call::Error> {
    let mut open = open.with_call_context(cx);
    open.raw_fallible = fallible;
    let (opened, stream) = open.call().await?;
    if fallible && BufReader::new(&opened.0).read_bool() != Ok(true) {
        return Ok(Err(opened.0));
    }
    Ok(Ok((opened.0, stream)))
}

/// The answer of an opened or resumed counted or reliable stream.
fn positioned(opened: Vec<u8>, stream: PositionedStream<TailBytesOwned>) -> PathAnswer {
    let items = stream
        .into_item_stream()
        .map(|item| item.and_then(|item| item.try_map(|bytes| Ok(bytes.0))));
    PathAnswer::Positioned {
        opened,
        items: Box::pin(items),
    }
}

/// What opening a stream by path needs of its item in the API's model.
struct StreamAt {
    /// The delivery of a counted or reliable stream, `None` for a plain one.
    positioned: Option<Delivery>,
    /// Its stream function returns a `Result`, whose `Err` leaves it closed.
    fallible: bool,
    /// A batched stream's entries one by one (CLT-89), `None` for one that isn't batched.
    entries: Option<EntryBytes>,
}

impl StreamAt {
    /// `open` giving one item per entry of a batch when the stream is batched.
    fn unbatched<R: StreamOpenResult, S: StreamHandle<Item = TailBytesOwned, Time = Second>>(
        &mut self,
        open: PreparedStreamOpen<R, S>,
    ) -> PreparedStreamOpen<R, S> {
        match self.entries.take() {
            Some(entries) => open.batched(Box::new(entries)),
            None => open,
        }
    }
}

/// The stream at `path`; `None` when the API isn't known or has no stream there.
fn stream_at(cmd: &Commander, path: &[u32]) -> Result<Option<StreamAt>, call::Error> {
    let Some(api) = cmd.api() else {
        return Ok(None);
    };
    let Some(item) = item_at(&api, path) else {
        return Ok(None);
    };
    let Some(stream) = item.kind.as_stream_fn() else {
        return Ok(None);
    };
    let positioned = match stream.delivery {
        Delivery::Plain => None,
        delivery @ (Delivery::Counted | Delivery::Reliable) => Some(delivery),
    };
    let entries = EntryBytes::new(api.clone(), &stream)
        .map_err(|e| call::Error::internal(format!("`{}`: {e}", item.ident)))?;
    let fallible = matches!(
        stream.return_ty.map(|ty| ty.get_in_line(&api)),
        Some(Ok(TypeOwned::Result { .. }))
    );
    Ok(Some(StreamAt {
        positioned,
        fallible,
        entries,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ww_version::{ApiHashOwned, ApiHashPairOwned};

    fn answered(kind: ErrorKindOwned) -> call::Error {
        Error::RemoteError(ww_client_server::ErrorOwned::new(1, kind)).into()
    }

    #[test]
    fn only_the_views_own_change_is_the_slots() {
        let hash = ApiHashOwned { hash: vec![7; 8] };
        let built_for = ApiTag::of_owned(&ApiHashPairOwned {
            no_docs: hash.clone(),
            with_docs: hash,
        });
        let expected = MountChanged::new(built_for, None);
        let of_view = Error::MountChanged {
            slot: vec![0],
            now: None,
        };
        let error = changed(of_view.into(), built_for);
        assert_eq!(error.kind(), call::ErrorKind::Unavailable);
        assert_eq!(MountChanged::of(&error), Some(&expected));

        let further_in = Error::NeedsMountView {
            slot: vec![0, 1, 3],
        };
        let others = [
            (further_in.into(), call::ErrorKind::Unimplemented),
            // without the API of the device: a slot in it, for the device's own API has no tag
            (
                answered(ErrorKindOwned::MountChanged),
                call::ErrorKind::Unavailable,
            ),
            (
                answered(ErrorKindOwned::Unavailable),
                call::ErrorKind::Unavailable,
            ),
        ];
        for (error, kind) in others {
            let error = changed(error, built_for);
            assert_eq!(MountChanged::of(&error), None);
            assert_eq!(error.kind(), kind);
            let cause = error.cause().and_then(|cause| cause.downcast_ref());
            assert!(
                matches!(
                    cause,
                    Some(Error::RemoteError(_) | Error::NeedsMountView { .. })
                ),
                "kept whole"
            );
        }
    }
}
