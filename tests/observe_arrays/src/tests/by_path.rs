//! Observing the elements' properties by path (CLT-111), knowing the API's model only: on the client of the device,
//! and through the ww hub, where the same requests get the same answers.

use super::*;
use futures_lite::StreamExt;
use std::collections::BTreeMap;
use std::path::PathBuf;
use wire_weaver::CallContext;
use wire_weaver::by_path::{ByPath, PathOp, observable};
use wire_weaver::call::ItemStream;
use wire_weaver::observe::{
    Observation, ObserveEnd, ObserveMode, ObserveProperty, ObserveRefusal, ObserveRefused, Observed,
};
use wire_weaver::shrink_wrap::SerializeShrinkWrapOwned;
use wire_weaver_client::Commander;
use ww_hub::{Bound, Exit, HubConfig, Shutdown};
use ww_si::Micros;

// resource indices: the root's, `Browser`'s, and a player's title below `media`
const BROWSERS: u32 = 0;
const MEDIA: u32 = 1;
const VOLUME: u32 = 2;
const STATE: u32 = 0;
const ZOOM: u32 = 1;
const PLAYBACK: u32 = 2;
const PLAYERS: u32 = 0;
const PLAYER_PLAYBACK: u32 = 1;
const TITLE: u32 = 0;

const CHANGES: ObserveMode = ObserveMode::OnChange {
    min: Micros::new(1_000),
};

fn property(index: u32) -> ObserveProperty {
    ObserveProperty {
        index,
        mode: CHANGES,
    }
}

async fn observe(cmd: &Commander, path: &[u32], properties: &[ObserveProperty]) -> Observation {
    let op = PathOp::Observe(properties.to_vec());
    let answer = cmd.request(&CallContext::local(), path, op).await;
    answer.expect("observed").into_observation().unwrap()
}

/// An observation's updates without the repeats: a value comes again when another observer joins the level.
struct Changes {
    updates: ItemStream<Observed>,
    last: BTreeMap<u32, Vec<u8>>,
}

impl Changes {
    fn of(observation: Observation) -> Self {
        Changes {
            updates: observation.updates,
            last: BTreeMap::new(),
        }
    }

    /// The next value a property changed to.
    async fn next(&mut self) -> (u32, Vec<u8>) {
        loop {
            let (index, value) = next(&mut self.updates).await;
            if self.last.insert(index, value.clone()).as_ref() != Some(&value) {
                return (index, value);
            }
        }
    }
}

async fn item(updates: &mut ItemStream<Observed>) -> Option<Observed> {
    tokio::time::timeout(WAIT, updates.next())
        .await
        .expect("an item")
        .map(|item| item.expect("no error"))
}

/// The next value: its property and bytes.
async fn next(updates: &mut ItemStream<Observed>) -> (u32, Vec<u8>) {
    match item(updates).await {
        Some(Observed::Value { index, value, .. }) => (index, value),
        other => panic!("{other:?}"),
    }
}

fn bytes<T: SerializeShrinkWrapOwned>(value: T) -> Vec<u8> {
    value.to_ww_bytes_owned().unwrap()
}

fn title(player: u32) -> [u32; 4] {
    [MEDIA, PLAYERS, player, PLAYER_PLAYBACK]
}

