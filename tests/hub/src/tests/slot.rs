//! Programs built for different APIs of one mount slot, over the hub's one connection to the device (SRV-129): they
//! share a stream while they are built for the same API. Once another module is mounted, the old ones are refused and
//! the new one gets its data. The slot is written by hand, as one that counts its loads: it runs only what was built
//! for the mounted API. The module in it is [server::Server], and tells no introspection data.

use tests_common::{DeviceApi, TestProcessEvents};
use wire_weaver::ww_api::mount::{LoadCount, MountPresenceOwned};
use wire_weaver::ww_version::{
    ApiHashOwned, ApiHashPair, ApiHashPairOwned, FullVersionOwned, VersionOwned,
};
use wire_weaver_client::{Error, MountView};
use ww_client_server::mount::{ApiTag, MountPrefix};
use ww_client_server::observe::{Budget, ObserveEntry, ObserveGranted, ObserveRefused};
use ww_client_server::util::{ser_err_event, ser_stream_sideband_event, ser_value_event};
use ww_client_server::{ErrorKind, PathKind, Request, ResourceIndex, StreamSideband};

use super::*;

/// The slot in the device's API; its `presence` and `api` below it.
const SLOT: u32 = 0;
const PRESENCE: u32 = 0;
const API: u32 = 1;

/// What is mounted. `api` tells one API from another.
#[derive(Clone, Copy)]
struct Mounted {
    api: u8,
    load: LoadCount,
}

impl Mounted {
    fn hash(self) -> ApiHashPairOwned {
        let hash = ApiHashOwned {
            hash: vec![self.api; 8],
        };
        ApiHashPairOwned {
            no_docs: hash.clone(),
            with_docs: hash,
        }
    }

    fn presence(self) -> MountPresenceOwned {
        MountPresenceOwned::Up {
            api: FullVersionOwned::new(format!("module_{}", self.api), VersionOwned::new(0, 1, 0)),
            hash: self.hash(),
            wire: None,
            load: Some(self.load),
        }
    }
}

/// The device: the slot, and the module behind it.
struct Front {
    mounted: Arc<Mutex<Mounted>>,
    module: server::Server,
}

impl TestProcessEvents for Front {
    type Medium = ();

    fn process_request_from<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        bytes: &[u8],
        scratch: &'a mut [u8],
        _out: &mut impl BlockingEventOut,
        _medium: (),
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let mut request = RequestOwned::from_ww_bytes_owned(bytes)?;
        let seq = request.seq.0;
        let PathKindOwned::Absolute { path } = request.path_kind.clone() else {
            return refuse(scratch, seq, ErrorKind::PathKindNotSupported);
        };
        let ids: Vec<u32> = path.iter().map(|id| id.get().0).collect();
        let mounted = *self.mounted.lock().unwrap();
        let (tags, kind) = opened(request.kind);
        match (&ids[..], &kind) {
            (_, RequestKindOwned::Introspect) => {
                ser_stream_sideband_event(scratch, seq, &path, StreamSideband::Close)
            }
            ([SLOT, PRESENCE], RequestKindOwned::Read) => {
                ser_value_event(scratch, seq, &mounted.presence().to_ww_bytes_owned()?)
            }
            ([SLOT], RequestKindOwned::Observe { cfg }) => granted(scratch, seq, &cfg.entries),
            ([SLOT, API, ..], _) if tags == [ApiTag::of_owned(&mounted.hash()).unwrap()] => {
                let (slot, below) = path.split_at(2);
                request.path_kind = PathKindOwned::Absolute {
                    path: below.to_vec(),
                };
                request.kind = kind;
                let mut bytes = request.to_ww_bytes_owned()?;
                let bytes = Request::set_seq(&mut bytes, seq)?;
                let mut reply = [0u8; tests_common::MAX_MESSAGE_LEN];
                let module = &mut self.module;
                let reply =
                    module.process_request_from(origin, bytes, &mut reply, &mut Silent, ())?;
                if reply.is_empty() {
                    return Ok(&[]);
                }
                let mut prefix = MountPrefix::from_vec(slot.to_vec());
                Ok(prefix
                    .event_out(reply, scratch)
                    .expect("the reply rewrites"))
            }
            ([SLOT, API, ..], kind) => {
                let what = match kind {
                    RequestKindOwned::Call { .. } => "refused call",
                    RequestKindOwned::StreamSideband { .. } => "refused sideband",
                    _ => "refused",
                };
                self.module.seen.lock().unwrap().log.push(what.into());
                refuse(scratch, seq, ErrorKind::MountChanged)
            }
            _ => refuse(scratch, seq, ErrorKind::BadPath),
        }
    }
}

/// The module answers by its replies alone.
struct Silent;

impl BlockingEventOut for Silent {
    fn send_with_blocking<F>(&mut self, _ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        panic!("an event of the module: its path isn't the front's")
    }
}

fn refuse<'a>(
    scratch: &'a mut [u8],
    seq: u32,
    kind: ErrorKind<'_>,
) -> Result<&'a [u8], ShrinkWrapError> {
    if seq == 0 {
        return Ok(&[]);
    }
    ser_err_event(scratch, seq, ww_client_server::Error::new(0, kind))
}

