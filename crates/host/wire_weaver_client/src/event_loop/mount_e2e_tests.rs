//! A view of a mount slot (SRV-129) through the host's event loop against a hand-written device whose slot counts its
//! loads and refuses a request built for another API, as a slot does: what the tags of each request are, that a refused
//! one is never sent again, that the view learns the API anew, and what becomes of staged values. The device logs every
//! request below the slot's `api` and can hold one back, to take it later.

use std::collections::{BTreeMap, VecDeque};
use std::pin::pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use wire_weaver::by_path::{ByPath, PathAnswer, PathOp};
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrapOwned, Error as ShrinkWrapError, RefVec, SerializeShrinkWrap,
    SerializeShrinkWrapOwned, UNib32, UVlq32,
};
use wire_weaver::slot::MountChanged;
use wire_weaver::ww_api::mount::{LoadCount, MountPresence, MountPresenceOwned};
use wire_weaver::{CallContext, WireWeaverAsyncApiBackend};
use ww_client_server::extended::ExtendedKindOwned;
use ww_client_server::mount::ApiTag;
use ww_client_server::observe::{Budget, ObserveGranted, ObserveRefused};
use ww_client_server::util::{
    ser_err_event, ser_stream_data_bytes_event, ser_stream_sideband_event, ser_value_event,
};
use ww_client_server::{
    Error as WwError, ErrorKind, ErrorKindOwned, Event, EventKind, PathKind, PathKindOwned,
    RequestKindOwned, RequestOwned, ResourceIndex, StreamSideband,
};
use ww_device::{LinkConfig, LinkEvent};
use ww_numeric::NumericValue;
use ww_self::{ApiBundleOwned, ValueOwned};
use ww_version::{
    ApiHashOwned, ApiHashPair, ApiHashPairOwned, CompactVersion, FullVersion, FullVersionOwned,
    GlobalTypeId, Version, VersionOwned,
};

use super::device_e2e_tests::{
    DevSink, DevSource, HostRx, HostTx, PACKET, Packet, PipeTransport, RxFramer, TokioClock,
    TxFramer, WIRE,
};
use crate::client::inner_views::InnerViews;
use crate::client::introspect::ApiOf;
use crate::client::prepared_connection::learn_mounted;
use crate::config::IntrospectBundle;
use crate::event_loop::command::{Command, EventLoopResidual};
use crate::event_loop::transport::Opened as TransportOpened;
use crate::locked::Locked;
use crate::observe::on_change;
use crate::{Commander, DynResource, Error, MountView, Priority};

/// The slot in the device's API; its `presence` and `api` below it.
const SLOT: u32 = 0;
const PRESENCE: u32 = 0;
const API: u32 = 1;

/// `add` of the first module, `erase` of the second one: the same id.
const FIRST: u32 = 0;
/// `level` of the first module, staged.
const LEVEL: u32 = 1;
/// `on` of the first module, observed.
const ON: u32 = 2;

/// The slot in the mounted API of [RACK].
const BAY: u32 = 1;

const LAMP: &str = "#[ww_api_root]\n#[effect(edit)]\npub trait Lamp {\n    fn add(a: u8) -> u8;\n    #[staged]\n    \
                    property!(rw level: u8);\n    property!(ro+observe on: bool);\n}";
const DISK: &str =
    "#[ww_api_root]\n#[effect(edit)]\npub trait Disk {\n    fn erase(a: u8) -> u8;\n}";

const RACK: &str = "#[ww_api_root]\n#[effect(edit)]\npub trait Rack {\n    fn add(a: u8) -> u8;\n    mount!(bay);\n}";
/// The same slot in another API.
const WIDE_RACK: &str = "#[ww_api_root]\n#[effect(edit)]\npub trait Rack {\n    fn add(a: u8) -> u8;\n    mount!(bay);\n    \
                         fn more() -> u8;\n}";
/// [LAMP] with one method more: what the lamp has holds in it.
const WIDE_LAMP: &str = "#[ww_api_root]\n#[effect(edit)]\npub trait Lamp {\n    fn add(a: u8) -> u8;\n    #[staged]\n    \
                         property!(rw level: u8);\n    property!(ro+observe on: bool);\n    fn more() -> u8;\n}";
/// The device's own API, which it doesn't tell: a test that needs it gives it to the client.
const FRONT: &str = "#[ww_api_root]\npub trait Front {\n    mount!(slot);\n}";

/// An API as the slot serves it.
#[derive(Clone)]
struct Module {
    crate_id: &'static str,
    introspection: Vec<u8>,
    hash: ApiHashPairOwned,
    /// What is in its slot [BAY], which counts its loads: always the first one, [BAY_LOAD].
    bay: Option<Box<Module>>,
}

const BAY_LOAD: u8 = 7;

impl Module {
    fn new(crate_id: &'static str, source: &str) -> Self {
        static MADE: AtomicU32 = AtomicU32::new(0);
        // its own directory for each: the tests may share a process
        let name = format!("mounted_{}", MADE.fetch_add(1, Ordering::Relaxed));
        let bundle = crate::compat::tests::bundle(&name, "0.1.0", source);
        Self::of(crate_id, &bundle)
    }

    /// Of an API with mount slots, whose presence type is in `ww_api`.
    fn with_slots(crate_id: &'static str, source: &str) -> Self {
        let ww_api = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../model/ww_api");
        let ww_api = format!("ww_api = {{ path = {:?} }}", ww_api.canonicalize().unwrap());
        let bundle = crate::compat::tests::bundle_with(crate_id, "0.1.0", source, &ww_api);
        Self::of(crate_id, &bundle)
    }

    fn of(crate_id: &'static str, bundle: &ApiBundleOwned) -> Self {
        let introspection = bundle.to_ww_bytes_owned().unwrap();
        let hash = ApiHashOwned {
            hash: ww_self::hash::api_hash(&introspection).to_vec(),
        };
        Module {
            crate_id,
            introspection,
            hash: ApiHashPairOwned {
                no_docs: hash.clone(),
                with_docs: hash,
            },
            bay: None,
        }
    }

    fn lamp() -> Self {
        Self::new("lamp", LAMP)
    }

    fn disk() -> Self {
        Self::new("disk", DISK)
    }

    fn rack() -> Self {
        let mut rack = Self::with_slots("rack", RACK);
        rack.bay = Some(Box::new(Self::lamp()));
        rack
    }

    fn wide_rack() -> Self {
        let mut rack = Self::with_slots("wide_rack", WIDE_RACK);
        rack.bay = Some(Box::new(Self::lamp()));
        rack
    }

    fn presence(&self, load: Option<u8>) -> MountPresenceOwned {
        MountPresenceOwned::Up {
            api: FullVersionOwned::new(self.crate_id.into(), VersionOwned::new(0, 1, 0)),
            hash: self.hash.clone(),
            wire: None,
            load: load.map(LoadCount),
        }
    }

    /// The events that answer an `Introspect` at `path`.
    fn introspection(&self, path: &[ResourceIndex]) -> Vec<Vec<u8>> {
        let chunks = self.introspection.chunks(128);
        let mut events: Vec<Vec<u8>> = chunks
            .map(|chunk| {
                let mut buf = [0u8; 256];
                ser_stream_data_bytes_event(&mut buf, 0, path, chunk)
                    .unwrap()
                    .to_vec()
            })
            .collect();
        let mut buf = [0u8; 64];
        let close = ser_stream_sideband_event(&mut buf, 0, path, StreamSideband::Close).unwrap();
        events.push(close.to_vec());
        events
    }

