//! The modules a test loads into the TV's hub slot.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use crate::held::HeldModule;
use crate::rig::RigModule;
use crate::staged::Stage;
use wire_weaver::prelude::*;
use wire_weaver::ww_api::mount::{MountName, MountPresence};
use wire_weaver::ww_api::ww_error::CommonErrorOwned;
use ww_client_server::ResourceIndex;
use ww_client_server::mount::{MountAnswer, MountRequest};
use ww_device::mount::flat::Introspections;
use ww_device::mount::{
    Linked, ModelModule, Module, ModuleError, Outbox, PropertyRefusal, PropertyTable,
};

/// The models the modules hand their slot: the API-73 bundles of their roots.
pub mod models {
    pub mod hub {
        wire_weaver::ww_codegen!(mount_backend_api::Hub, bundle = "no_docs");
    }
    pub mod tv {
        wire_weaver::ww_codegen!(mounts_api::Tv, bundle = "no_docs");
    }
    pub mod flows {
        wire_weaver::ww_codegen!(keyed_api::Dissector, bundle = "no_docs");
    }
}

/// What a test tells the hub module, ticks to send on its open stream, and what the module tells back.
#[derive(Default)]
pub struct HubControl {
    pub ticks: Vec<u8>,
    /// The lamp is switched, as somebody at the lamp does.
    pub switch_lamp: bool,
    /// Requests of `hang` the module holds.
    pub hung: usize,
    /// Times the module was told to close `ticks`.
    pub closes: usize,
}

/// The hub of `mount_backend_api` as a module: a blocking `no_alloc` server whose poll sends the ticks the test
/// queued while its stream is open, and the lamp's state to who observes it.
pub struct HubModule {
    pub control: Arc<Mutex<HubControl>>,
    pub lamp_on: bool,
    pub ticking: bool,
    pub observe: hub_impl::ObserveState,
    pub started: std::time::Instant,
}

impl HubModule {
    pub fn new(control: Arc<Mutex<HubControl>>) -> Self {
        HubModule {
            control,
            lamp_on: false,
            ticking: false,
            observe: hub_impl::ObserveState::new(Default::default()),
            started: std::time::Instant::now(),
        }
    }

    fn add(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        a: u32,
        b: u32,
    ) -> RpcResult<u32> {
        Ready(a.wrapping_add(b))
    }

    fn hang(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
        self.control.lock().unwrap().hung += 1;
        Deferred
    }

    fn ticks(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
        self.ticking = true;
        Ready(())
    }