/// Everything about one element, its neighbours' values kept out.
async fn elements_are_observed_by_path(client: &Client) {
    let cmd = &client.cmd;
    let api = cmd.device_introspect().expect("the API's model");
    let api = &api.api_bundle;
    let names = |path: &[u32]| {
        let found = observable(api, path).expect("a level");
        found
            .iter()
            .map(|p| (p.index, p.ident.to_owned(), p.batched))
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&[]), [(VOLUME, "volume".to_owned(), false)]);
    assert_eq!(
        names(&[BROWSERS, 1]),
        [
            (STATE, "state".to_owned(), false),
            (ZOOM, "zoom".to_owned(), false)
        ]
    );

    let samples = ObserveMode::Samples {
        every: Micros::new(0),
        max_age: Micros::new(1_000),
    };
    let asked = [
        property(STATE),
        property(PLAYBACK),
        property(99),
        property(STATE),
        ObserveProperty {
            index: ZOOM,
            mode: samples,
        },
    ];
    let state = observe(cmd, &[BROWSERS, 1], &asked).await;
    assert_eq!(state.granted, [property(STATE)]);
    let refused = |index, reason| ObserveRefused { index, reason };
    assert_eq!(
        state.refused,
        [
            refused(PLAYBACK, ObserveRefusal::NotObservable),
            refused(99, ObserveRefusal::NoSuchIndex),
            refused(STATE, ObserveRefusal::Duplicate),
            refused(ZOOM, ObserveRefusal::ModeNotSupported),
        ]
    );
    let mut state = Changes::of(state);
    assert_eq!(state.next().await, (STATE, bytes(0u8)));

    // a second observer of the level, of both properties: its values now, and the first one gets no zoom
    let both = [property(STATE), property(ZOOM)];
    let mut both = Changes::of(observe(cmd, &[BROWSERS, 1], &both).await);
    let mut now = [both.next().await, both.next().await];
    now.sort();
    assert_eq!(now, [(STATE, bytes(0u8)), (ZOOM, bytes(0u8))]);
    client.browsers(1).write_zoom(4).write().await.unwrap();
    assert_eq!(both.next().await, (ZOOM, bytes(4u8)));
    // another element's change goes to neither
    client.set_browser_state(0, 8).call().await.unwrap();
    client.set_browser_state(1, 9).call().await.unwrap();
    assert_eq!(state.next().await, (STATE, bytes(9u8)));
    assert_eq!(both.next().await, (STATE, bytes(9u8)));

    // one observer leaves, the other goes on
    drop(both);
    client.set_browser_state(1, 10).call().await.unwrap();
    assert_eq!(state.next().await, (STATE, bytes(10u8)));
}

