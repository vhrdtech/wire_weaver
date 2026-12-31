//! One list of every device a program reaches (CLT-96): without a hub from the direct sources alone (devices served
//! in this process, the LAN, the holders' lock files), with a hub its registry first. Each test runs in a child
//! process with a fresh runtime dir, so neither the user's hub nor their lock files are seen; USB and debug probes
//! are left out, they would list this PC's.

use std::net::{IpAddr, Ipv4Addr};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hub_reconnect::client::Client;
use wire_weaver_client::device_list::{
    DeviceChange, DeviceList, DeviceState, DeviceWatch, ListedDevice, Reach, Transport,
};
use wire_weaver_client::discovery::{Discovery, FoundServer};
use ww_hub::{Bound, HubConfig};

/// How long a change may take to show: a hang detector, the outcome never depends on it.
const CHANGE_WAIT: Duration = Duration::from_secs(10);

fn setup(test: &str, name: &str) -> Option<PathBuf> {
    hub_reconnect::in_child_with_env(test, &format!("ww-device-list-{name}"), &[])
}

/// The sources a test may use: no USB and no debug probes of this PC; lock files and the LAN change without an
/// event, so the watch looks again often.
fn sources() -> DeviceList {
    DeviceList::new()
        .no_usb()
        .no_rtt()
        .rescan(Duration::from_millis(50))
}