    fn close_ticks(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {
        self.ticking = false;
        self.control.lock().unwrap().closes += 1;
    }

    fn sideband_ticks(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        sideband: ww_client_server::StreamSideband,
    ) -> Option<ww_client_server::StreamSideband> {
        Some(sideband)
    }

    fn stray(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>, _seq: u32) -> RpcResult<()> {
        Deferred
    }

    fn lamp_toggle(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<bool> {
        self.lamp_on = !self.lamp_on;
        self.mark_changed_lamp_on();
        Ready(self.lamp_on)
    }

    fn get_lamp_on(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<bool, CommonError<'_>> {
        Value(self.lamp_on)
    }

    fn observe_state(&mut self) -> &mut hub_impl::ObserveState {
        &mut self.observe
    }
}

pub mod hub_impl {
    wire_weaver::ww_codegen!(
        mount_backend_api :: Hub for super::HubModule,
        server = true, no_alloc = true, use_async = false,
        method_model = "hang=deferred, stray=deferred, _=immediate",
        property_model = "_=get_set",
        introspect = "no_docs",
        debug_to_file = "../../target/tests_mount_module_hub.rs"
    );
}

impl Module for HubModule {
    fn model(&self) -> &[u8] {
        &hub_impl::WW_SELF_BYTES_NO_DOCS
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        self.process_request_bytes(request, reply, events, ())
            .map_err(|_| ModuleError::ReplyTooLong)
    }

    fn poll(&mut self, events: &mut Outbox<'_>) -> Result<(), ModuleError> {
        let (ticks, switch_lamp) = {
            let mut control = self.control.lock().unwrap();
            let switch_lamp = std::mem::take(&mut control.switch_lamp);
            // a tick waits for the stream
            let ticks = self.ticking.then(|| std::mem::take(&mut control.ticks));
            (ticks.unwrap_or_default(), switch_lamp)
        };
        if switch_lamp {
            self.lamp_on = !self.lamp_on;
            self.mark_changed_lamp_on();
        }
        for tick in ticks {
            _ = hub_impl::stream_data_ser().ticks_send_blocking(&[tick], events);
        }
        let now_us = self.started.elapsed().as_micros() as u64;
        let mut buf = [0u8; 64];
        self.poll_properties(events, (), now_us, &mut buf)
            .map_err(|_| ModuleError::Fault)
    }
}

/// A second API for the slot: a TV with nothing mounted, linked as is.
pub struct TvModule {
    pub valid: Vec<UNib32>,
    pub observe: tv_impl::ObserveState,
}

impl TvModule {
    pub fn linked() -> Linked<TvModule> {
        Linked {
            server: TvModule {
                valid: vec![],
                observe: tv_impl::ObserveState::new(Default::default()),
            },
            model: &tv_impl::WW_SELF_BYTES_NO_DOCS,
        }
    }

    fn get_hub_presence(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
    ) -> GetResult<MountPresence<'_>, CommonError<'_>> {
        Value(MountPresence::Absent)
    }

    fn hub_request(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _request: MountRequest<'_, '_>,
    ) -> MountAnswer<'_> {
        MountAnswer::Unavailable
    }

    fn valid_indices_root_ext(&mut self) -> ValidIndices<'_> {
        ValidIndices::List(RefVec::Slice { slice: &self.valid })
    }

    fn get_ext_presence(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<MountPresence<'_>, CommonError<'_>> {
        Value(MountPresence::Absent)
    }

    fn ext_request(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
        _request: MountRequest<'_, '_>,
    ) -> MountAnswer<'_> {
        MountAnswer::Unavailable
    }

    fn ext_index_of(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _key: MountName<'_>,
    ) -> RpcResult<Option<UNib32>> {
        Ready(None)
    }

    fn get_ext_key(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) -> GetResult<MountName<'_>, CommonError<'_>> {
        Value(MountName(MaxLen::new("").expect("empty fits")))
    }

    fn mute(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
        Ready(())
    }

    fn observe_state(&mut self) -> &mut tv_impl::ObserveState {
        &mut self.observe
    }
}

pub mod tv_impl {
    wire_weaver::ww_codegen!(
        mounts_api :: Tv for super::TvModule,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
        property_model = "_=get_set",
        introspect = "no_docs"
    );
}

impl wire_weaver::WireWeaverApiBackend for TvModule {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::BlockingEventQueue<'_>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
    }

    fn version(&self) -> FullVersion<'_> {
        mounts_api::TV_FULL_GID
    }
}

/// A module that misbehaves: garbage and a reply under a seq it wasn't sent with every request, then an answer that
/// doesn't decode; it fails at the request at `[0]` (the hub's `add`).
pub struct Broken;

impl Module for Broken {
    fn model(&self) -> &[u8] {
        &hub_impl::WW_SELF_BYTES_NO_DOCS
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        let request =
            ww_client_server::Request::from_ww_bytes(request).map_err(|_| ModuleError::Fault)?;
        let ww_client_server::PathKind::Absolute { path } = &request.path_kind else {
            return Err(ModuleError::Fault);
        };
        if path.iter().map(|id| id.map(|id| id.get().0)).eq([Ok(0)]) {
            return Err(ModuleError::Fault);
        }
        _ = events.push(&[0xff; 7]);
        let mut stray = [0u8; 16];
        if let Ok(event) =
            ww_client_server::util::ser_value_event(&mut stray, request.seq.0.wrapping_add(1), &[1])
        {
            _ = events.push(event);
        }
        let garbage = reply.get_mut(..3).ok_or(ModuleError::ReplyTooLong)?;
        garbage.copy_from_slice(&[0xff, 0xff, 0xff]);
        Ok(garbage)
    }
}

