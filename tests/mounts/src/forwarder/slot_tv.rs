//! A TV that fills its hub slot from its own program and serves it to clients on the wire: the slot's handler asks a
//! [SlotView] with the request by path (SRV-129).

use super::*;
use wire_weaver::slot::{MountBackend, SlotView};
use ww_client_server::path_op::slot_failure_error;
use ww_client_server::{Error, ErrorKind, util};

const EVENT_LEN_MAX: usize = 512;

pub struct SlotTv {
    hub: Arc<dyn MountBackend>,
    valid: Vec<UNib32>,
    observe: api_impl::ObserveState,
    update_buf: Vec<u8>,
    answer: [u8; EVENT_LEN_MAX],
}

impl SlotTv {
    /// A TV with `hub` in its slot.
    pub fn new(hub: Arc<dyn MountBackend>) -> Self {
        SlotTv {
            hub,
            valid: vec![],
            observe: api_impl::ObserveState::new(Default::default()),
            update_buf: vec![0; EVENT_LEN_MAX],
            answer: [0; EVENT_LEN_MAX],
        }
    }

    async fn get_hub_presence(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<MountPresenceOwned, CommonError<'_>> {
        Value(self.hub.presence())
    }

    async fn hub_request(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
        request: MountRequest<'_, '_>,
    ) -> MountAnswer<'_> {
        let seq = request.request.seq.0;
        let path: Vec<u32> = request.path.iter().map(|id| id.get().0).collect();
        let answer = match request.path_op() {
            Ok(Some(op)) => {
                let view = SlotView::new(self.hub.clone());
                let answer = view.enter(cx.call(), &path, op).await;
                answer.and_then(|answer| answer.into_bytes())
            }
            // the hub tells no model, so an `Introspect` has no answer either
            Ok(None) => {
                let error = Error::new(0, ErrorKind::OperationNotSupported);
                let event = util::ser_err_event(&mut self.answer, seq, error);
                return MountAnswer::Replied(event.expect("an error fits"));
            }
            Err(e) => Err(wire_weaver::call::Error::internal(e)),
        };
        let event = match answer {
            Ok(value) => util::ser_value_event(&mut self.answer, seq, &value),
            Err(error) => {
                let failure = error.into();
                let error = slot_failure_error(0, &failure);
                util::ser_err_event(&mut self.answer, seq, error)
            }
        };
        MountAnswer::Replied(event.expect("the answer fits"))
    }

    fn valid_indices_root_ext(&mut self) -> ValidIndices<'_> {
        ValidIndices::List(RefVec::Slice { slice: &self.valid })
    }

    async fn get_ext_presence(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<MountPresenceOwned, CommonError<'_>> {
        Value(MountPresenceOwned::Absent)
    }

    async fn ext_request(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _index_chain: [ResourceIndex; 1],
        _request: MountRequest<'_, '_>,
    ) -> MountAnswer<'_> {
        MountAnswer::Unavailable
    }

    async fn ext_index_of(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _key: MountNameOwned,
    ) -> RpcResult<Option<UNib32>> {
        Ready(None)
    }

    async fn get_ext_key(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<MountNameOwned, CommonError<'_>> {
        Value(MountNameOwned(
            MaxLen::new(String::new()).expect("empty fits"),
        ))
    }

    async fn mute(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        Ready(())
    }

    fn observe_state(&mut self) -> &mut api_impl::ObserveState {
        &mut self.observe
    }
}

backend_entries!(SlotTv, mounts_api::TV_FULL_GID);

impl wire_weaver_server::Backend for SlotTv {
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
        let mut buf = std::mem::take(&mut self.update_buf);
        let _ = self
            .poll_properties(out, medium, now.as_micros(), &mut buf)
            .await;
        self.update_buf = buf;
    }
}

pub mod api_impl {
    wire_weaver::ww_codegen!(
        mounts_api :: Tv for super::SlotTv,
        server = true, no_alloc = false, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
        introspect = "no_docs",
    );
}
