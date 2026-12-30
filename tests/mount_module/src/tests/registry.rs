//! An API built at start (`ww_registry`, SRV-123) served at the hub slot.

use std::sync::{Arc, LazyLock, Mutex};

use wire_weaver::prelude::UNib32;
use wire_weaver_client::ww_numeric::NumericValue;
use wire_weaver_client::ww_self::ValueOwned;
use wire_weaver_client::{AckMode, DynResource, DynStreamOpen, StreamEvent};
use ww_client_server::observe::ObserveMode;
use ww_device::mount::Module;
use ww_registry::stream::Stream;
use ww_registry::{Cell, Celsius, Instant, Millis, Registry, Storage};
use ww_si::Micros;

use super::{connect, hash_of};
use crate::modules::Loaded;
use crate::tv::{Control, start};

/// The module's clock.
fn now() -> Instant {
    static START: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);
    Instant::from_micros(
        START
            .elapsed()
            .as_micros()
            .try_into()
            .expect("a test is short"),
    )
}

/// The slot announces the registry by its hash; the dynamic client learns it through the slot, with units, range
/// and docs, then reads, writes and calls it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_registry_serves_the_slot() {
    static SETPOINT: Cell<Celsius> = Cell::new(20.0);
    static LED: Cell<bool> = Cell::new(false);
    let storage: &'static mut Storage<4, 2048> = Box::leak(Box::new(Storage::new()));
    let mut app = Registry::new(storage, "oven");
    app.property("setpoint", &SETPOINT)
        .range(0.0..=100.0)
        .doc("Target of the oven.");
    app.property("led", &LED);
    app.method("reset", || SETPOINT.set(20.0));
    let app = app.freeze_module(now);
    let runner = app.api().runner();
    assert_eq!(app.api().error(), None);
    // longer than the slot's event buffer: it goes out in several turns
    assert!(app.api().introspection().len() > 512);

    let control = Arc::new(Mutex::new(Control::default()));
    let device = start("mount_module/registry", control.clone());
    let tv = connect(&device).await;
    let hash = ww_self::hash::api_hash(Module::model(&app));
    control.lock().unwrap().next = Some(Some(Loaded::Registry(Box::new(app))));

    let view = tv.hub().unwrap().view().await.unwrap();
    let mut status = view.status();
    let up = status
        .wait_for(|p| hash_of(p).is_some())
        .await
        .unwrap()
        .clone();
    assert_eq!(hash_of(&up), Some(hash.to_vec()));
    let cmd = view.commander();
    assert_eq!(cmd.device_api_info().user_api_version.crate_id, "oven");
    let learned = cmd
        .device_introspect()
        .expect("learned through the slot")
        .api_bundle
        .clone();
    assert_eq!(learned.root.items[0].docs, ["Target of the oven."]);

    let root = DynResource::root(learned.clone());
    let setpoint = root.child("setpoint").unwrap();
    let ty = match &setpoint.item().unwrap().kind {
        wire_weaver_client::ww_self::ApiItemKindOwned::Property { ty, .. } => ty.clone(),
        other => panic!("a property: {other:?}"),
    };
    let parse = |text| wire_weaver_client::expr::parse_value(text, &ty, &learned);
    parse("Point { coord: q!(101 K) }").expect_err("outside the range");
    let warm = parse("Point { coord: q!(21.5 K) }").expect("a temperature");
    setpoint.write(cmd, &warm).await.unwrap();
    assert_eq!(SETPOINT.get(), 21.5);
    assert_eq!(setpoint.read(cmd).await.unwrap(), warm);
    // the method runs in the firmware's loop, its reply goes through the slot at a later poll
    let reset = root.child("reset").unwrap();
    let firmware = async {
        runner.called().await;
        assert!(runner.run());
    };
    let (reply, ()) = tokio::join!(reset.call(cmd, &[]), firmware);
    reply.unwrap();
    assert_eq!(SETPOINT.get(), 20.0);
    LED.set(true);
    let led = root.child("led").unwrap().read(cmd).await.unwrap();
    assert_eq!(led, ValueOwned::Bool(true));
    assert_eq!(control.lock().unwrap().counters, Default::default());
}

/// A client behind the slot gets the items of a stream and the last value of a burst, as at a root. Unloading the
/// module closes both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unloading_closes_what_is_watched() {
    static LEVEL: Stream<u16, 16> = Stream::new();
    static LIMIT: Cell<u16> = Cell::new(1);
    let storage: &'static mut Storage<4, 2048> = Box::leak(Box::new(Storage::new()));
    let mut app = Registry::new(storage, "tank");
    app.stream("level", &LEVEL).batched(Millis::new(1));
    app.property("limit", &LIMIT);
    let app = app.freeze_module(now);
    assert_eq!(app.api().error(), None);

    let control = Arc::new(Mutex::new(Control::default()));
    let device = start("mount_module/registry_watched", control.clone());
    let tv = connect(&device).await;
    control.lock().unwrap().next = Some(Some(Loaded::Registry(Box::new(app))));
    let view = tv.hub().unwrap().view().await.unwrap();
    let mut status = view.status();
    status.wait_for(|p| hash_of(p).is_some()).await.unwrap();
    let cmd = view.commander();
    let learned = cmd.device_introspect().expect("learned through the slot");
    let root = DynResource::root(learned.api_bundle.clone());
    let number = |value| ValueOwned::Numeric(NumericValue::U16(value));

    let level = root.child("level").unwrap();
    let opened = level.positioned_stream(cmd, &[], AckMode::OnReceive, None);
    let DynStreamOpen::Open { mut stream, .. } = opened.await.unwrap() else {
        panic!("a stream without a result");
    };
    for x in 0..10 {
        assert!(LEVEL.push(x));
    }
    for x in 0..10 {
        assert_eq!(stream.recv().await.unwrap(), number(x));
    }

    let mode = ObserveMode::OnChange {
        min: Micros::new(UNib32(0)),
    };
    let mut observer = root.observe(cmd, [(1, mode)].into()).await.unwrap();
    for limit in 2..=100 {
        LIMIT.set(limit);
    }
    let last = ("limit".to_owned(), number(100));
    while !observer.recv().await.unwrap().values.contains(&last) {}
    assert_eq!(control.lock().unwrap().counters, Default::default());

    control.lock().unwrap().next = Some(None);
    while let Ok(event) = stream.recv_event().await {
        if matches!(event, StreamEvent::Closed) {
            break;
        }
    }
    while observer.recv().await.is_ok() {}
}