    fn tag(&self) -> ApiTag {
        ApiTag::of_owned(&self.hash).unwrap()
    }
}

/// A request below the slot's `api`.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    path: Vec<u32>,
    tags: Vec<ApiTag>,
    /// The module ran it, else the slot refused it.
    ran: bool,
    /// The bytes of a call or a write.
    data: Vec<u8>,
}

struct Slot {
    module: Module,
    /// `None`: a slot that doesn't count its loads, and takes no tags.
    load: Option<u8>,
    seen: Vec<Seen>,
    /// Requests at this path are held back.
    hold: Option<Vec<u32>>,
    late: VecDeque<Vec<u8>>,
    /// The module can't commit: its handler fails.
    commit_fails: bool,
    /// The module refuses each write.
    write_fails: bool,
    /// The device is of a build that doesn't know `ExtendedKind::InLoad`.
    knows_no_loads: bool,
    /// The slot can't tell its presence: its handler fails.
    presence_fails: bool,
}

impl Slot {
    fn presence(&self) -> MountPresenceOwned {
        self.module.presence(self.load)
    }

    /// The events that answer the request in `data`, none for one held back.
    fn take(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        let request = RequestOwned::from_ww_bytes_owned(data).unwrap();
        let PathKindOwned::Absolute { path } = &request.path_kind else {
            panic!("a view's paths are absolute");
        };
        let ids: Vec<u32> = path.iter().map(|id| id.get().0).collect();
        if self.hold.as_ref() == Some(&ids) {
            self.late.push_back(data.to_vec());
            return vec![];
        }
        let seq = request.seq.0;
        let (tags, loads, kind) = opened(request.kind);
        match (&ids[..], kind) {
            ([SLOT, PRESENCE], RequestKindOwned::Read) if self.presence_fails => {
                vec![failed(seq, ErrorKind::Internal)]
            }
            ([SLOT, PRESENCE], RequestKindOwned::Read) => {
                assert!(tags.is_empty(), "the slot's own items carry no tag of it");
                vec![value(seq, &self.presence().to_ww_bytes_owned().unwrap())]
            }
            ([SLOT], RequestKindOwned::Observe { cfg }) => {
                assert!(tags.is_empty(), "the slot's own items carry no tag of it");
                vec![granted(seq, &cfg.entries)]
            }
            ([SLOT, API], RequestKindOwned::Introspect) => {
                assert!(tags.is_empty(), "an API is asked for without knowing it");
                self.module.introspection(path)
            }
            ([SLOT, API, below @ ..], kind) => {
                let mut expected = Vec::from_iter(self.load.map(|_| self.module.tag()));
                let mut expected_loads = Vec::from_iter(self.load);
                if let Some(bay) = &self.module.bay {
                    match (below, &kind) {
                        ([BAY, PRESENCE], RequestKindOwned::Read) if tags == expected => {
                            let presence = bay.presence(Some(BAY_LOAD));
                            return vec![value(seq, &presence.to_ww_bytes_owned().unwrap())];
                        }
                        // without the bay's own tag, as at the slot
                        ([BAY, API], RequestKindOwned::Introspect) if tags == expected => {
                            return bay.introspection(path);
                        }
                        ([BAY, API, ..], _) => {
                            expected.push(bay.tag());
                            expected_loads.push(BAY_LOAD);
                        }
                        _ => {}
                    }
                }
                if !matches!(kind, RequestKindOwned::Commit) {
                    // only a commit names loads
                    expected_loads.clear();
                }
                let is_unknown = self.knows_no_loads && !loads.is_empty();
                let ran = tags == expected && loads == expected_loads && !is_unknown;
                let data = match &kind {
                    RequestKindOwned::Call { args } => args.0.clone(),
                    RequestKindOwned::Write { data } => data.0.clone(),
                    _ => vec![],
                };
                self.seen.push(Seen {
                    path: below.to_vec(),
                    tags,
                    ran,
                    data: data.clone(),
                });
                if seq == 0 {
                    // nobody waits for an answer
                    return vec![];
                }
                vec![match kind {
                    _ if is_unknown => failed(seq, ErrorKind::OperationNotSupported),
                    _ if !ran => failed(seq, ErrorKind::MountChanged),
                    RequestKindOwned::Commit if self.commit_fails => {
                        failed(seq, ErrorKind::Unavailable)
                    }
                    RequestKindOwned::Write { .. } if self.write_fails => {
                        failed(seq, ErrorKind::Unavailable)
                    }
                    RequestKindOwned::Call { .. } => value(seq, &data),
                    RequestKindOwned::Observe { cfg } => granted(seq, &cfg.entries),
                    RequestKindOwned::Write { .. } | RequestKindOwned::Commit => written(seq),
                    other => panic!("not asked by these tests: {other:?}"),
                }]
            }
            (ids, kind) => panic!("nothing at {ids:?} for {kind:?}"),
        }
    }
}

/// The tags around a request's kind and the loads right inside of them, the outermost first, and the kind inside.
fn opened(mut kind: RequestKindOwned) -> (Vec<ApiTag>, Vec<u8>, RequestKindOwned) {
    let (mut tags, mut loads) = (vec![], vec![]);
    while let RequestKindOwned::Extended { op } = kind {
        kind = match *op {
            ExtendedKindOwned::InMount { api, kind } => {
                tags.push(api);
                *kind
            }
            ExtendedKindOwned::InLoad { load, kind } => {
                loads.push(load.0);
                assert_eq!(
                    loads.len(),
                    tags.len(),
                    "a load is inside of its slot's tag"
                );
                *kind
            }
            other => panic!("these tests hold nothing: {other:?}"),
        };
    }
    (tags, loads, kind)
}

fn value(seq: u32, data: &[u8]) -> Vec<u8> {
    let mut buf = [0u8; 256];
    ser_value_event(&mut buf, seq, data).unwrap().to_vec()
}

fn failed(seq: u32, kind: ErrorKind<'_>) -> Vec<u8> {
    let mut buf = [0u8; 64];
    let error = WwError::new(0, kind);
    ser_err_event(&mut buf, seq, error).unwrap().to_vec()
}

fn written(seq: u32) -> Vec<u8> {
    let mut buf = [0u8; 64];
    let event = Event {
        seq: UVlq32(seq),
        result: Ok(EventKind::Written),
    };
    event.to_ww_bytes(&mut buf).unwrap().to_vec()
}

fn granted(seq: u32, entries: &[ww_client_server::observe::ObserveEntry]) -> Vec<u8> {
    let mut buf = [0u8; 128];
    let granted = ObserveGranted {
        entries: RefVec::Slice { slice: entries },
        refused: RefVec::Slice {
            slice: &[] as &[ObserveRefused],
        },
        budget: Budget::new(UNib32(1_000)),
    };
    value(seq, granted.to_ww_bytes(&mut buf).unwrap())
}

/// The slot's level in an update.
#[wire_weaver::shrink_wrap::derive_shrink_wrap(sparse, owned, derive(Debug))]
struct SlotLevel<'i> {
    #[slot = 0]
    presence: Option<MountPresence<'i>>,
}

/// The device's program: the slot, and the way out for its events.
struct Dev {
    slot: Arc<Mutex<Slot>>,
    events: mpsc::UnboundedSender<Vec<u8>>,
}

