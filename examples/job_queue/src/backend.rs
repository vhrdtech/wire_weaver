//! The backend of one connection: the handlers of `JobQueueApi`, written by hand.

use crate::{Queue, Refused};
use futures_util::StreamExt;
use job_queue_api::{JobId, Pages, QueueError, Queued, UserId};
use std::sync::Arc;
use wire_weaver::prelude::*;
use wire_weaver::{ConnectionId, Peer, Uid};
use wire_weaver_server::{Connection, PumpId, Pumps, Subscription};
use ww_device::Instant;

/// The pump of the `printed` stream.
const PRINTED: PumpId = PumpId::new(1);

// --8<-- [start:backend]
/// One connection's server: the shared queue, and what belongs to this client.
pub struct QueueBackend {
    queue: Arc<Queue>,
    connection: ConnectionId,
    /// Where `printed` flows while this client has the stream open.
    pumps: Pumps,
    /// News of a write to `paused` by any client.
    paused_changes: Subscription<()>,
    paused_changed: bool,
    observe: api_impl::ObserveState,
    /// Updates of observed properties are built here.
    update_buf: Vec<u8>,
}

impl QueueBackend {
    /// The backend of `connection`, made by the server once the connection's link is up.
    pub fn new(queue: Arc<Queue>, connection: &Connection) -> Self {
        QueueBackend {
            paused_changes: queue.paused_changed.subscribe(),
            queue,
            connection: connection.id,
            pumps: connection.pumps.clone(),
            paused_changed: false,
            observe: api_impl::ObserveState::new(Default::default()),
            update_buf: vec![0; crate::serve::MESSAGE_LEN_MAX],
        }
    }
}
// --8<-- [end:backend]

// --8<-- [start:who]
/// The user of a caller on this computer; `None` for one on the network or of unknown origin.
fn user_of(cx: &Context<'_, impl EventOut>) -> Option<Uid> {
    match cx.call().peer {
        Peer::Unix { uid, .. } => Some(uid),
        _ => None,
    }
}
// --8<-- [end:who]

impl QueueBackend {
    // --8<-- [start:submit]
    async fn submit(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
        _name: String,
        pages: Pages,
    ) -> RpcResult<JobId> {
        Ready(self.queue.submit(user_of(cx), pages))
    }

    async fn cancel(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
        job: JobId,
    ) -> RpcResult<Result<(), wire_weaver::Error<'_, QueueError>>> {
        Ready(match self.queue.cancel(user_of(cx), job) {
            Ok(()) => Ok(()),
            Err(Refused::NoSuchJob) => Err(QueueError::NoSuchJob.into()),
            Err(Refused::NotYours) => Err(QueueError::NotYours.into()),
        })
    }
    // --8<-- [end:submit]

    async fn queued(&self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<Queued> {
        Ready(self.queue.queued())
    }

    async fn whoami(&self, cx: &mut Context<'_, impl EventOut>) -> RpcResult<UserId> {
        Ready(UserId(user_of(cx).map_or(0, |uid| uid.0)))
    }

    async fn hold(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        self.queue.hold(self.connection);
        Ready(())
    }

    async fn release(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        self.queue.release(self.connection);
        Ready(())
    }

    // --8<-- [start:principal]
    async fn clear(&mut self, cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        // who the hook let clear it: the person who approved, not the caller
        self.queue.clear(cx.call().principal);
        Ready(())
    }
    // --8<-- [end:principal]

    // --8<-- [start:paused]
    async fn set_paused(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: bool,
    ) -> SetResult<CommonError<'_>> {
        // every other connection hears of it in its `wait`
        self.queue.set_paused(value);
        Set
    }
    // --8<-- [end:paused]

    async fn get_paused(
        &self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<bool, CommonError<'_>> {
        Value(self.queue.paused())
    }

    // --8<-- [start:printed]
    async fn printed(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        // a slow client misses the oldest items rather than holding up the queue
        let items = self
            .queue
            .printed
            .subscribe()
            .filter_map(|item| std::future::ready(item.ok()));
        self.pumps.add(PRINTED, items, |item, buf| {
            api_impl::stream_data_ser()
                .printed(item, buf)
                .map(<[u8]>::len)
        });
        Ready(())
    }

    async fn close_printed(&mut self, _cx: &mut Context<'_, impl EventOut>) {
        self.pumps.remove(PRINTED);
    }
    // --8<-- [end:printed]

    async fn sideband_printed(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _sideband: ww_client_server::StreamSideband,
    ) -> Option<ww_client_server::StreamSideband> {
        None
    }

    fn observe_state(&mut self) -> &mut api_impl::ObserveState {
        &mut self.observe
    }
}