/// The dissector of `keyed_api` with one flow, at index 0 whatever key it is asked for: answers `flow_keys.index_of` and
/// `flow[0].bytes`, and sends its model; fails at anything else.
#[derive(Default)]
pub struct Flows {
    introspections: Introspections,
}

impl Flows {
    /// Bytes of the flow.
    pub const SEEN: u64 = 7;
}

impl Module for Flows {
    fn model(&self) -> &[u8] {
        &models::flows::DISSECTOR_BUNDLE
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        let request =
            ww_client_server::Request::from_ww_bytes(request).map_err(|_| ModuleError::Fault)?;
        if let ww_client_server::RequestKind::Introspect = request.kind {
            self.introspections.add(request.seq.0);
            self.poll(events)?;
            return Ok(&[]);
        }
        let ww_client_server::PathKind::Absolute { path } = &request.path_kind else {
            return Err(ModuleError::Fault);
        };
        let ids: Vec<u32> = path
            .iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| ModuleError::Fault)?
            .iter()
            .map(|id| id.get().0)
            .collect();
        // ids in the API: `flow[]` 0 with `bytes` 0, `flow_keys` 1 with `index_of` 0
        let value = match ids[..] {
            [1, 0] => Some(UNib32(0)).to_ww_bytes_owned(),
            [0, 0, 0] => Self::SEEN.to_ww_bytes_owned(),
            _ => return Err(ModuleError::Fault),
        };
        let value = value.map_err(|_| ModuleError::Fault)?;
        ww_client_server::util::ser_value_event(reply, request.seq.0, &value)
            .map_err(|_| ModuleError::ReplyTooLong)
    }

    fn poll(&mut self, events: &mut Outbox<'_>) -> Result<(), ModuleError> {
        self.introspections
            .send(&models::flows::DISSECTOR_BUNDLE, events);
        Ok(())
    }
}

/// The values behind a model built at run time from `mount_model_api`'s template, shared with the test.
#[derive(Default)]
pub struct Settings {
    /// The `duty` of the template, by its id 0.
    pub duty: u8,
    /// The `run_time` of the template, by its id 1, in ms.
    pub run_time: u16,
    /// Writes of the template's `start`, id 2.
    pub starts: u32,
    /// Every read and write is refused `Busy`.
    pub busy: bool,
}

/// [Settings] as the table of a [ModelModule]: each value as its type's shrink_wrap bytes.
#[derive(Clone, Default)]
pub struct SettingsTable(pub Arc<Mutex<Settings>>);

type Duty = ww_si::Fixed<ww_si::units::Ratio, ww_si::prefix::Centi, u8, ww_si::Range<0, 100>>;
type RunTime = ww_si::Fixed<ww_si::units::Second, ww_si::prefix::Milli, u16>;

// --8<-- [start:table]
impl PropertyTable for SettingsTable {
    fn read(&self, id: u32, out: &mut Vec<u8>) -> Result<(), PropertyRefusal> {
        let settings = self
            .0
            .lock()
            .expect("a test that panicked holding the settings ends the run");
        if settings.busy {
            return Err(PropertyRefusal::Common(CommonErrorOwned::Busy));
        }
        let bytes = match id {
            0 => Duty::try_new(settings.duty)
                .expect("the table holds a duty in range")
                .to_ww_bytes_owned(),
            1 => RunTime::new(settings.run_time).to_ww_bytes_owned(),
            _ => return Err(PropertyRefusal::Unimplemented),
        };
        out.extend(bytes.expect("a value encodes"));
        Ok(())
    }

    fn write(&mut self, id: u32, value: &[u8]) -> Result<(), PropertyRefusal> {
        let mut settings = self
            .0
            .lock()
            .expect("a test that panicked holding the settings ends the run");
        if settings.busy {
            return Err(PropertyRefusal::Common(CommonErrorOwned::Busy));
        }
        match id {
            0 => {
                let duty = Duty::from_ww_bytes(value).map_err(|_| PropertyRefusal::Undecodable)?;
                settings.duty = duty.get();
            }
            2 => settings.starts += 1,
            _ => return Err(PropertyRefusal::Unimplemented),
        }
        Ok(())
    }
}
// --8<-- [end:table]

