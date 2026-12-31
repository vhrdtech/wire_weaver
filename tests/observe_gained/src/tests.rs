use crate::client::gained::api_client::observe_gained_api_gained_bench::{
    BenchObserve, BenchUpdate, observe_gained_api_gained_bus::BusObserve,
};
use crate::client::some::api_client::observe_gained_api_some_bench as old;
use crate::server::{Load, Ticks};
use crate::{client, server};
use std::collections::BTreeMap;
use std::time::Duration;
use tests_common::TestDevice;
use wire_weaver::ww_version::{FullVersion, Version, WireVersion};
use wire_weaver_client::observe::{
    ObserveEvent, ObserveMode, ObserveRefusal, Observer, on_change, periodic,
};
use wire_weaver_client::{ClientConfig, DynClient, DynResource, Error, StreamError};
use ww_si::Fixed;

const MS: Duration = Duration::from_millis(1);

/// Starts the device of revision `$rev`, API 0.1.`$minor` at w1.`$minor`, at `$path`.
macro_rules! start {
    ($rev:ident, $minor:literal, $path:expr) => {
        tests_common::start_device_async_ws(
            $path,
            server::$rev::Server::new(),
            FullVersion::new("observe_gained_api", Version::new(0, 1, $minor)),
            WireVersion::new(1, $minor),
            tests_common::api!(server::$rev::api_impl),
        )
    };
}

/// The generated client of revision `$rev`, connected to the device at `$path`.
macro_rules! connect {
    ($rev:ident, $path:expr) => {
        client::$rev::Client::config(|c| {
            c.in_process_path($path.to_owned())
                .resolver(tests_common::resolver())
        })
        .connect()
        .await
        .expect("connect")
    };
}

async fn run(test: impl Future<Output = ()>) {
    tokio::task::LocalSet::new().run_until(test).await
}

/// The three properties of the root.
fn everything() -> BenchObserve {
    BenchObserve::default()
        .ticks(periodic(MS))
        .status(on_change(MS))
        .load(on_change(MS))
}

