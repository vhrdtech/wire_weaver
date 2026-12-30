//! The parent: the TV of `mounts_api`, an async `no_alloc` server whose hub slot is a [ModuleSlot]. The test loads
//! and unloads modules through [Control]; the TV applies it at its next poll, as a firmware task would.

use std::sync::{Arc, Mutex};

use tests_common::{TestDevice, TestProcessEventsAsync};
use wire_weaver::prelude::*;
use wire_weaver::ww_api::mount::{MountName, MountPresence};
use ww_client_server::mount::{MountAnswer, MountRequest};
use ww_client_server::{RequestKind, ResourceIndex};
use ww_device::mount::{ModuleCounters, ModuleSlot, ModuleTraits};

use crate::modules::Loaded;

/// The front link's message limit in the tests, and the bytes of a module's events per turn.
pub const MSG: usize = 512;
pub const OUT: usize = 1024;

/// What the test asks of the TV's hub slot, and what the slot reports back.
#[derive(Default)]
pub struct Control {
    /// Loaded at the next poll; `Some(None)` unloads.
    pub next: Option<Option<Loaded>>,
    /// Loaded when the next request that does something arrives, before that request runs: a module replaced while a
    /// request to the one before is on its way.
    pub overtake: Option<Loaded>,
    /// The slot's counters after its last request or poll.
    pub counters: ModuleCounters,
}

pub struct Tv {
    pub hub: Box<ModuleSlot<Loaded, MSG, OUT>>,
    pub control: Arc<Mutex<Control>>,
    pub valid: Vec<UNib32>,
    pub observe: api_impl::ObserveState,
    pub started: std::time::Instant,
}

impl Tv {
    fn load(&mut self, module: Loaded) {
        if let Err((error, _)) = self.hub.load(module) {
            panic!("the test's modules load: {error:?}");
        }
    }

    async fn get_hub_presence(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<MountPresence<'_>, CommonError<'_>> {
        Value(self.hub.presence())
    }

    async fn hub_request(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
        request: MountRequest<'_, '_>,
    ) -> MountAnswer<'_> {
        if !matches!(request.request.kind, RequestKind::Introspect) {
            let module = self.control.lock().unwrap().overtake.take();
            if let Some(module) = module {
                self.load(module);
            }
        }
        // the answer borrows the slot's reply: the counters are read after the module's turn, before it
        let forwarding = self.hub.start_forward(cx, &request).await;
        self.control.lock().unwrap().counters = self.hub.counters();
        self.hub.answer(forwarding)
    }

    fn valid_indices_root_ext(&mut self) -> ValidIndices<'_> {
        ValidIndices::List(RefVec::Slice { slice: &self.valid })
    }

    async fn get_ext_presence(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<MountPresence<'_>, CommonError<'_>> {
        Value(MountPresence::Absent)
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
        _key: MountName<'_>,
    ) -> RpcResult<Option<UNib32>> {
        Ready(None)
    }

    async fn get_ext_key(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<MountName<'_>, CommonError<'_>> {
        Value(MountName(MaxLen::new("").expect("empty fits")))
    }

    async fn mute(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        Ready(())
    }

    fn observe_state(&mut self) -> &mut api_impl::ObserveState {
        &mut self.observe
    }
}

pub mod api_impl {
    wire_weaver::ww_codegen!(
        mounts_api :: Tv for super::Tv,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
        introspect = "no_docs",
        multi_req = true,
        debug_to_file = "../../target/tests_mount_module_tv.rs"
    );
}

impl TestProcessEventsAsync for Tv {
    type Medium = ();

    async fn process_request_from<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        bytes: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl EventOut,
        medium: (),
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, bytes, scratch, out, medium)
            .await
    }

    fn global_into_mount<'b>(
        &self,
        request: &[u8],
        buf: &'b mut [u8],
    ) -> Result<Option<&'b [u8]>, ShrinkWrapError> {
        ModuleTraits::<1>::new()
            .slot(&api_impl::HUB_API_PATH, &self.hub)
            .request_into_mount(request, api_impl::has_global_trait, buf)
    }

    async fn poll(&mut self, out: &mut impl EventOut, _now_ms: u64) {
        let next = self.control.lock().unwrap().next.take();
        match next {
            Some(Some(module)) => self.load(module),
            Some(None) => {
                self.hub.unload();
            }
            None => {}
        }
        self.hub.poll(out).await;
        if self.hub.take_changed() {
            self.mark_changed_hub_presence();
        }
        self.control.lock().unwrap().counters = self.hub.counters();
        let now_us = self.started.elapsed().as_micros() as u64;
        let mut buf = [0u8; 512];
        self.poll_properties(out, (), now_us, &mut buf)
            .await
            .expect("updates sent");
    }
}

