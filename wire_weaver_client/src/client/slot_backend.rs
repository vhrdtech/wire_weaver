//! Backends of a local trait's mount slots (CLT-87): a connection ([Commander]) and a view of a device's own slot
//! ([MountView]) are [MountBackend]s, so a local implementation fills its slot with a device or with what a device
//! mounts. Requests by path go out as raw calls, reads, writes, stream opens and sinks of the Commander.

use crate::client::keyed::as_ref;
use crate::client::prepared_stream_open::RawOpenResult;
use crate::client::sink::byte_units;
use crate::{Commander, ConnectionState, Error, MountView, Stream};
use futures_lite::StreamExt;
use std::sync::Arc;
use tokio::sync::watch;
use wire_weaver::CallContext;
use wire_weaver::by_path::{ByPath, PathAnswer, PathOp, item_at};
use wire_weaver::call::{self, BoxFuture, ItemSource, ItemStream, next_item};
use wire_weaver::prelude::UNib32;
use wire_weaver::shrink_wrap::BufReader;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::slot::MountBackend;
use wire_weaver::ww_api::mount::MountPresenceOwned;
use ww_client_server::{PathKind, PathKindOwned, ResourceIndex};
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
        Box::pin(request(self, cx, path, op))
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
            if !matches!(self.presence(), MountPresenceOwned::Up { .. }) {
                return Err(call::Error::unavailable(
                    "nothing is mounted in the device's slot",
                ));
            }
            request(self.commander(), cx, path, op).await
        })
    }
}

impl MountBackend for MountView {
    fn presence(&self) -> MountPresenceOwned {
        self.status().borrow().clone()
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        watch_stream(self.status(), MountPresenceOwned::clone)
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
    let kind = PathKindOwned::Absolute {
        path: path
            .iter()
            .map(|&id| ResourceIndex::new(UNib32(id)))
            .collect(),
    };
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
            cmd.prepare_write::<Error>(at, Ok(value), "")
                .with_call_context(cx)
                .write()
                .await?;
            PathAnswer::Bytes(Vec::new())
        }
        PathOp::Open(args) => {
            let fallible = plain_stream_fallible(cmd, path)?;
            let mut open = cmd
                .prepare_stream_open::<RawOpenResult, Stream<TailBytesOwned>>(at, None, Ok(args))
                .with_call_context(cx);
            open.raw_fallible = fallible;
            let (opened, stream) = open.call().await?;
            if fallible && BufReader::new(&opened.0).read_bool() != Ok(true) {
                return Ok(PathAnswer::Bytes(opened.0));
            }
            PathAnswer::Stream {
                opened: opened.0,
                items: Box::pin(
                    stream
                        .into_item_stream()
                        .map(|item| item.map(|bytes| bytes.0)),
                ),
            }
        }
        PathOp::Sink(items) => {
            sink(cmd, at, path, items).await?;
            PathAnswer::Bytes(Vec::new())
        }
    })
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

/// Whether the plain stream at `path` has a stream function returning a `Result`, whose `Err` leaves it closed;
/// `false` when the API isn't known. Counted and reliable streams are refused: their items come with positions.
fn plain_stream_fallible(cmd: &Commander, path: &[u32]) -> Result<bool, call::Error> {
    let Some(api) = cmd.api() else {
        return Ok(false);
    };
    let Some(item) = item_at(&api, path) else {
        return Ok(false);
    };
    if item.kind.delivery().is_some_and(|d| d != Delivery::Plain) {
        // TODO(CLT-88): counted and reliable streams by path, with their positions
        return Err(call::Error::unimplemented(format!(
            "`{}` is a counted or reliable stream, which a request by path doesn't open",
            item.ident
        )));
    }
    let ApiItemKindOwned::StreamFn {
        return_ty: Some(ty),
        ..
    } = &item.kind
    else {
        return Ok(false);
    };
    Ok(matches!(ty.get_in_line(&api), Ok(TypeOwned::Result { .. })))
}