impl WireWeaverAsyncApiBackend for Dev {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        _origin: &wire_weaver::CallContext,
        _out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        _medium: (),
        data: &[u8],
        _scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        for event in self.slot.locked().take(data) {
            _ = self.events.send(event);
        }
        Ok(&[])
    }

    fn version(&self) -> FullVersion<'_> {
        FullVersion::new("test_api", Version::new(0, 3, 1))
    }
}

async fn run_device(
    mut dev: Dev,
    mut events: mpsc::UnboundedReceiver<Vec<u8>>,
    to_host: mpsc::Sender<Packet>,
    from_host: mpsc::Receiver<Packet>,
) {
    let mut tx_frame = [0u8; PACKET];
    let mut rx = ww_device::RxBuffer::<{ 2 * PACKET }, 1024>::new();
    let mut scratch = [0u8; 512];
    let mut event_scratch = [0u8; 512];
    let config = LinkConfig::new(
        FullVersion::new("test_api", Version::new(0, 3, 1)),
        WIRE,
        ApiHashPair::empty(),
        Default::default(),
        CompactVersion::new(GlobalTypeId::new(513), 0, 2, 0),
    );
    let mut server = ww_device::Server::new(
        config,
        ww_device::FramedTx::new(DevSink(to_host), &mut tx_frame),
        ww_device::FramedRx::new(DevSource(from_host), rx.assembly_buf(PACKET)),
        TokioClock(tokio::time::Instant::now()),
        &mut scratch,
        &mut event_scratch,
    );
    loop {
        tokio::select! {
            ready = server.wait() => {
                let done = server.handle(ready, &mut dev).await;
                if let Some(LinkEvent::Down(_)) = done.map(|e| e.event) {
                    return;
                }
            }
            Some(event) = events.recv() => server.send(&event).await.unwrap(),
        }
    }
}

struct Bench {
    cmd: Commander,
    cmd_tx: mpsc::Sender<Command>,
    slot: Arc<Mutex<Slot>>,
    events: mpsc::UnboundedSender<Vec<u8>>,
    residual: oneshot::Receiver<EventLoopResidual>,
}

/// A device with `module` in its slot, whose client has `max_seq` requests in flight at most.
async fn bench(module: Module, load: Option<u8>, max_seq: u32) -> Bench {
    let slot = Arc::new(Mutex::new(Slot {
        module,
        load,
        seen: vec![],
        hold: None,
        late: VecDeque::new(),
        commit_fails: false,
        write_fails: false,
        knows_no_loads: false,
        presence_fails: false,
    }));
    let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(64);
    let mut cmd = Commander::new(cmd_tx.clone());
    cmd.resolver = crate::test_resolver();
    let (events, residual) = connect(&slot, &cmd, &cmd_tx, cmd_rx, max_seq).await;
    Bench {
        cmd,
        cmd_tx,
        slot,
        events,
        residual,
    }
}

/// Starts a device with `slot` and an event loop on `cmd_rx` that connects to it. The way out for the device's events,
/// and what is left of the event loop once it ends.
async fn connect(
    slot: &Arc<Mutex<Slot>>,
    cmd: &Commander,
    cmd_tx: &mpsc::Sender<Command>,
    cmd_rx: mpsc::Receiver<Command>,
    max_seq: u32,
) -> (
    mpsc::UnboundedSender<Vec<u8>>,
    oneshot::Receiver<EventLoopResidual>,
) {
    let (events, events_rx) = mpsc::unbounded_channel();
    let (host_to_dev_tx, host_to_dev_rx) = mpsc::channel::<Packet>(4);
    let (dev_to_host_tx, dev_to_host_rx) = mpsc::channel::<Packet>(64);
    let dev = Dev {
        slot: slot.clone(),
        events: events.clone(),
    };
    tokio::spawn(run_device(dev, events_rx, dev_to_host_tx, host_to_dev_rx));
    tokio::spawn(crate::event_loop::core::worker(
        cmd_rx,
        PipeTransport(Some(TransportOpened {
            tx: HostTx {
                framer: TxFramer::new(PACKET),
                packets: host_to_dev_tx,
            },
            rx: HostRx {
                framer: RxFramer::new(crate::DEFAULT_MAX_MESSAGE_LEN + PACKET),
                packets: dev_to_host_rx,
            },
        })),
    ));
    let (connected_tx, connected_rx) = oneshot::channel();
    let (residual_tx, residual) = oneshot::channel();
    let holds = Command::Holds(cmd.holds.clone());
    cmd_tx.send(holds).await.unwrap();
    cmd_tx
        .send(Command::Connect {
            handle: Box::new(()),
            max_seq,
            max_message_len: crate::DEFAULT_MAX_MESSAGE_LEN as u32,
            link_setup_timeout_ms: None,
            tap: None,
            client_meta: None,
            client_version: Box::new(crate::ClientApi::generated(
                FullVersionOwned::new("test_api".into(), VersionOwned::new(0, 3, 0)),
                WIRE,
            )),
            keep_streams_on_loss: false,
            peer_timeout: Some(ww_client_core::PEER_TIMEOUT),
            connected_tx: Some(connected_tx),
            failed_tx: Some(residual_tx),
        })
        .await
        .unwrap();
    let info = connected_rx.await.unwrap();
    cmd.with_facts(|f| f.connected_device = info.result.expect("connected"));
    (events, residual)
}

impl Bench {
    /// The link goes and comes back, with the same slot behind it.
    async fn reconnect(&mut self) {
        self.cmd.disconnect().keep_streams().await.unwrap();
        let residual = (&mut self.residual).await.unwrap();
        let max_seq = crate::DEFAULT_MAX_SEQ;
        let link = connect(
            &self.slot,
            &self.cmd,
            &self.cmd_tx,
            residual.cmd_rx,
            max_seq,
        );
        (self.events, self.residual) = link.await;
        self.cmd.resume_streams().await.unwrap();
    }

    async fn view(&self) -> Result<MountView, Error> {
        let slot = path(&[SLOT]);
        self.cmd.mount_slot(PathKind::absolute(&slot))?.view().await
    }

    /// The client knows the device's own API from now on.
    fn know_front(&self) {
        let front = Module::with_slots("front", FRONT);
        let sent = ApiBundleOwned::from_ww_bytes_owned(&front.introspection).unwrap();
        let whose = ApiOf::Device { client: None };
        let api = IntrospectBundle::from_sent(sent, front.hash, 0, crate::test_resolver(), whose);
        self.cmd.set_device_introspect(api.unwrap());
    }

    /// Another module, of the same API or another one, without a word to observers.
    fn load(&self, module: Module) {
        let mut slot = self.slot.locked();
        slot.module = module;
        slot.load = slot.load.map(|load| load.wrapping_add(1));
    }

    /// Observers of the slot get its presence.
    fn announce(&self) {
        let presence = Some(self.slot.locked().presence());
        let data = SlotLevelOwned { presence }.to_ww_bytes_owned().unwrap();
        let level = path(&[SLOT]);
        let mut buf = [0u8; 256];
        let update = Event {
            seq: UVlq32(0),
            result: Ok(EventKind::PropertyUpdate {
                path: RefVec::Slice { slice: &level },
                t: None,
                missed: None,
                sample_times: None,
                data: TailBytes(&data),
            }),
        };
        let update = update.to_ww_bytes(&mut buf).unwrap().to_vec();
        self.events.send(update).unwrap();
    }

    fn hold(&self, ids: &[u32]) {
        self.slot.locked().hold = Some(ids.to_vec());
    }