/// An observe that fails because the device observes none of the properties, which `names` lists.
fn assert_not_observed<T>(result: Result<T, Error>, names: &str) {
    match result.map(|_| ()) {
        Err(e @ Error::Unsupported { .. }) => {
            let message = e.to_string();
            assert!(
                message.contains(&format!("doesn't observe {names} (")),
                "{message}"
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

fn refused(names: &[&str]) -> Vec<(String, ObserveRefusal)> {
    let names = names.iter();
    names
        .map(|name| (name.to_string(), ObserveRefusal::NotObservable))
        .collect()
}

/// A client that goes by the API the device at `path` sends, and that API's root.
async fn connect_dynamic(path: &str) -> (DynClient, DynResource) {
    let config = ClientConfig::new()
        .in_process_path(path.to_owned())
        .resolver(tests_common::resolver());
    let client = DynClient::from_config(config).connect().await;
    let client = client.expect("connect");
    let device = client.device_introspect().expect("the device sends it");
    let root = DynResource::root(device.api_bundle.clone());
    (client, root)
}

/// What [DynResource::observe] takes to observe the properties `names` of `level` on change.
fn modes(level: &DynResource, names: &[&str]) -> BTreeMap<u32, ObserveMode> {
    let properties = level.observable_properties().expect("a level");
    let index = |name: &&str| {
        let property = properties.iter().find(|property| property.1 == **name);
        property.expect("an observable property").0
    };
    names
        .iter()
        .map(|name| (index(name), on_change(MS)))
        .collect()
}

/// Every property of the API is read, whatever the device observes.
async fn reads_work(client: &client::gained::Client) {
    client.read_ticks().read().await.expect("ticks");
    assert_eq!(client.read_status().read().await.expect("status"), 3);
    let load: Load = client.read_load().read().await.expect("load");
    assert_eq!(load, Fixed::new(70));
    let bus = client.bus();
    assert_eq!(bus.read_state().read().await.expect("state"), 5);
    let errors: Ticks = bus.read_errors().read().await.expect("errors");
    assert_eq!(errors, Fixed::new(9));
}

/// Updates come, `ticks` counting up: past one queued from the device before, whose count was another one.
async fn ticks_count_up(observer: &mut Observer<BenchUpdate>) {
    let mut before = None;
    loop {
        match observer.recv_event().await.expect("the observer goes on") {
            ObserveEvent::Update(update) => {
                let ticks = update.value.ticks.map(|ticks| ticks.get());
                if before.is_some() && ticks > before {
                    return;
                }
                before = ticks.or(before);
            }
            ObserveEvent::Disconnected | ObserveEvent::Resumed => {}
            other => panic!("unexpected {other:?}"),
        }
    }
}

/// The observer ends, past the updates before.
async fn ends<T: std::fmt::Debug>(observer: &mut Observer<BenchUpdate, T>) {
    loop {
        match observer.recv_event().await.expect("Ended comes first") {
            ObserveEvent::Ended => break,
            ObserveEvent::Resumed => panic!("nothing to resume"),
            _ => {}
        }
    }
    assert!(observer.is_ended());
    assert!(matches!(observer.recv().await, Err(StreamError::Closed)));
}

/// A client of the old revision uses a device of the new one as before: the slots of the properties that it knows
/// didn't move, also where the device observes more of the level.
#[tokio::test(start_paused = true)]
async fn an_old_client_uses_a_new_device() {
    run(async {
        const PATH: &str = "observe_gained/old_client";
        let _device = start!(gained, 1, PATH);
        let client = connect!(some, PATH);
        assert_eq!(client.read_status().read().await.expect("status"), 3);
        let config = old::BenchObserve::default().ticks(periodic(MS));
        let mut level = client.observe(config).subscribe().await.expect("observe");
        assert_eq!(level.refusals(), []);
        let first = level.recv().await.expect("an update").value.ticks;
        let second = level.recv().await.expect("an update").value.ticks;
        assert!(second.expect("ticks").get() > first.expect("ticks").get());
    })
    .await
}

/// A client of the new revision on a device that observes only `ticks`: the others are refused by name, `ticks` comes,
/// and every property is read.
#[tokio::test(start_paused = true)]
async fn a_new_client_observes_what_an_old_device_does() {
    run(async {
        const PATH: &str = "observe_gained/some";
        let _device = start!(some, 0, PATH);
        let client = connect!(gained, PATH);
        reads_work(&client).await;
        let observe = client.observe(everything()).subscribe();
        let mut level = observe.await.expect("ticks is observed");
        assert_eq!(level.refusals(), refused(&["status", "load"]));
        ticks_count_up(&mut level).await;

        let status = client.observe_status(on_change(MS)).subscribe().await;
        assert_not_observed(status, "status");
        let bus = BusObserve::default()
            .state(on_change(MS))
            .errors(on_change(MS));
        let bus = client.bus().observe(bus).subscribe().await;
        assert_not_observed(bus, "state, errors");
        // nothing of that disturbs the level
        ticks_count_up(&mut level).await;
        reads_work(&client).await;
    })
    .await
}

/// Observers of one refused property that come at once: whichever request the device answers, none waits forever.
#[tokio::test(start_paused = true)]
async fn observers_that_come_together_are_all_refused() {
    run(async {
        const PATH: &str = "observe_gained/together";
        let _device = start!(some, 0, PATH);
        let client = connect!(gained, PATH);
        let observe = || client.observe_status(on_change(MS)).subscribe();
        let (first, second) = tokio::join!(observe(), observe());
        assert_not_observed(first, "status");
        match second {
            Err(e) => assert_not_observed::<()>(Err(e), "status"),
            // it shares the first one's request, whose answer ends it
            Ok(mut second) => ends(&mut second).await,
        }
    })
    .await
}

/// A client of the new revision on a device without any observable property: the same error, and reads work.
#[tokio::test(start_paused = true)]
async fn a_new_client_on_a_device_that_observes_nothing() {
    run(async {
        const PATH: &str = "observe_gained/none";
        let _device = start!(none, 0, PATH);
        let client = connect!(gained, PATH);
        let level = client.observe(everything()).subscribe().await;
        assert_not_observed(level, "ticks, status, load");
        let load = client.observe_load(on_change(MS)).subscribe().await;
        assert_not_observed(load, "load");
        let errors = client.bus().observe_errors(on_change(MS));
        assert_not_observed(errors.subscribe().await, "errors");
        reads_work(&client).await;
    })
    .await
}

/// The dynamic client goes by the device's own API, which has no observable property to ask for; asked for one that
/// the API it was given has, it gets the same error as a generated one.
#[tokio::test(start_paused = true)]
async fn a_dynamic_client_on_a_device_that_observes_nothing() {
    run(async {
        const PATH: &str = "observe_gained/dynamic";
        let _device = start!(none, 0, PATH);
        // the device takes one program at a time
        let generated = connect!(gained, PATH);
        let newer = generated.cmd.client_introspect().expect("a generated one");
        let newer = DynResource::root(newer.api_bundle.clone());
        drop(generated);
        let (client, level) = connect_dynamic(PATH).await;
        assert_eq!(level.observable_properties().expect("a level"), []);

        let entries = modes(&newer, &["ticks", "status", "load"]);
        let observer = newer.observe(client.cmd(), entries).await;
        assert_not_observed(observer, "ticks, status, load");
    })
    .await
}

/// By path each property is refused with its reason, also by a device that observes nothing.
#[tokio::test(start_paused = true)]
async fn by_path_each_property_is_refused() {
    use wire_weaver::by_path::{ByPath, PathOp};
    use wire_weaver::observe::{ObserveMode, ObserveProperty, ObserveRefusal};
    run(async {
        const PATH: &str = "observe_gained/by_path";
        let _device = start!(none, 0, PATH);
        let client = connect!(gained, PATH);
        let mode = ObserveMode::OnChange {
            min: Fixed::new(1000),
        };
        let properties = vec![
            ObserveProperty { index: 0, mode },
            ObserveProperty { index: 2, mode },
        ];
        let cx = wire_weaver::CallContext::local();
        let answer = client.cmd.request(&cx, &[], PathOp::Observe(properties));
        let observation = answer.await.expect("an answer").into_observation();
        let observation = observation.expect("an observation");
        assert!(observation.granted.is_empty());
        let refused: Vec<_> = (observation.refused.iter())
            .map(|r| (r.index, r.reason))
            .collect();
        let reason = ObserveRefusal::NotObservable;
        assert_eq!(refused, [(0, reason), (2, reason)]);
    })
    .await
}

/// Observers kept over a reconnect onto older firmware: one with a property that is still observed goes on, one
/// without any ends instead of waiting, and may start again on newer firmware.
#[tokio::test(start_paused = true)]
async fn kept_observers_meet_older_firmware() {
    run(async {
        const PATH: &str = "observe_gained/reconnect";
        /// The device goes away and `$device` comes at its path, with the streams kept.
        macro_rules! replace {
            ($client:ident, $device:ident, $rev:ident, $minor:literal) => {
                let disconnect = $client.cmd.disconnect();
                disconnect.keep_streams().await.expect("disconnect");
                drop($device);
                let $device: TestDevice = start!($rev, $minor, PATH);
                $client.cmd.reconnect().await.expect("the same wire line");
            };
        }
        let device = start!(gained, 1, PATH);
        let client = connect!(gained, PATH);
        let level = client.observe(everything()).subscribe().await;
        let mut level = level.expect("all are observed");
        assert_eq!(level.refusals(), []);
        let status = client.observe_status(on_change(MS)).subscribe().await;
        let mut status = status.expect("status is observed");

        replace!(client, device, some, 0);
        ends(&mut status).await;
        ticks_count_up(&mut level).await;
        assert_eq!(level.refusals(), refused(&["status", "load"]));

        replace!(client, device, none, 0);
        ends(&mut level).await;
        reads_work(&client).await;
        drop((status, level));

        replace!(client, device, gained, 1);
        let status = client.observe_status(on_change(MS)).subscribe().await;
        let mut status = status.expect("status is observed again");
        assert_eq!(status.recv().await.expect("its value").value, 3);
        drop(device);
    })
    .await
}

/// A server that leaves the gained properties out (SRV-132) refuses them by name, as an older device does, though its
/// API describes them as observable: to a generated client and to one that goes by the device's API, as `ww observe`
/// and Python do.
#[tokio::test(start_paused = true)]
async fn a_server_leaves_properties_out() {
    run(async {
        const PATH: &str = "observe_gained/kept";
        let _device = start!(kept, 1, PATH);
        let client = connect!(gained, PATH);
        reads_work(&client).await;
        let observe = client.observe(everything()).subscribe();
        let mut level = observe.await.expect("ticks is observed");
        assert_eq!(level.refusals(), refused(&["status", "load"]));
        ticks_count_up(&mut level).await;
        let state = client.bus().observe_state(on_change(MS)).subscribe().await;
        assert_not_observed(state, "state");
        // a write marks nothing changed
        let write = client.write_status(4).write().await;
        write.expect("status is written");
        drop((level, client));

        let (client, device) = connect_dynamic(PATH).await;
        let status = device.observe(client.cmd(), modes(&device, &["status"]));
        assert_not_observed(status.await, "status");
        let both = device.observe(client.cmd(), modes(&device, &["ticks", "status"]));
        let mut both = both.await.expect("ticks is observed");
        assert_eq!(both.refusals(), refused(&["status"]));
        both.recv().await.expect("an update");
    })
    .await
}

/// A server that leaves every property out has no `observe_state()`, and answers like one without any.
#[tokio::test(start_paused = true)]
async fn a_server_leaves_everything_out() {
    run(async {
        const PATH: &str = "observe_gained/silent";
        let _device = start!(silent, 1, PATH);
        let client = connect!(gained, PATH);
        reads_work(&client).await;
        let level = client.observe(everything()).subscribe().await;
        assert_not_observed(level, "ticks, status, load");
        drop(client);

        let (client, device) = connect_dynamic(PATH).await;
        let status = device.observe(client.cmd(), modes(&device, &["status"]));
        assert_not_observed(status.await, "status");
    })
    .await
}

/// What a server observes is its own choice: the API it describes, and so its hash, stay. A property left out has no
/// slot in the state.
#[test]
fn the_api_stays_and_the_state_shrinks() {
    let state = size_of::<server::gained::api_impl::ObserveState>();
    assert!(size_of::<server::kept::api_impl::ObserveState>() < state);
    let hash = |hash: &[u8]| hash.to_vec();
    let gained = hash(&server::gained::api_impl::API_HASH_NO_DOCS);
    assert_eq!(hash(&server::kept::api_impl::API_HASH_NO_DOCS), gained);
    assert_eq!(hash(&server::silent::api_impl::API_HASH_NO_DOCS), gained);
}