fn granted<'a>(
    scratch: &'a mut [u8],
    seq: u32,
    entries: &[ObserveEntry],
) -> Result<&'a [u8], ShrinkWrapError> {
    let granted = ObserveGranted {
        entries: RefVec::Slice { slice: entries },
        refused: RefVec::Slice {
            slice: &[] as &[ObserveRefused],
        },
        budget: Budget::new(UNib32(1_000)),
    };
    let mut buf = [0u8; 128];
    ser_value_event(scratch, seq, granted.to_ww_bytes(&mut buf)?)
}

/// The tags around a request's kind, the outermost first, and the kind inside.
fn opened(mut kind: RequestKindOwned) -> (Vec<ApiTag>, RequestKindOwned) {
    let mut tags = vec![];
    while let RequestKindOwned::Extended { op } = kind {
        match *op {
            ExtendedKindOwned::InMount { api, kind: inside } => {
                tags.push(api);
                kind = *inside;
            }
            op => return (tags, RequestKindOwned::Extended { op: Box::new(op) }),
        }
    }
    (tags, kind)
}

fn path(ids: &[u32]) -> Vec<ResourceIndex> {
    let ids = ids.iter().map(|id| ResourceIndex::new(UNib32(*id)));
    ids.collect()
}

/// A program with a client of its own connection to the hub, made for what is mounted when it starts.
struct Program {
    _link: Client,
    _view: MountView,
    module: Client,
}

impl Program {
    async fn start(bench: &Bench) -> Self {
        let link = bench.client().await;
        let slot = path(&[SLOT]);
        let slot = link.cmd.mount_slot(PathKind::absolute(&slot)).unwrap();
        let view = slot.view().await.expect("a view of the module");
        let module = Client {
            // stays with this module, also once the view learned of another one
            cmd: view.commander().fixed(),
        };
        Program {
            _link: link,
            _view: view,
            module,
        }
    }

    /// The device runs its calls no more: they were built for the module before.
    async fn assert_refused(&self) {
        let refused = self.module.add(1, 2).call().await;
        assert!(
            matches!(refused, Err(Error::MountChanged { .. })),
            "{refused:?}"
        );
    }
}

/// The mounted module sends the tick `value`.
fn tick(bench: &Bench, value: u32) {
    let (mut event, mut out) = ([0u8; 64], [0u8; 64]);
    let event = stream_data_ser().ticks(&value, &mut event).unwrap();
    let mut prefix = MountPrefix::from_vec(path(&[SLOT, API]));
    bench
        .device
        .send(prefix.event_out(event, &mut out).unwrap());
}

/// Opens and closes of `ticks` that reached a module.
fn opens_and_closes(seen: &Arc<Mutex<Seen>>) -> Vec<String> {
    let mut log = log(seen);
    log.retain(|line| line.ends_with("ticks"));
    log
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn programs_of_two_apis_share_no_stream() {
    let _ = tracing_subscriber::fmt::try_init();
    let first = Mounted {
        api: 1,
        load: LoadCount(1),
    };
    let (mounted, seen) = (Arc::new(Mutex::new(first)), Arc::default());
    let front = Front {
        mounted: mounted.clone(),
        module: server::Server {
            seen: Arc::clone(&seen),
        },
    };
    let device = tests_common::start_device(
        "hub/slot",
        front,
        hub_api::HUB_TEST_FULL_GID,
        hub_api::HUB_TEST_WIRE_VERSION,
        DeviceApi::reporting(ApiHashPair::empty()),
    );
    let bench = serve("slot", device, seen, Duration::from_secs(30), None);

    // two programs of one API: one stream on the device
    let (a, b) = (Program::start(&bench).await, Program::start(&bench).await);
    let mut a_ticks = a.module.ticks().call().await.unwrap();
    let mut b_ticks = b.module.ticks().call().await.unwrap();
    assert_eq!(opens_and_closes(&bench.seen), ["open ticks"]);
    tick(&bench, 1);
    assert_eq!(a_ticks.recv().await.unwrap(), 1);
    assert_eq!(b_ticks.recv().await.unwrap(), 1);

    // another module, and nobody is told: a program that starts now is built for it
    *mounted.lock().unwrap() = Mounted {
        api: 2,
        load: first.load.next(),
    };
    let c = Program::start(&bench).await;
    let mut c_ticks = c.module.ticks().call().await.unwrap();
    assert_eq!(
        opens_and_closes(&bench.seen),
        ["open ticks", "open ticks"],
        "the hub doesn't answer for the stream of the module before"
    );
    tick(&bench, 2);
    assert_eq!(c_ticks.recv().await.unwrap(), 2);

    // an old program closes its stream, not the one of the new module
    b_ticks.close().await.unwrap();
    let log_of = bench.seen.clone();
    eventually("the close is refused", || {
        log(&log_of).contains(&"refused sideband".to_string())
    })
    .await;
    tick(&bench, 3);
    assert_eq!(c_ticks.recv().await.unwrap(), 3);

    // each is refused: `a` by the device, so what came for it before that answer is in its queue by then
    a.assert_refused().await;
    b.assert_refused().await;
    for ticks in [&mut a_ticks, &mut b_ticks] {
        // an old stream may have ended, but got nothing of the new module
        if let Ok(Some(tick)) = ticks.try_recv() {
            panic!("a tick of the other module: {tick}");
        }
    }
    assert_eq!(c.module.add(20, 22).call().await.unwrap(), 42);

    // the hub knows the new stream by its API to the end
    drop((a_ticks, b_ticks, a, b));
    c_ticks.close().await.unwrap();
    eventually("closed on the device", || {
        log(&log_of).contains(&"close ticks".to_string())
    })
    .await;
    bench.stop().await;
}