/// A removed element ends its observation with the reason; the others' go on.
async fn a_removed_element_ends_its_observation(client: &Client) {
    let cmd = &client.cmd;
    let mut five = observe(cmd, &title(5), &[property(TITLE)]).await;
    let mut nine = observe(cmd, &title(9), &[property(TITLE)]).await;
    let text = |s: &str| bytes(s.to_owned());
    assert_eq!(next(&mut five.updates).await, (TITLE, text("five")));
    assert_eq!(next(&mut nine.updates).await, (TITLE, text("nine")));
    client.remove_player(5).call().await.unwrap();
    assert_eq!(
        item(&mut five.updates).await,
        Some(Observed::Ended(ObserveEnd::LevelGone))
    );
    assert_eq!(item(&mut five.updates).await, None);
    client.set_title(9, "on".into()).call().await.unwrap();
    assert_eq!(next(&mut nine.updates).await, (TITLE, text("on")));
    let gone = cmd
        .request(
            &CallContext::local(),
            &title(5),
            PathOp::Observe(vec![property(TITLE)]),
        )
        .await;
    assert_eq!(
        gone.err().map(|e| e.kind()),
        Some(wire_weaver::call::ErrorKind::BadIndex)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn elements_by_path() {
    let b = start("observe_arrays/by_path").await;
    elements_are_observed_by_path(&b.client).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removed_element_by_path() {
    let b = start("observe_arrays/by_path_removed").await;
    a_removed_element_ends_its_observation(&b.client).await;
}

/// A typed observer of the level and one by path share its subscription: each gets its value now, and changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typed_and_by_path_share_a_level() {
    let b = start("observe_arrays/by_path_typed").await;
    let browser = b.client.browsers(2);
    let mut typed = browser.observe_state(on_change(MS)).subscribe().await;
    let typed = typed.as_mut().unwrap();
    assert_eq!(value(typed).await, 0);
    let by_path = observe(&b.client.cmd, &[BROWSERS, 2], &[property(STATE)]).await;
    let mut by_path = Changes::of(by_path);
    assert_eq!(by_path.next().await, (STATE, bytes(0u8)));
    b.client.set_browser_state(2, 3).call().await.unwrap();
    assert_eq!(value(typed).await, 3);
    assert_eq!(by_path.next().await, (STATE, bytes(3u8)));
}

/// The connection's end is told, with its reason, as the last item.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gone_device_ends_an_observation() {
    let b = start("observe_arrays/by_path_gone").await;
    let mut volume = observe(&b.client.cmd, &[], &[property(VOLUME)]).await;
    assert_eq!(next(&mut volume.updates).await, (VOLUME, bytes(7u8)));
    b.client.cmd.disconnect().asynch().await.unwrap();
    assert_eq!(
        item(&mut volume.updates).await,
        Some(Observed::Disconnected)
    );
    assert_eq!(
        item(&mut volume.updates).await,
        Some(Observed::Ended(ObserveEnd::DeviceGone))
    );
    assert_eq!(item(&mut volume.updates).await, None);
}

/// A device in process behind a ww hub.
struct HubBench {
    _device: TestDevice,
    dir: PathBuf,
    key: String,
    hub: tokio::task::JoinHandle<Exit>,
    shutdown: Shutdown,
}

impl HubBench {
    fn start(name: &str) -> Self {
        let path = format!("observe_arrays/{name}");
        let device = start_device(&path);
        let dir = std::env::temp_dir().join(format!("ww-observe-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bound = Bound::bind(HubConfig {
            runtime_dir: dir.clone(),
            idle_exit: Duration::from_secs(60),
            linger: Duration::from_secs(30),
            version: ww_hub::HUB_VERSION.into(),
            sync: false,
            sync_linger: None,
            sync_options: wire_weaver_client::clock_sync::Options::default(),
            state_dir: None,
            adopt_attach: Duration::from_secs(5),
            resolver: tests_common::resolver(),
            captures: None,
            saves_exit_wait: Duration::from_millis(100),
        })
        .unwrap()
        .expect("no other hub in this dir");
        HubBench {
            _device: device,
            dir,
            key: format!("inproc:{path}"),
            shutdown: bound.shutdown_handle(),
            hub: tokio::spawn(bound.run()),
        }
    }

    async fn client(&self) -> Client {
        let socket = self.dir.join(ww_local_socket::files::HUB_SOCKET);
        let (socket, key) = (socket.display().to_string(), self.key.clone());
        Client::config(|c| c.hub_device_at(socket.clone(), key.clone()))
            .connect()
            .await
            .expect("connect through the hub")
    }

    async fn stop(self) {
        self.shutdown.shutdown();
        assert_eq!(self.hub.await.unwrap(), Exit::Shutdown);
        std::fs::remove_dir_all(self.dir).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn elements_by_path_through_the_hub() {
    let hub = HubBench::start("hub");
    elements_are_observed_by_path(&hub.client().await).await;
    hub.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removed_element_by_path_through_the_hub() {
    let hub = HubBench::start("hub_removed");
    a_removed_element_ends_its_observation(&hub.client().await).await;
    hub.stop().await;
}

/// Two programs observe one level through the hub, which merges their settings: each gets the properties it asked
/// for, their values now first, and one leaving doesn't end the other's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_programs_through_the_hub() {
    let hub = HubBench::start("hub_two");
    let (a, b) = (hub.client().await, hub.client().await);
    let level = [BROWSERS, 1];
    let mut state = Changes::of(observe(&a.cmd, &level, &[property(STATE)]).await);
    assert_eq!(state.next().await, (STATE, bytes(0u8)));
    let mut zoom = Changes::of(observe(&b.cmd, &level, &[property(ZOOM)]).await);
    assert_eq!(zoom.next().await, (ZOOM, bytes(0u8)));
    b.set_browser_state(1, 5).call().await.unwrap();
    b.browsers(1).write_zoom(6).write().await.unwrap();
    assert_eq!(state.next().await, (STATE, bytes(5u8)));
    assert_eq!(zoom.next().await, (ZOOM, bytes(6u8)));
    drop(state);
    a.browsers(1).write_zoom(7).write().await.unwrap();
    assert_eq!(zoom.next().await, (ZOOM, bytes(7u8)));
    hub.stop().await;
}