/// Every module of the tests, in one slot type.
pub enum Loaded {
    Hub(HubModule),
    Tv(Box<Linked<TvModule>>),
    Broken(Broken),
    Model(Box<ModelModule<SettingsTable>>),
    Registry(Box<ww_registry::FrozenModule>),
    Rig(RigModule),
    Held(HeldModule),
    Flows(Flows),
    Stage(Box<Linked<Stage>>),
    Counted(Box<Counted>),
}

/// A module, and how many requests reached it.
pub struct Counted {
    pub module: Loaded,
    pub requests: Arc<AtomicU32>,
    /// Every request is answered here, with a value this long, in place of the module.
    pub value_len: Option<usize>,
}

impl Module for Counted {
    fn model(&self) -> &[u8] {
        self.module.model()
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        if let Some(len) = self.value_len {
            let seq =
                ww_client_server::Request::peek_seq(request).map_err(|_| ModuleError::Fault)?;
            return ww_client_server::util::ser_value_event(reply, seq, &vec![0; len])
                .map_err(|_| ModuleError::ReplyTooLong);
        }
        self.module.process(request, events, reply)
    }

    fn poll(&mut self, events: &mut Outbox<'_>) -> Result<(), ModuleError> {
        self.module.poll(events)
    }

    fn unsent(&mut self) {
        self.module.unsent();
    }
}

impl Module for Loaded {
    fn model(&self) -> &[u8] {
        match self {
            Loaded::Hub(m) => m.model(),
            Loaded::Tv(m) => m.model(),
            Loaded::Broken(m) => m.model(),
            Loaded::Model(m) => m.model(),
            Loaded::Registry(m) => Module::model(&**m),
            Loaded::Rig(m) => m.model(),
            Loaded::Held(m) => m.model(),
            Loaded::Flows(m) => m.model(),
            Loaded::Stage(m) => m.model(),
            Loaded::Counted(m) => m.model(),
        }
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        match self {
            Loaded::Hub(m) => m.process(request, events, reply),
            Loaded::Tv(m) => m.process(request, events, reply),
            Loaded::Broken(m) => m.process(request, events, reply),
            Loaded::Model(m) => m.process(request, events, reply),
            Loaded::Registry(m) => m.process(request, events, reply),
            Loaded::Rig(m) => m.process(request, events, reply),
            Loaded::Held(m) => m.process(request, events, reply),
            Loaded::Flows(m) => m.process(request, events, reply),
            Loaded::Stage(m) => m.process(request, events, reply),
            Loaded::Counted(m) => m.process(request, events, reply),
        }
    }

    fn poll(&mut self, events: &mut Outbox<'_>) -> Result<(), ModuleError> {
        match self {
            Loaded::Hub(m) => m.poll(events),
            Loaded::Tv(m) => m.poll(events),
            Loaded::Broken(m) => m.poll(events),
            Loaded::Model(m) => m.poll(events),
            Loaded::Registry(m) => m.poll(events),
            Loaded::Rig(m) => m.poll(events),
            Loaded::Held(m) => m.poll(events),
            Loaded::Flows(m) => m.poll(events),
            Loaded::Stage(m) => m.poll(events),
            Loaded::Counted(m) => m.poll(events),
        }
    }

    fn unsent(&mut self) {
        match self {
            Loaded::Hub(m) => m.unsent(),
            Loaded::Tv(m) => m.unsent(),
            Loaded::Broken(m) => m.unsent(),
            Loaded::Model(m) => m.unsent(),
            Loaded::Registry(m) => m.unsent(),
            Loaded::Rig(m) => m.unsent(),
            Loaded::Held(m) => m.unsent(),
            Loaded::Flows(m) => m.unsent(),
            Loaded::Stage(m) => m.unsent(),
            Loaded::Counted(m) => m.unsent(),
        }
    }
}