    /// Waits until the device got a request it holds back.
    async fn held(&self) {
        while self.slot.locked().late.is_empty() {
            tokio::task::yield_now().await;
        }
    }

    /// The device takes what it held back, and holds back nothing more.
    fn release(&self) {
        self.answer(self.run_held());
    }

    /// [Self::release] without the answers, which are still under way.
    fn run_held(&self) -> Vec<Vec<u8>> {
        let mut slot = self.slot.locked();
        slot.hold = None;
        let mut answers = vec![];
        while let Some(request) = slot.late.pop_front() {
            answers.extend(slot.take(&request));
        }
        answers
    }

    fn answer(&self, answers: Vec<Vec<u8>>) {
        for answer in answers {
            self.events.send(answer).unwrap();
        }
    }

    /// What the device holds back is lost with the link, and it holds back nothing more.
    fn lose_held(&self) {
        let mut slot = self.slot.locked();
        slot.hold = None;
        slot.late.clear();
    }

    /// A commit of the whole mounted API in `cmd`, whose path from the device is `ids`, that the device got but holds
    /// back.
    async fn held_commit(
        &self,
        cmd: &Commander,
        ids: &[u32],
    ) -> tokio::task::JoinHandle<Result<(), Error>> {
        self.hold(ids);
        let cmd = cmd.clone();
        let committed = tokio::spawn(async move { commit(&cmd).await });
        self.held().await;
        committed
    }

    fn seen(&self) -> Vec<Seen> {
        self.slot.locked().seen.clone()
    }

    fn seen_at(&self, id: u32) -> Vec<Seen> {
        let mut seen = self.seen();
        seen.retain(|s| s.path == [id]);
        seen
    }
}

fn path(ids: &[u32]) -> Vec<ResourceIndex> {
    ids.iter()
        .map(|id| ResourceIndex::new(UNib32(*id)))
        .collect()
}

/// Calls the method with id 0 of the mounted API, whichever that is.
async fn call(cmd: &Commander, arg: u8) -> Result<u8, Error> {
    call_at(cmd, &[FIRST], arg).await
}

/// Calls the method at `ids`, a path in the API of `cmd`.
async fn call_at(cmd: &Commander, ids: &[u32], arg: u8) -> Result<u8, Error> {
    let first = path(ids);
    cmd.prepare_call::<u8, Error>(PathKind::absolute(&first), Ok(vec![arg]), "first")
        .call()
        .await
}

async fn write_level(cmd: &Commander, level: u8) -> Result<(), Error> {
    let id = path(&[LEVEL]);
    cmd.prepare_write::<Error>(PathKind::absolute(&id), Ok(vec![level]), "level")
        .write()
        .await
}

async fn commit(cmd: &Commander) -> Result<(), Error> {
    cmd.prepare_commit(PathKind::absolute(&[])).commit().await
}

/// Waits until the view handled the module `crate_id` of the slot's load `load`.
async fn handled(view: &MountView, crate_id: &str, load: Option<u8>) {
    let mut status: watch::Receiver<MountPresenceOwned> = view.status();
    let is_it = |presence: &MountPresenceOwned| {
        matches!(presence, MountPresenceOwned::Up { api, load: at, .. }
            if api.crate_id == crate_id && *at == load.map(LoadCount))
    };
    tokio::time::timeout(Duration::from_secs(10), status.wait_for(is_it))
        .await
        .expect("the view handles the module")
        .expect("the view follows its slot");
}

/// The API that [Error::MountChanged] of [SLOT] names, `None` for one not known yet.
#[track_caller]
fn changed<T: std::fmt::Debug>(result: Result<T, Error>) -> Option<String> {
    match result {
        Err(Error::MountChanged { slot, now }) => {
            assert_eq!(slot, [SLOT]);
            now.map(|now| now.crate_id.clone())
        }
        other => panic!("not refused: {other:?}"),
    }
}