/// The next change of `watch` that `want` accepts, the others skipped.
async fn change(watch: &mut DeviceWatch, want: impl Fn(&DeviceChange) -> bool) -> DeviceChange {
    tokio::time::timeout(CHANGE_WAIT, async {
        loop {
            let c = watch.next().await.expect("the watch goes on");
            if want(&c) {
                return c;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no such change, the list is {:#?}", watch.devices()))
}

fn added(key: &str) -> impl Fn(&DeviceChange) -> bool + '_ {
    move |c| matches!(c, DeviceChange::Added(d) if d.key == key)
}

fn removed(key: &str) -> impl Fn(&DeviceChange) -> bool + '_ {
    move |c| matches!(c, DeviceChange::Removed(d) if d.key == key)
}

fn find<'a>(list: &'a [ListedDevice], key: &str) -> &'a ListedDevice {
    list.iter()
        .find(|d| d.key == key)
        .unwrap_or_else(|| panic!("{key} in {list:#?}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_hub_the_direct_sources_list_everything() {
    let _ = tracing_subscriber::fmt::try_init();
    let Some(dir) = setup("without_a_hub_the_direct_sources_list_everything", "direct") else {
        return;
    };
    let (discovery, feed) = Discovery::fed();
    // --8<-- [start:watch]
    let list = DeviceList::new()
        .no_usb()
        .no_rtt()
        .lan(discovery)
        .rescan(Duration::from_millis(50));
    let mut watch = list.watch().await.unwrap();
    assert!(watch.devices().is_empty(), "{:#?}", watch.devices());

    // a device served in this process
    let (device, _seen) = hub_reconnect::start_device("device_list/a");
    let c = watch.next().await.unwrap();
    let DeviceChange::Added(d) = &c else {
        panic!("{c:#?}");
    };
    assert_eq!(d.key, "inproc:device_list/a");
    assert_eq!(
        (d.transport, d.reach, &d.state),
        (Transport::InProcess, Reach::Direct, &DeviceState::Present)
    );
    // --8<-- [end:watch]

    // a server on the LAN
    let port = NonZeroU16::new(7590).unwrap();
    feed.found(
        FoundServer::new(
            "Bench",
            port,
            "/ww",
            [IpAddr::V4(Ipv4Addr::new(192, 168, 1, 5))],
        )
        .with_txt(Some("blinky_api@0.1.0".into()), None, None),
    );
    let c = change(&mut watch, added("lan:Bench")).await;
    let d = c.device();
    assert_eq!((d.transport, d.reach), (Transport::Lan, Reach::Direct));
    assert_eq!(d.urls, ["ws://192.168.1.5:7590/ww"]);
    assert_eq!(d.info.location, "ws://192.168.1.5:7590/ww");
    let api = d.info.api.as_ref().expect("the API it announced");
    assert_eq!(
        (api.gid.as_str(), api.version.to_string()),
        ("blinky_api", "0.1.0".into())
    );

    // a device on a local socket, held directly by this program: its lock file names it
    let socket = dir.join("dev.sock");
    let (_ipc_device, _seen) = hub_reconnect::start_device_ipc(&socket);
    let key = format!("ipc:{}", socket.display());
    let client = connect_exclusive(&socket).await;
    let c = change(&mut watch, added(&key)).await;
    let d = c.device();
    assert_eq!(
        (d.transport, d.reach),
        (Transport::LocalSocket, Reach::Direct)
    );
    let DeviceState::Held(holder) = &d.state else {
        panic!("held: {d:#?}");
    };
    assert_eq!(holder.program, "device-list-test");
    assert!(d.is_held_here(), "{d:#?}");

    // one call gives what the watch has
    assert_eq!(list.list().await.unwrap(), watch.devices());
    assert_eq!(watch.devices().len(), 3);

    drop(client);
    change(&mut watch, removed(&key)).await;
    drop(device);
    change(&mut watch, removed("inproc:device_list/a")).await;
    feed.gone("Bench");
    change(&mut watch, removed("lan:Bench")).await;
    assert!(watch.devices().is_empty(), "{:#?}", watch.devices());
    let _ = std::fs::remove_dir_all(&dir);
}

async fn connect_exclusive(socket: &Path) -> Client {
    use wire_weaver_client::{ClientKind, ClientMeta};
    Client::config(|c| {
        c.ipc_path(socket.display().to_string())
            .resolver(tests_common::resolver())
            .ipc_exclusive()
            .client_meta(
                ClientMeta::new()
                    .kind(ClientKind::Test)
                    .program("device-list-test"),
            )
    })
    .connect()
    .await
    .expect("connect to the device on its socket")
}

fn hub_config(dir: &Path) -> HubConfig {
    HubConfig {
        runtime_dir: dir.to_path_buf(),
        idle_exit: Duration::from_secs(60),
        linger: Duration::from_secs(30),
        version: ww_hub::HUB_VERSION.into(),
        sync: false,
        sync_linger: None,
        sync_options: Default::default(),
        adopt_attach: Duration::from_secs(5),
        state_dir: None,
        resolver: tests_common::resolver(),
        captures: None,
        saves_exit_wait: ww_hub::SAVES_EXIT_WAIT,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_a_hub_its_registry_comes_first() {
    let _ = tracing_subscriber::fmt::try_init();
    let Some(dir) = setup("with_a_hub_its_registry_comes_first", "hub") else {
        return;
    };
    let key = "inproc:device_list/b";
    let (_device, _seen) = hub_reconnect::start_device("device_list/b");
    // where clients look for the user's hub
    let hub_dir = ww_local_socket::runtime_dir().unwrap();
    let hub = Bound::bind(hub_config(&hub_dir))
        .unwrap()
        .expect("no other hub in the test's runtime dir");
    let shutdown = hub.shutdown_handle();
    let hub = tokio::spawn(hub.run());
    let socket = hub_dir
        .join(ww_local_socket::files::HUB_SOCKET)
        .display()
        .to_string();

    // the hub runs but doesn't hold the device yet: only found directly
    assert!(wire_weaver_client::hub::hub_running());
    let list = sources();
    let mut watch = list.watch().await.unwrap();
    let d = find(watch.devices(), key);
    assert_eq!((d.reach, &d.state), (Reach::Direct, &DeviceState::Present));

    // a program opens it through the hub: the hub's entry, seen directly too. The hub opens the device first and
    // counts the program after, which can be two changes
    let client = Client::config(|c| c.hub_device_at(socket.clone(), key))
        .connect()
        .await
        .unwrap();
    let c = change(
        &mut watch,
        |c| matches!(c, DeviceChange::Changed(d) if d.key == key && d.state == DeviceState::Open && d.tunnels > 0),
    )
    .await;
    let d = c.device();
    assert_eq!((d.reach, d.tunnels), (Reach::Both, 1));
    assert_eq!(list.list().await.unwrap(), watch.devices());

    // the hub goes: the list goes on without it
    shutdown.shutdown();
    hub.await.unwrap();
    let c = change(
        &mut watch,
        |c| matches!(c, DeviceChange::Changed(d) if d.key == key && d.reach == Reach::Direct),
    )
    .await;
    assert_eq!(c.device().state, DeviceState::Present);
    drop(client);
    let _ = std::fs::remove_dir_all(&dir);
}