// --8<-- [start:turn]
impl wire_weaver_server::Backend for QueueBackend {
    /// Completes when another client wrote `paused`; cancel-safe, the news stays in `paused_changed`.
    async fn wait(&mut self) {
        if self.paused_changes.recv().await.is_some() {
            self.paused_changed = true;
        }
    }

    fn next_wake(&mut self, now: Instant) -> Option<Instant> {
        self.observe
            .next_wake(now.as_micros())
            .map(Instant::from_micros)
    }

    async fn poll(
        &mut self,
        out: &mut EventWriter<'_, impl MessageSink>,
        medium: (),
        now: Instant,
    ) {
        if std::mem::take(&mut self.paused_changed) {
            self.mark_changed_paused();
        }
        let mut buf = std::mem::take(&mut self.update_buf);
        let _ = self
            .poll_properties(out, medium, now.as_micros(), &mut buf)
            .await;
        self.update_buf = buf;
    }

    /// The client is gone: its hold goes with it.
    async fn end(&mut self) {
        self.queue.release(self.connection);
    }
}
// --8<-- [end:turn]

// --8<-- [start:entries]
impl WireWeaverAsyncApiBackend for QueueBackend {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        job_queue_api::JOB_QUEUE_API_FULL_GID
    }
}

impl wire_weaver::WireWeaverSharedApiBackend for QueueBackend {
    async fn process_exclusive_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut EventWriter<'_, impl MessageSink>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn is_shared(data: &[u8]) -> bool {
        QueueBackend::is_shared(data)
    }

    fn reply_room(data: &[u8], limit: usize) -> usize {
        QueueBackend::reply_room(data, limit)
    }

    async fn process_shared_bytes<'a>(
        &self,
        origin: &wire_weaver::CallContext,
        out: &mut EventWriter<'_, impl MessageSink>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_shared_from(origin, data, scratch, out, medium)
            .await
    }
}
// --8<-- [end:entries]

// --8<-- [start:codegen]
pub mod api_impl {
    wire_weaver::ww_codegen!(
        job_queue_api :: JobQueueApi for super::QueueBackend,
        server = true, no_alloc = false, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
        // reads run side by side; everything else runs alone, in order
        receiver_model = "queued|whoami|paused=shared",
        introspect = "no_docs",
    );
}
// --8<-- [end:codegen]

// --8<-- [start:link]
/// What link setup tells a client about the API.
pub fn link() -> ww_device::LinkConfig<'static> {
    ww_device::LinkConfig::new(
        job_queue_api::JOB_QUEUE_API_FULL_GID,
        job_queue_api::JOB_QUEUE_API_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    )
}
// --8<-- [end:link]

/// The model of the API, as the server decodes its own introspection bytes, with the definitions of other crates
/// put back from the API crate's `SOURCE_BUNDLE` and its generic types instantiated (`ww_self::generics::prepare`):
/// the authorization hook reads the items' effects and the arguments of calls from it.
pub fn api_model() -> Arc<ww_self::ApiBundleOwned> {
    let bytes =
        ww_self::compressed::bundle_bytes(&api_impl::WW_SELF_BYTES).expect("the API's own bytes");
    let mut model =
        ww_self::ApiBundleOwned::from_ww_bytes_owned(&bytes).expect("the API's own model");
    let source =
        ww_self::snapshot::decode(job_queue_api::SOURCE_BUNDLE).expect("the API's own bundle");
    let left = ww_self::inline::inline_skipped(&mut model, &|_| Some(&source));
    assert!(
        left.is_empty(),
        "the source bundle defines every type: {left:?}"
    );
    ww_self::generics::prepare(&mut model).expect("the API's own model prepares");
    Arc::new(model)
}