/// Requests carry the tag of the API they were built for. The slot refuses one after an unannounced change of its
/// module: it is an error, never sent again, and the view learns the new API by itself.
#[tokio::test]
async fn a_refused_request_is_an_error_and_never_sent_again() {
    let (lamp, disk) = (Module::lamp(), Module::disk());
    let b = bench(lamp.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    assert_eq!(call(view.commander(), 1).await.unwrap(), 1);

    b.load(disk.clone());
    assert_eq!(changed(call(view.commander(), 2).await), None);
    handled(&view, "disk", Some(2)).await;
    assert_eq!(call(view.commander(), 3).await.unwrap(), 3);

    let seen = |tag, ran, arg| Seen {
        path: vec![FIRST],
        tags: vec![tag],
        ran,
        data: vec![arg],
    };
    assert_eq!(
        b.seen(),
        [
            seen(lamp.tag(), true, 1),
            seen(lamp.tag(), false, 2),
            seen(disk.tag(), true, 3),
        ]
    );
}

/// The slot that [Error::NeedsMountView] names.
#[track_caller]
fn needs_view<T: std::fmt::Debug>(result: Result<T, Error>) -> Vec<u32> {
    match result {
        Err(Error::NeedsMountView { slot }) => slot,
        other => panic!("no slot is named: {other:?}"),
    }
}

/// A path through the mounted API into a slot of it carries the tag of the mounted API alone, and the inner slot
/// refuses it. The error names that slot, and the view goes on at once: its own API is the one it knows.
#[tokio::test]
async fn a_slot_further_in_is_named_and_the_view_goes_on() {
    let rack = Module::rack();
    let b = bench(rack.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    let cmd = view.commander();
    for arg in [1, 2] {
        let inside = call_at(cmd, &[BAY, API, FIRST], arg).await;
        assert_eq!(needs_view(inside), [SLOT, API, BAY]);
        assert_eq!(call(cmd, arg).await.unwrap(), arg);
    }
    let inside = b.seen().into_iter().filter(|s| s.path[0] == BAY);
    let tags: Vec<_> = inside.map(|s| s.tags).collect();
    assert_eq!(tags, [[rack.tag()], [rack.tag()]], "each sent once");

    // the view's own slot is still told from it
    b.load(Module::lamp());
    assert_eq!(changed(call(cmd, 3).await), None);
    handled(&view, "lamp", Some(2)).await;
}

/// A view of the slot in the module of [SLOT]; the view it is made through is dropped.
async fn bay_view(b: &Bench) -> MountView {
    let rack = b.view().await.unwrap();
    let bay = path(&[BAY]);
    let slot = rack.commander().mount_slot(PathKind::absolute(&bay));
    slot.unwrap().view().await.unwrap()
}

/// Waits until the level [ON] in the bay is observed with `tags` for the `nth` time.
async fn observed_in_bay(b: &Bench, tags: &[ApiTag], nth: usize) {
    let is_it = |s: &&Seen| s.path == [BAY, API] && s.ran && s.tags == tags;
    let observed = async {
        while b.seen().iter().filter(is_it).count() < nth {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), observed)
        .await
        .expect("the level is observed again");
}

/// A view inside a view: its requests carry the tags of both slots, and it goes on when the module around it is
/// replaced, though its own API and load stay as they are. What it observed is opened again in the new module.
#[tokio::test]
async fn a_slot_in_a_slot_follows_both() {
    let (rack, wide) = (Module::rack(), Module::wide_rack());
    let lamp = rack.bay.as_ref().unwrap().tag();
    let b = bench(rack.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = bay_view(&b).await;
    assert_eq!(view.slot_path(), path(&[SLOT, API, BAY]));
    let cmd = view.commander();
    assert_eq!(cmd.device_api_info().user_api_version.crate_id, "lamp");
    assert_eq!(call(cmd, 1).await.unwrap(), 1);
    let root = DynResource::root(cmd.device_introspect().unwrap().api_bundle);
    let _on = root
        .observe(cmd, BTreeMap::from([(ON, on_change(Duration::ZERO))]))
        .await
        .unwrap();
    observed_in_bay(&b, &[rack.tag(), lamp], 1).await;

    // the same API around it: another instance all the same
    b.load(rack.clone());
    b.announce();
    observed_in_bay(&b, &[rack.tag(), lamp], 2).await;
    assert_eq!(call(cmd, 2).await.unwrap(), 2);

    // another API around it, which has the slot too
    b.load(wide.clone());
    b.announce();
    observed_in_bay(&b, &[wide.tag(), lamp], 1).await;
    assert_eq!(call(cmd, 3).await.unwrap(), 3);
    handled(&view, "lamp", Some(BAY_LOAD)).await;
}

/// A module without the slot takes the view of it away: the view ends, and its requests fail here.
#[tokio::test]
async fn a_view_ends_with_the_slot_it_is_in() {
    let b = bench(Module::rack(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = bay_view(&b).await;
    let mut status = view.status();
    b.load(Module::disk());
    b.announce();
    let ended = async { while status.changed().await.is_ok() {} };
    tokio::time::timeout(Duration::from_secs(10), ended)
        .await
        .expect("the view stops following");
    let refused = call(view.commander(), 1).await;
    assert_eq!(changed(refused).as_deref(), Some("disk"));
    let sent = b.seen().iter().any(|s| s.path == [BAY, API, FIRST]);
    assert!(!sent, "it wasn't sent");
}

/// The same from the device's own API, whose requests carry no tag. A client that doesn't know that API gets the
/// device's error.
#[tokio::test]
async fn a_slot_asked_without_a_view_is_named() {
    let b = bench(Module::lamp(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let into_slot = [SLOT, API, FIRST];
    let unknown = call_at(&b.cmd, &into_slot, 1).await;
    assert!(
        matches!(&unknown, Err(Error::RemoteError(e)) if matches!(e.kind, ErrorKindOwned::MountChanged)),
        "{unknown:?}"
    );

    b.know_front();
    assert_eq!(needs_view(call_at(&b.cmd, &into_slot, 2).await), [SLOT]);

    // a slot that doesn't count its loads takes it, as ever
    b.slot.locked().load = None;
    assert_eq!(call_at(&b.cmd, &into_slot, 3).await.unwrap(), 3);
}

/// Requests by path share the kept view of a slot. One for an API that isn't there leaves it to the others; one for an
/// API that the kept view hasn't learned yet puts a new view in its place.
#[tokio::test]
async fn a_request_for_an_absent_api_leaves_the_kept_view() {
    let (lamp, disk) = (Module::lamp(), Module::disk());
    let b = bench(lamp.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    b.know_front();
    let ask = async |module: &Module, arg: u8| {
        let op = PathOp::Call(vec![arg]).in_mount(module.tag());
        let cx = CallContext::default();
        b.cmd.request(&cx, &[SLOT, API, FIRST], op).await
    };
    let kept = async || InnerViews::view(&b.cmd, &[SLOT]).await.unwrap().status();
    let answer = ask(&lamp, 1).await.unwrap();
    assert!(matches!(answer, PathAnswer::Bytes(bytes) if bytes == [1]));
    let first = kept().await;

    let refused = ask(&disk, 2).await.unwrap_err();
    let changed = MountChanged::new(Some(disk.tag()), Some(lamp.tag()));
    assert_eq!(MountChanged::of(&refused), Some(&changed));
    assert!(first.same_channel(&kept().await), "the same view");

    b.load(disk.clone());
    let answer = ask(&disk, 3).await.unwrap();
    assert!(matches!(answer, PathAnswer::Bytes(bytes) if bytes == [3]));
    assert!(!first.same_channel(&kept().await), "the one that knows it");
}

/// From a refusal until the new API is known, the view refuses calls itself.
#[tokio::test]
async fn calls_are_refused_here_while_the_view_learns() {
    let b = bench(Module::lamp(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    b.load(Module::disk());
    b.hold(&[SLOT, PRESENCE]);
    assert_eq!(changed(call(view.commander(), 1).await), None);
    b.held().await;
    let before = b.seen();
    assert_eq!(changed(call(view.commander(), 2).await), None);
    assert_eq!(changed(write_level(view.commander(), 2).await), None);
    assert_eq!(b.seen(), before, "neither reached the device");

    b.release();
    handled(&view, "disk", Some(2)).await;
    assert_eq!(call(view.commander(), 3).await.unwrap(), 3);
}

/// A request that arrives after the view learned the new API, and after a new request ran there, is refused all the
/// same: `add` never becomes `erase`.
#[tokio::test]
async fn a_late_request_doesnt_run_in_the_new_module() {
    let (lamp, disk) = (Module::lamp(), Module::disk());
    let b = bench(lamp.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    b.hold(&[SLOT, API, FIRST]);
    let cmd = view.commander().clone();
    let old = tokio::spawn(async move { call(&cmd, 1).await });
    b.held().await;
    b.slot.locked().hold = None;

    b.load(disk.clone());
    b.announce();
    handled(&view, "disk", Some(2)).await;
    assert_eq!(call(view.commander(), 2).await.unwrap(), 2);
    b.release();
    assert_eq!(changed(old.await.unwrap()).as_deref(), Some("disk"));

    // the view knew the new API already: the refusal of an old request stops nothing
    assert_eq!(call(view.commander(), 3).await.unwrap(), 3);
    let ran: Vec<(ApiTag, bool, u8)> = b
        .seen()
        .iter()
        .map(|s| (s.tags[0], s.ran, s.data[0]))
        .collect();
    assert_eq!(
        ran,
        [
            (disk.tag(), true, 2),
            (lamp.tag(), false, 1),
            (disk.tag(), true, 3),
        ]
    );
}

/// A request that waits in the client for a free seq keeps the tag it was built with, whenever it goes out.
#[tokio::test]
async fn a_queued_request_keeps_its_tag() {
    let (lamp, disk) = (Module::lamp(), Module::disk());
    let b = bench(lamp.clone(), Some(1), 1).await;
    let view = b.view().await.unwrap();
    let first = path(&[FIRST]);
    b.hold(&[SLOT, API, FIRST]);
    let cmd = view.commander().clone();
    let busy = tokio::spawn(async move { call(&cmd, 1).await });
    b.held().await;
    let mut queued = pin!(
        view.commander()
            .prepare_call::<u8, Error>(PathKind::absolute(&first), Ok(vec![2]), "first")
            .priority(Priority::LOWEST)
            .call()
    );
    let mut context = Context::from_waker(Waker::noop());
    assert!(matches!(queued.as_mut().poll(&mut context), Poll::Pending));

    b.load(disk.clone());
    b.announce();
    b.release();
    changed(busy.await.unwrap());
    changed(queued.await);
    handled(&view, "disk", Some(2)).await;
    assert_eq!(call(view.commander(), 3).await.unwrap(), 3);
    for seen in b.seen() {
        let is_new = seen.data == [3];
        assert_eq!(seen.ran, is_new, "{seen:?}");
        assert_eq!(seen.tags, [if is_new { disk.tag() } else { lamp.tag() }]);
    }
}

/// The same API loaded again: requests go on with the tag they have, observed levels are opened again, and values
/// staged before are named by the commit that would miss them. That commit is not sent.
#[tokio::test]
async fn a_reload_of_the_same_api_loses_only_staged_values() {
    let lamp = Module::lamp();
    let b = bench(lamp.clone(), Some(255), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    let cmd = view.commander();
    let root = DynResource::root(cmd.device_introspect().unwrap().api_bundle);
    let _on = root
        .observe(cmd, BTreeMap::from([(ON, on_change(Duration::ZERO))]))
        .await
        .unwrap();
    write_level(cmd, 5).await.unwrap();
    let observed = |b: &Bench| b.seen().iter().filter(|s| s.path.is_empty()).count();
    assert_eq!(observed(&b), 1);

    b.load(lamp.clone());
    b.announce();
    handled(&view, "lamp", Some(0)).await;
    assert_eq!(observed(&b), 2, "observed in the new module");
    assert_eq!(call(cmd, 1).await.unwrap(), 1);
    lost_level(commit(cmd).await, &[SLOT]);
    assert_eq!(observed(&b), 2, "no commit reached the device");

    write_level(cmd, 6).await.unwrap();
    commit(cmd).await.unwrap();
    assert!(b.seen().iter().all(|s| s.ran && s.tags == [lamp.tag()]));
}

/// The commit told that the `level` staged at `slot` was lost.
#[track_caller]
fn lost_level(committed: Result<(), Error>, slot_path: &[u32]) {
    match committed {
        Err(Error::StagedLost { slot, values }) => {
            assert_eq!(slot, slot_path);
            assert_eq!(values, ["level"]);
        }
        other => panic!("committed without the value: {other:?}"),
    }
}

/// A commit that failed leaves its values known: after a reload the next one names them. One that succeeded, or that
/// asked for no answer, leaves nothing to lose.
#[tokio::test]
async fn a_failed_commit_keeps_the_staged_values_known() {
    let lamp = Module::lamp();
    let b = bench(lamp.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    let cmd = view.commander();
    let reload = async |load| {
        b.load(lamp.clone());
        b.announce();
        handled(&view, "lamp", Some(load)).await;
    };
    write_level(cmd, 5).await.unwrap();
    b.slot.locked().commit_fails = true;
    commit(cmd).await.unwrap_err();
    b.slot.locked().commit_fails = false;
    reload(2).await;
    lost_level(commit(cmd).await, &[SLOT]);

    write_level(cmd, 6).await.unwrap();
    commit(cmd).await.unwrap();
    reload(3).await;
    commit(cmd).await.unwrap();

    write_level(cmd, 7).await.unwrap();
    let root = cmd.prepare_commit(PathKind::absolute(&[]));
    root.commit_forget().await.unwrap();
    reload(4).await;
    commit(cmd).await.unwrap();
}

/// A value staged in a module of a module goes with the outer one too, though the inner slot counts the same load again.
#[tokio::test]
async fn a_reload_around_a_slot_loses_its_staged_values() {
    let rack = Module::rack();
    let b = bench(rack.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let around = b.view().await.unwrap();
    let bay = path(&[BAY]);
    let slot = around.commander().mount_slot(PathKind::absolute(&bay));
    let view = slot.unwrap().view().await.unwrap();
    write_level(view.commander(), 5).await.unwrap();
    b.load(rack);
    b.announce();
    handled(&around, "rack", Some(2)).await;
    lost_level(commit(view.commander()).await, &[SLOT, API, BAY]);
}

/// The same API is loaded again while a commit is under way, before it arrives: it isn't applied, though its tag is
/// right, and the program is told what it lost. The view hears of the reload only by the refusal.
#[tokio::test]
async fn a_commit_that_arrives_after_a_reload_is_not_applied() {
    let lamp = Module::lamp();
    let b = bench(lamp.clone(), Some(255), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    let cmd = view.commander();
    write_level(cmd, 5).await.unwrap();
    let committed = b.held_commit(cmd, &[SLOT, API]).await;
    b.load(lamp.clone());
    b.release();
    lost_level(committed.await.unwrap(), &[SLOT]);
    let last = b.seen().pop().unwrap();
    assert!(!last.ran && last.path.is_empty() && last.tags == [lamp.tag()]);

    handled(&view, "lamp", Some(0)).await;
    write_level(cmd, 6).await.unwrap();
    commit(cmd).await.unwrap();
    assert!(b.seen().pop().unwrap().ran);
}

/// The other order: the commit ran, then the module was loaded again, and the view hears of that before the answer. The
/// values were applied, so the commit is done and nothing is lost.
#[tokio::test]
async fn a_commit_that_ran_before_a_reload_is_done() {
    let lamp = Module::lamp();
    let b = bench(lamp.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    let cmd = view.commander();
    write_level(cmd, 5).await.unwrap();
    let committed = b.held_commit(cmd, &[SLOT, API]).await;
    let answers = b.run_held();
    assert!(b.seen().pop().unwrap().ran);
    b.load(lamp);
    b.announce();
    handled(&view, "lamp", Some(2)).await;
    b.answer(answers);
    committed.await.unwrap().unwrap();
    commit(cmd).await.unwrap();
}

/// A value staged again after the reload doesn't let a commit for the load before through: the slot compares the load,
/// not whether something is staged. What was written since stays known.
#[tokio::test]
async fn a_late_commit_doesnt_apply_what_was_staged_since() {
    let lamp = Module::lamp();
    let b = bench(lamp.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    let cmd = view.commander();
    write_level(cmd, 5).await.unwrap();
    let committed = b.held_commit(cmd, &[SLOT, API]).await;
    b.slot.locked().hold = None;
    b.load(lamp.clone());
    b.announce();
    handled(&view, "lamp", Some(2)).await;
    write_level(cmd, 6).await.unwrap();
    b.release();
    // `level` was written again, so it isn't among the lost ones
    assert_eq!(changed(committed.await.unwrap()), None);
    assert!(!b.seen().pop().unwrap().ran);

    b.load(lamp);
    b.announce();
    handled(&view, "lamp", Some(3)).await;
    lost_level(commit(cmd).await, &[SLOT]);
}

/// The module around the inner slot is loaded again under a commit: the inner slot counts the same load, the outer one
/// doesn't.
#[tokio::test]
async fn a_commit_in_a_slot_in_a_slot_names_both_loads() {
    let rack = Module::rack();
    let b = bench(rack.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let around = b.view().await.unwrap();
    let bay = path(&[BAY]);
    let slot = around.commander().mount_slot(PathKind::absolute(&bay));
    let view = slot.unwrap().view().await.unwrap();
    let cmd = view.commander();
    write_level(cmd, 5).await.unwrap();
    commit(cmd).await.unwrap();
    assert!(b.seen().pop().unwrap().ran);

    write_level(cmd, 6).await.unwrap();
    let committed = b.held_commit(cmd, &[SLOT, API, BAY, API]).await;
    b.load(rack);
    b.release();
    lost_level(committed.await.unwrap(), &[SLOT, API, BAY]);
    assert!(!b.seen().pop().unwrap().ran);
}

/// A device that counts loads but doesn't know a commit that names one refuses it as any kind it doesn't know. The commit
/// is an error, and its values stay known.
#[tokio::test]
async fn a_device_that_knows_no_loads_applies_no_commit() {
    let lamp = Module::lamp();
    let b = bench(lamp.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    b.slot.locked().knows_no_loads = true;
    let view = b.view().await.unwrap();
    let cmd = view.commander();
    write_level(cmd, 5).await.unwrap();
    match commit(cmd).await {
        Err(Error::RemoteError(e)) => {
            assert!(
                matches!(e.kind, ErrorKindOwned::OperationNotSupported),
                "{e:?}"
            );
        }
        other => panic!("not refused: {other:?}"),
    }
    assert!(!b.seen().pop().unwrap().ran);
    b.load(lamp);
    b.announce();
    handled(&view, "lamp", Some(2)).await;
    lost_level(commit(cmd).await, &[SLOT]);
}

/// A slot found through a trait client, whose paths start at the trait: the view reads the slot by its absolute path.
#[tokio::test]
async fn a_view_of_a_slot_in_a_trait() {
    let b = bench(Module::lamp(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let mut front = b.cmd.clone();
    front.set_base_path(vec![]);
    let slot = path(&[SLOT]);
    let in_trait = PathKind::GlobalFull {
        gid: FullVersion::new("test_api", Version::new(0, 3, 1)),
        trait_name: "Front",
        path_from_trait: RefVec::Slice { slice: &slot },
    };
    let slot_in_trait = front.mount_slot(in_trait).unwrap();
    let view = slot_in_trait.view().await.unwrap();
    assert_eq!(view.slot_path(), slot);
    assert_eq!(call(view.commander(), 1).await.unwrap(), 1);
}

/// Two views of a slot share an observed level. The one that observed it first may go: the other one's requests for the
/// level go on in the next API, and it is the one that learns when the slot refuses them.
#[tokio::test]
async fn a_shared_level_outlives_the_view_that_was_first() {
    let wide = Module::new("wide_lamp", WIDE_LAMP);
    let b = bench(Module::lamp(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let (first, second) = (b.view().await.unwrap(), b.view().await.unwrap());
    let every = |ms| BTreeMap::from([(ON, on_change(Duration::from_millis(ms)))]);
    let root = DynResource::root(second.commander().device_introspect().unwrap().api_bundle);
    let on_first = root.observe(first.commander(), every(10)).await.unwrap();
    let on = root.observe(second.commander(), every(10)).await.unwrap();
    drop((on_first, first));

    b.load(wide.clone());
    b.announce();
    handled(&second, "wide_lamp", Some(2)).await;
    on.configure(every(20)).await.unwrap();
    let last = b.seen().pop().unwrap();
    assert!(last.ran && last.path.is_empty() && last.tags == [wide.tag()]);

    b.load(Module::disk());
    assert_eq!(changed(on.configure(every(30)).await), None);
    handled(&second, "disk", Some(3)).await;
}

/// The keys learned of a module go as soon as the slot tells of the next one, before the view learned that one: the same
/// key may have another index there.
#[tokio::test]
async fn a_reload_forgets_the_keys_at_once() {
    let lamp = Module::lamp();
    let b = bench(lamp.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    // the cache asks for no keyed array in the API
    let keys = path(&[4]);
    let keyed = view.commander().keyed(PathKind::absolute(&keys), 3);
    let keyed = keyed.unwrap();
    keyed.learn(5, vec![1]);
    assert_eq!(keyed.cached_index(&[1]), Some(5));

    b.hold(&[SLOT, PRESENCE]);
    b.load(lamp);
    b.announce();
    b.held().await;
    assert_eq!(keyed.cached_index(&[1]), None);
    b.release();
    handled(&view, "lamp", Some(2)).await;
}

/// A value written again after the reload is there for the commit.
#[tokio::test]
async fn a_value_staged_again_is_not_lost() {
    let lamp = Module::lamp();
    let b = bench(lamp.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    write_level(view.commander(), 5).await.unwrap();
    b.load(lamp);
    b.announce();
    handled(&view, "lamp", Some(2)).await;
    write_level(view.commander(), 5).await.unwrap();
    commit(view.commander()).await.unwrap();
}

/// A device that starts again counts the first load again, with nothing staged. Link setup doesn't tell that from a gap,
/// so after any reconnect the values count as lost.
#[tokio::test]
async fn a_reconnect_loses_the_staged_values() {
    let lamp = Module::lamp();
    let mut b = bench(lamp.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    let cmd = view.commander();
    write_level(cmd, 5).await.unwrap();
    b.reconnect().await;
    lost_level(commit(cmd).await, &[SLOT]);

    write_level(cmd, 6).await.unwrap();
    commit(cmd).await.unwrap();
    // the only commit that got there; the view may still ask for its slot's presence after it
    let is_commit = |s: &Seen| s.ran && s.path.is_empty() && s.tags == [lamp.tag()];
    assert!(b.seen().iter().any(is_commit));
}

/// A write that the module refused stages nothing: the value written before the reload is lost still, and one never
/// taken isn't there to be lost.
#[tokio::test]
async fn a_refused_write_stages_nothing() {
    let lamp = Module::lamp();
    let b = bench(lamp.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    let cmd = view.commander();
    let reload = async |load| {
        b.load(lamp.clone());
        b.announce();
        handled(&view, "lamp", Some(load)).await;
    };
    write_level(cmd, 5).await.unwrap();
    reload(2).await;
    b.slot.locked().write_fails = true;
    write_level(cmd, 6).await.unwrap_err();
    lost_level(commit(cmd).await, &[SLOT]);

    write_level(cmd, 7).await.unwrap_err();
    reload(3).await;
    commit(cmd).await.unwrap();
}

/// A slot that doesn't count its loads gets the requests it always got, and its view learns another API as before.
#[tokio::test]
async fn a_slot_without_a_count_gets_no_tags() {
    let b = bench(Module::lamp(), None, crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    write_level(view.commander(), 1).await.unwrap();
    commit(view.commander()).await.unwrap();
    b.load(Module::disk());
    b.announce();
    handled(&view, "disk", None).await;
    assert_eq!(call(view.commander(), 2).await.unwrap(), 2);
    assert!(b.seen().iter().all(|s| s.ran && s.tags.is_empty()));
}

/// A resource found in the mounted API is of that API: once the view knows another one it fails here, and is found
/// again.
#[tokio::test]
async fn a_dynamic_resource_stays_with_its_api() {
    let b = bench(Module::lamp(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    let cmd = view.commander();
    let slot = DynResource::root(cmd.device_introspect().unwrap().api_bundle);
    let add = slot.mounted_root(&view).unwrap().child("add").unwrap();
    let one = [ValueOwned::Numeric(NumericValue::U8(1))];
    assert!(add.call(cmd, &one).await.unwrap().is_some());

    b.load(Module::disk());
    b.announce();
    handled(&view, "disk", Some(2)).await;
    assert_eq!(changed(add.call(cmd, &one).await).as_deref(), Some("disk"));
    assert_eq!(b.seen_at(FIRST).len(), 1, "it wasn't sent");
    let erase = slot.mounted_root(&view).unwrap().child("erase").unwrap();
    assert!(erase.call(cmd, &one).await.unwrap().is_some());
}

/// An API that was learned and not taken (its module went again meanwhile, or it was refused) leaves the global trait
/// paths of the view as they were.
#[tokio::test]
async fn an_api_not_taken_leaves_the_global_paths() {
    let (lamp, disk) = (Module::lamp(), Module::disk());
    let b = bench(lamp.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    let cmd = view.commander();
    let first = path(&[FIRST]);
    let add = |arg| {
        let of_lamp = PathKind::GlobalFull {
            gid: FullVersion::new("test_api", Version::new(0, 1, 0)),
            trait_name: "Lamp",
            path_from_trait: RefVec::Slice { slice: &first },
        };
        cmd.prepare_call::<u8, Error>(of_lamp, Ok(vec![arg]), "add")
            .call()
    };
    assert_eq!(add(1).await.unwrap(), 1);

    let mut info = cmd.device_api_info();
    info.user_api_hash = disk.hash.clone();
    b.slot.locked().module = disk;
    let learned = learn_mounted(cmd, info).await.unwrap();
    assert!(learned.is_some(), "the disk is another API");
    drop(learned);
    b.slot.locked().module = lamp;
    assert_eq!(add(2).await.unwrap(), 2);
}

/// A fixed clone stays with the API it was made in, while the view goes on.
#[tokio::test]
async fn a_fixed_commander_stays_with_its_api() {
    let b = bench(Module::lamp(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    let fixed = view.commander().fixed();
    assert_eq!(call(&fixed, 1).await.unwrap(), 1);
    b.load(Module::disk());
    b.announce();
    handled(&view, "disk", Some(2)).await;
    assert_eq!(changed(call(&fixed, 2).await).as_deref(), Some("disk"));
    assert_eq!(call(view.commander(), 3).await.unwrap(), 3);
    assert_eq!(fixed.device_api_info().user_api_version.crate_id, "lamp");
}

/// Through a hub that doesn't know the tags, a view of a slot that asks for them is refused with the way out; one of
/// a slot that doesn't works as before.
#[tokio::test]
async fn an_old_hub_refuses_a_view_with_tags() {
    let b = bench(Module::lamp(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    b.cmd.through_hub.set(Some("0.1.0".into()), None);
    match b.view().await.map(|_| ()) {
        Err(Error::Unsupported { reason, .. }) => {
            assert!(reason.contains("ww hub stop"), "{reason}");
        }
        other => panic!("a view through an old hub: {other:?}"),
    }
    b.slot.locked().load = None;
    let view = b.view().await.unwrap();
    assert_eq!(call(view.commander(), 1).await.unwrap(), 1);
}

/// A log kept in memory.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.locked().write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The warnings logged on this thread from now on, where the client's tasks run in these tests.
struct Warnings {
    log: Log,
    _logged: tracing::subscriber::DefaultGuard,
}

impl Warnings {
    fn capture() -> Self {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        Warnings {
            log,
            _logged: tracing::subscriber::set_default(subscriber),
        }
    }

    fn text(&self) -> String {
        String::from_utf8(self.log.0.locked().clone()).unwrap()
    }
}

/// What a view asks when another module came, and the device leaves unanswered until the link goes.
const ASKED_OF_A_MODULE: [&[u32]; 2] = [&[SLOT, PRESENCE], &[SLOT, API]];

/// The link closes for good while the view learns another module: its follower ends, and nothing is wrong with the API.
#[tokio::test]
async fn a_close_while_a_view_learns_is_no_warning() {
    for asked in ASKED_OF_A_MODULE {
        let b = bench(Module::lamp(), Some(1), crate::DEFAULT_MAX_SEQ).await;
        let view = b.view().await.unwrap();
        let mut status = view.status();
        status.mark_unchanged();
        let warnings = Warnings::capture();
        b.hold(asked);
        b.load(Module::disk());
        b.announce();
        b.held().await;

        b.cmd.disconnect().asynch().await.unwrap();
        // closed once the follower returned
        let followed = tokio::time::timeout(Duration::from_secs(10), status.changed()).await;
        assert!(followed.expect("the follower ends").is_err(), "{asked:?}");
        assert_eq!(warnings.text(), "", "{asked:?}");
    }
}

/// The link goes while the view learns another module, and comes back: the view learns it then, its introspection data
/// too, also at a slot that doesn't count its loads.
#[tokio::test]
async fn a_view_learns_once_the_link_is_back() {
    for asked in ASKED_OF_A_MODULE {
        for load in [None, Some(1)] {
            let mut b = bench(Module::lamp(), load, crate::DEFAULT_MAX_SEQ).await;
            let view = b.view().await.unwrap();
            let warnings = Warnings::capture();
            b.hold(asked);
            b.load(Module::disk());
            b.announce();
            b.held().await;

            b.lose_held();
            b.reconnect().await;
            handled(&view, "disk", load.map(|load| load + 1)).await;
            let learned = view.commander().device_introspect();
            assert!(learned.is_some(), "{asked:?} {load:?}");
            assert_eq!(call(view.commander(), 3).await.unwrap(), 3);
            assert_eq!(warnings.text(), "", "{asked:?} {load:?}");
        }
    }
}

/// The link goes while the view observes its level again in the module that came: no warning, and it is observed once
/// the link is back.
#[tokio::test]
async fn a_view_resumes_once_the_link_is_back() {
    let lamp = Module::lamp();
    let mut b = bench(lamp.clone(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    let cmd = view.commander();
    let root = DynResource::root(cmd.device_introspect().unwrap().api_bundle);
    let _on = root
        .observe(cmd, BTreeMap::from([(ON, on_change(Duration::ZERO))]))
        .await
        .unwrap();
    let observed = |b: &Bench| b.seen().iter().filter(|s| s.path.is_empty()).count();
    assert_eq!(observed(&b), 1);

    let warnings = Warnings::capture();
    // the same API again: nothing to learn, only to observe
    b.hold(&[SLOT, API]);
    b.load(lamp);
    b.announce();
    b.held().await;
    b.lose_held();
    b.reconnect().await;
    let again = async {
        while observed(&b) < 2 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), again)
        .await
        .expect("the level is observed again");
    assert_eq!(warnings.text(), "");
}

/// What a view's sink waits for ends with the device's connection.
#[tokio::test(start_paused = true)]
async fn a_views_sink_ends_with_the_connection() {
    let b = bench(Module::lamp(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let view = b.view().await.unwrap();
    let on = path(&[ON]);
    let sink = view
        .commander()
        .prepare_credit_sink(PathKind::absolute(&on));
    let mut sink: crate::Sink<wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned> =
        sink.await.unwrap();
    b.cmd.disconnect().keep_streams().await.unwrap();
    let mut closed = within_a_second(sink.send_bytes(&[1])).await;
    assert!(closed.is_none(), "waits for a resume: {closed:?}");
    b.cmd.end_kept_streams();
    closed = within_a_second(sink.send_bytes(&[1])).await;
    assert!(
        matches!(closed, Some(Err(crate::StreamError::Closed))),
        "{closed:?}"
    );
}

/// What `sent` comes to within a second of the paused clock.
async fn within_a_second<T>(sent: impl Future<Output = T>) -> Option<T> {
    tokio::time::timeout(Duration::from_secs(1), sent)
        .await
        .ok()
}

/// A slot that can't tell what is mounted, on a link that is up, is still a warning.
#[tokio::test]
async fn a_view_that_cannot_learn_warns() {
    let b = bench(Module::lamp(), Some(1), crate::DEFAULT_MAX_SEQ).await;
    let _view = b.view().await.unwrap();
    let warnings = Warnings::capture();
    b.slot.locked().presence_fails = true;
    b.load(Module::disk());
    b.announce();
    let warned = async {
        while !warnings.text().contains("the mounted API is not usable") {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), warned)
        .await
        .expect("the view warns");
}
