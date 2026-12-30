//! A write the mounted API refuses with its own error, by path (CLT-114): through the view of the TV's slot, and through
//! a local TV whose slot is filled with that view. The plant of `serve_trait` is mounted, whose unit has a limit.

use super::local_trait::{LocalTvImpl, client};
use super::*;
use mounts_api::TvByPath;
use serve_trait::levels::{LIMIT_MAX, LocalPlant, server as plant};
use serve_trait_levels_api::{Level, PlantError};
use wire_weaver::by_path::{ByPath, PathOp, Written, write_error};
use wire_weaver::slot::{MountBackend, MountCell};
use wire_weaver::ww_version::ApiHashOwned;

/// A request, told which API it is for.
type Named = fn(PathOp, &ApiHashOwned) -> PathOp;

/// The plant's `unit[1].limit`.
fn limit(api: &ApiBundleOwned) -> Vec<u32> {
    let item = |level: &ww_self::ApiLevelOwned, name: &str| {
        let found = level.items.iter().find(|item| item.ident == name);
        found.expect("an item of the plant").clone()
    };
    let unit = item(&api.root, "unit");
    let below = unit.get_as_level(api).expect("the units' level");
    vec![unit.id.0, 1, item(below, "limit").id.0]
}

fn plant_model() -> ApiBundleOwned {
    let bytes = ww_self::compressed::bundle_bytes(&plant::api_impl::WW_SELF_BYTES).unwrap();
    ApiBundleOwned::from_ww_bytes_owned(&bytes).unwrap()
}

/// The plant on a local socket until the test ends.
fn serve_plant(socket: &Path) -> JoinHandle<()> {
    let listener = listen(
        LocalSocketIncoming::new(ww_local_socket::listen(socket, true).expect("the plant listens")),
        PreambleFraming::new("plant 0.1.0", MESSAGE_LEN_MAX),
        TokioClock::new(),
    );
    let served = Arc::new(LocalPlant::default());
    tokio::spawn(async move {
        let make = move |connection: &Connection| plant::Server::new(served.clone(), connection);
        Server::new(TokioClock::new())
            .serve(
                plant::link_config(),
                listener,
                make,
                std::future::pending::<()>(),
            )
            .await
            .expect("the plant serves");
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mount_view_answers_a_refused_write() {
    let socket = socket_path("refused-write");
    let served = serve_plant(&socket);
    let tv = TvProcess::start("mounts/forwarder/refused-write");
    tv.mount_hub(&socket);
    tv.hub_up(true).await;
    let client = client(&tv).await;
    let cx = &CallContext::default();

    // the plant has introspection off, so this view can't read its error: the refusal stays an `Err`
    let api = plant_model();
    let blind = client.hub().unwrap().view().await.expect("a view");
    assert!(blind.api().is_none());
    let over = PathOp::Write(Level(LIMIT_MAX.0 + 1).to_ww_bytes_owned().unwrap());
    let refused = blind.request(cx, &limit(&api), over).await;
    assert!(refused.is_err(), "{refused:?}");

    tests_common::api!(plant::api_impl).seed();
    let mounted = client.hub().unwrap().view().await.expect("the view");
    let api = mounted.api().expect("the plant's model");
    let limit = &limit(&api);
    assert!(write_error(&api, limit).is_some());
    let plant = &mounted.api_hash().expect("the plant's hash");

    let cell = Arc::new(MountCell::new());
    let mounted: Arc<dyn MountBackend> = Arc::new(mounted);
    cell.mount(mounted.clone());
    let local = TvByPath::new(LocalTvImpl { hub: cell });
    let below = &[HUB_API.as_slice(), limit].concat();
    // the local TV is told which API the path below its slot is of
    let as_it_is: Named = |op, _| op;
    let slots: [(&dyn ByPath, &[u32], Named); 2] = [
        (&*mounted, limit, as_it_is),
        (&local, below, PathOp::in_mount),
    ];
    for (slot, at, named) in slots {
        let write = |level: Level| {
            let write = PathOp::Write(level.to_ww_bytes_owned().unwrap());
            named(write, plant)
        };
        let done = slot.request(cx, at, write(LIMIT_MAX)).await.unwrap();
        assert_eq!(done.into_written().unwrap(), Written::Done);
        let over = write(Level(LIMIT_MAX.0 + 1));
        let refused = slot.request(cx, at, over).await.unwrap();
        let refused = refused.into_written().unwrap();
        let error = refused.error(&api, limit).unwrap();
        assert!(error.is_some(), "{refused:?}");
        let Written::Refused(bytes) = refused else {
            unreachable!("an error was read")
        };
        assert_eq!(
            Result::<(), PlantError>::from_ww_bytes_owned(&bytes).unwrap(),
            Err(PlantError::OverLimit { max: LIMIT_MAX })
        );
    }

    // the plant is gone: an `Err`, neither done nor refused
    served.abort();
    tv.hub_up(false).await;
    for (slot, at, named) in slots {
        let write = PathOp::Write(LIMIT_MAX.to_ww_bytes_owned().unwrap());
        let write = named(write, plant);
        let gone = soon("the answer", slot.request(cx, at, write)).await;
        assert!(gone.is_err(), "{gone:?}");
    }
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}