/// The TV, its hub slot empty, `ext` with the one empty slot 0.
pub(crate) fn tv(control: Arc<Mutex<Control>>) -> Tv {
    Tv {
        hub: Box::new(ModuleSlot::new()),
        control,
        valid: vec![UNib32(0)],
        observe: api_impl::ObserveState::new(Default::default()),
        started: std::time::Instant::now(),
    }
}

/// The TV on a WebSocket at `listener`, as a task of the caller's `LocalSet`. Its slot starts with `module`: the TV has
/// no turns to load one in until a program connects.
pub fn start_ws(
    listener: std::net::TcpListener,
    control: Arc<Mutex<Control>>,
    module: Loaded,
) -> TestDevice {
    let mut tv = tv(control);
    tv.load(module);
    tests_common::start_device_async_ws_tcp(
        listener,
        tv,
        mounts_api::TV_FULL_GID,
        mounts_api::TV_WIRE_VERSION,
        tests_common::api!(api_impl),
    )
}

/// The TV on a local socket at `socket`, one program at a time.
pub fn start_ipc(socket: &std::path::Path, control: Arc<Mutex<Control>>) -> TestDevice {
    tests_common::start_device_async_ipc(
        socket,
        tv(control),
        mounts_api::TV_FULL_GID,
        mounts_api::TV_WIRE_VERSION,
        tests_common::api!(api_impl),
    )
}

/// The TV behind the traits of `ww_device::Server`, for the tests that build their device's link themselves.
pub struct Served(pub Tv);

impl Served {
    /// The TV's turn between two requests.
    pub async fn turn(&mut self, out: &mut impl EventOut) {
        TestProcessEventsAsync::poll(&mut self.0, out, 0).await;
    }
}

impl wire_weaver::WireWeaverAsyncApiBackend for Served {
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
        self.0
            .process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn global_into_mount<'b>(
        &self,
        request: &[u8],
        buf: &'b mut [u8],
    ) -> Result<Option<&'b [u8]>, ShrinkWrapError> {
        TestProcessEventsAsync::global_into_mount(&self.0, request, buf)
    }

    fn version(&self) -> FullVersion<'_> {
        mounts_api::TV_FULL_GID
    }
}

/// The TV on the in-process UDP link at `path`, its datagrams from the host through `impair`.
pub fn start_udp(
    path: &str,
    control: Arc<Mutex<Control>>,
    impair: tests_common::Impair,
) -> TestDevice {
    tests_common::start_device_async_udp(
        path,
        tv(control),
        mounts_api::TV_FULL_GID,
        mounts_api::TV_WIRE_VERSION,
        tests_common::api!(api_impl),
        impair,
    )
}

/// The TV on the in-process link at `path`.
pub fn start(path: &str, control: Arc<Mutex<Control>>) -> TestDevice {
    let _ = tracing_subscriber::fmt::try_init();
    tests_common::start_device_async(
        path,
        tv(control),
        mounts_api::TV_FULL_GID,
        mounts_api::TV_WIRE_VERSION,
        tests_common::api!(api_impl),
    )
}
