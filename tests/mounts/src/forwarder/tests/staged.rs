//! Values staged in the hub's slot by two clients of the TV, one of whose links to the backend fails (SRV-129).

use super::*;
use wire_weaver_client::MountView;
use ww_client_server::PathKind;

const LEVEL: u32 = 0;
/// The links as they open: the mount table's own comes first, then one for each client.
const FIRST: usize = 1;

/// A desk on a local socket until the test ends, and the levels it applied.
fn serve_desk(socket: &Path) -> desk::Applied {
    let listener = listen(
        LocalSocketIncoming::new(ww_local_socket::listen(socket, true).expect("the desk listens")),
        PreambleFraming::new("desk 0.1.0", MESSAGE_LEN_MAX),
        TokioClock::new(),
    );
    let link = ww_device::LinkConfig::new(
        mount_backend_api::DESK_FULL_GID,
        mount_backend_api::DESK_WIRE_VERSION,
        desk::api_impl::api_hash(),
        desk::api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let applied = desk::Applied::default();
    let for_backends = applied.clone();
    tokio::spawn(async move {
        let make = move |_: &Connection| desk::Desk::new(for_backends.clone());
        Server::new(TokioClock::new())
            .serve(link, listener, make, std::future::pending::<()>())
            .await
            .expect("the desk serves");
    });
    applied
}

fn path(ids: &[u32]) -> Vec<ResourceIndex> {
    let ids = ids.iter().map(|id| ResourceIndex::new(UNib32(*id)));
    ids.collect()
}

/// A client of the TV with a view of its slot.
struct User {
    _client: DynClient,
    view: MountView,
}

impl User {
    async fn of(tv: &TvProcess) -> Self {
        let client = tv.client().await;
        let slot = client
            .cmd()
            .mount_slot(PathKind::absolute(&path(&[HUB])))
            .unwrap();
        let view = slot.view().await.expect("the view learns the desk");
        User {
            _client: client,
            view,
        }
    }

    async fn stage(&self, level: u8) {
        let cmd = self.view.commander();
        let at = path(&[LEVEL]);
        let write = cmd.prepare_write::<Error>(PathKind::absolute(&at), Ok(vec![level]), "level");
        write.write().await.expect("staged");
    }

    /// The load that the view knows, `None` while nothing is up.
    fn load(&self) -> Option<u8> {
        load_of(&self.view.status().borrow())
    }

    /// Waits until the view knows another load than `old`.
    async fn reloaded(&self, old: Option<u8>) {
        let mut status = self.view.status();
        let is_other = |presence: &MountPresenceOwned| {
            let load = load_of(presence);
            load.is_some() && load != old
        };
        let waited = soon("the reload", status.wait_for(is_other)).await;
        waited.expect("the view follows its slot");
    }

    async fn commit(&self) -> Result<(), Error> {
        let cmd = self.view.commander();
        cmd.prepare_commit(PathKind::absolute(&[])).commit().await
    }
}

fn load_of(presence: &MountPresenceOwned) -> Option<u8> {
    match presence {
        MountPresenceOwned::Up { load, .. } => load.map(|load| load.0),
        _ => None,
    }
}

#[track_caller]
fn assert_lost(committed: Result<(), Error>) {
    match committed {
        Err(Error::StagedLost { slot, values }) => {
            assert_eq!((slot, values), (vec![HUB], vec!["level".to_owned()]));
        }
        other => panic!("committed without the value: {other:?}"),
    }
}

/// The client whose link failed is refused once and names what it lost. The other one's values are where they were, and
/// its commit applies them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_link_loses_the_staged_values_of_its_client_alone() {
    let socket = socket_path("staged");
    let applied = serve_desk(&socket);
    let tv = TvProcess::start_updating("mounts/forwarder/staged");
    let links = HubSocket::new(&socket);
    tv.mount_at(links.clone());
    tv.hub_up(true).await;
    let first = User::of(&tv).await;
    first.stage(1).await;
    let second = User::of(&tv).await;
    second.stage(2).await;
    assert_eq!(links.opened(), 3);

    links.cut(FIRST).await;
    assert_lost(first.commit().await);
    second.commit().await.expect("its link never failed");
    assert_eq!(*applied.lock().unwrap(), [2]);

    first.view.learn().await.unwrap();
    first.stage(3).await;
    first.commit().await.expect("staged again");
    assert_eq!(*applied.lock().unwrap(), [2, 3]);

    // the desk is mounted again: that reaches every client, whatever its links lost before
    first.stage(4).await;
    second.stage(5).await;
    let loads = [first.load(), second.load()];
    tv.mount_at(links);
    for (user, load) in [(&first, loads[0]), (&second, loads[1])] {
        user.reloaded(load).await;
        assert_lost(user.commit().await);
        user.stage(6).await;
        user.commit().await.expect("staged in the new load");
    }
    assert_eq!(*applied.lock().unwrap(), [2, 3, 6, 6]);
    std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
}
