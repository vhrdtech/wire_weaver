//! A slot that a program fills, reached by a client over the wire (SRV-129): the client names the API of its requests
//! exactly when the slot counts its loads, so no slot refuses a client that did as the presence says.

use super::slot_tv::{self, SlotTv};
use super::*;
use wire_weaver::by_path::{ByPath, PathAnswer, PathOp};
use wire_weaver::call::{self, BoxFuture, ErrorKind, ItemStream};
use wire_weaver::slot::{MountBackend, MountCell, MountChanged};
use wire_weaver::ww_api::mount::{ApiTag, LoadCount};
use wire_weaver::ww_version::{ApiHashOwned, ApiHashPairOwned, VersionOwned};
use wire_weaver_client::MountView;

use super::local_trait::client_at;

/// A module that adds, whose API is named by a number. It counts no loads of its own.
struct Adds {
    api: u8,
    added: Mutex<u32>,
}

impl Adds {
    fn new(api: u8) -> Arc<Self> {
        Arc::new(Adds {
            api,
            added: Mutex::new(0),
        })
    }

    fn hash(&self) -> ApiHashPairOwned {
        let hash = ApiHashOwned {
            hash: vec![self.api; 8],
        };
        ApiHashPairOwned {
            no_docs: hash.clone(),
            with_docs: hash,
        }
    }

    fn tag(&self) -> ApiTag {
        ApiTag::of_owned(&self.hash()).expect("8 bytes")
    }

    fn added(&self) -> u32 {
        *self.added.lock().unwrap()
    }
}

impl ByPath for Adds {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        None
    }

    fn request<'a>(
        &'a self,
        _: &'a CallContext,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, call::Error>> {
        let PathOp::Call(args) = op else {
            panic!("the slot takes its own layer off: {op:?}");
        };
        assert_eq!(path, [ADD]);
        let AddArgs { a, b } = AddArgs::from_ww_bytes_owned(&args).unwrap();
        *self.added.lock().unwrap() += 1;
        let sum = (a + b).to_ww_bytes_owned().unwrap();
        Box::pin(std::future::ready(Ok(PathAnswer::Bytes(sum))))
    }
}

impl MountBackend for Adds {
    fn presence(&self) -> MountPresenceOwned {
        MountPresenceOwned::Up {
            api: FullVersionOwned::new("adds".to_owned(), VersionOwned::new(0, 1, 0)),
            hash: self.hash(),
            wire: None,
            load: None,
        }
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        Box::pin(futures_lite::stream::once(Ok(self.presence())))
    }
}

/// A TV at `path` whose slot has `hub`, until the test ends.
fn serve(path: &str, hub: Arc<dyn MountBackend>) -> JoinHandle<()> {
    let clock = TokioClock::new();
    let link = ww_device::LinkConfig::new(
        mounts_api::TV_FULL_GID,
        mounts_api::TV_WIRE_VERSION,
        slot_tv::api_impl::api_hash(),
        slot_tv::api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let listener = InProcessListener::new(path, MESSAGE_LEN_MAX);
    tokio::spawn(async move {
        let make = move |_: &Connection| SlotTv::new(hub.clone());
        Server::new(clock)
            .serve(link, listener, make, std::future::pending::<()>())
            .await
            .expect("the TV serves");
    })
}

async fn add_through(view: &MountView) -> Result<u32, call::Error> {
    let cx = CallContext::default();
    let call = PathOp::Call(add_args(1, 2));
    let sum = view.commander().request(&cx, &[ADD], call).await?;
    Ok(u32::from_ww_bytes(&sum.into_bytes()?).unwrap())
}

fn load(view: &MountView) -> Option<LoadCount> {
    let MountPresenceOwned::Up { load, .. } = view.presence() else {
        panic!("a module is mounted");
    };
    load
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_names_the_api_to_a_slot_that_counts() {
    let path = "mounts/forwarder/slot-counted";
    let (old, new) = (Adds::new(1), Adds::new(2));
    let cell = Arc::new(MountCell::new());
    cell.mount(old.clone());
    let _served = serve(path, cell.clone());
    let client = client_at(path).await;
    let view = client.hub().unwrap().view().await.expect("the view");
    assert_eq!(load(&view), Some(LoadCount(1)));
    assert_eq!(add_through(&view).await.unwrap(), 3);

    // a client that names nothing is refused, one that names the API is served, on the same slot
    let request = |kind| raw(&client.cmd, under_hub(&[ADD]), kind);
    let add = || call(add_args(1, 2));
    assert_refused(request(add()).await, ErrorKindOwned::MountChanged);
    request(add().in_mount(old.tag())).await.expect("it adds");
    assert_eq!(old.added(), 2);

    cell.mount(new.clone());
    let late = add_through(&view).await.expect_err("the module before");
    assert_eq!(late.kind(), ErrorKind::Unavailable);
    assert!(MountChanged::of(&late).is_some(), "a caller can tell it");
    assert_refused(
        request(add().in_mount(old.tag())).await,
        ErrorKindOwned::MountChanged,
    );
    assert_eq!((old.added(), new.added()), (2, 0));

    view.learn().await.expect("the new module's API");
    assert_eq!(add_through(&view).await.unwrap(), 3);
    assert_eq!((old.added(), new.added()), (2, 1));
}

/// Its presence has no count, so the client names nothing: the slot serves it all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_is_served_by_a_slot_that_does_not_count() {
    let path = "mounts/forwarder/slot-uncounted";
    let module = Adds::new(1);
    let _served = serve(path, module.clone());
    let client = client_at(path).await;
    let view = client.hub().unwrap().view().await.expect("the view");
    assert_eq!(load(&view), None);
    assert_eq!(add_through(&view).await.unwrap(), 3);
    assert_eq!(module.added(), 1);
}
