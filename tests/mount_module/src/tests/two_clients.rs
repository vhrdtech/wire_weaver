//! Two clients of one device share what the module in its slot streams, each on a connection of its own.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use ww_client_server::observe::{
    ObserveEntry, ObserveGrantedOwned, ObserveMode, ObserveRequestOwned,
};
use ww_client_server::{
    EventKindOwned, EventOwned, PathKindOwned, RequestKindOwned, ResourceIndex, StreamSideband,
};
use ww_device::ww_link::can::CanNodeId;
use ww_si::Micros;

use super::queued::{Device, HOST, OTHER};
use super::reload::tag_of;
use super::{API, HUB, hub_module, path};
use crate::modules::{HubControl, Loaded};

/// The hub's stream `ticks`.
const TICKS: u32 = 3;
/// The hub's trait level `lamp`, and the lamp's property `on` in it.
const LAMP: u32 = 2;
const LAMP_ON: u32 = 1;

fn device() -> (Device, Arc<Mutex<HubControl>>) {
    let mut device = Device::connected();
    let (hub, control) = hub_module();
    device.load(hub);
    (device, control)
}

/// Send `kind` to `below` in the hub from `host`: the answer, which is no error.
fn ask_at(
    device: &mut Device,
    host: CanNodeId,
    seq: u32,
    below: u32,
    kind: RequestKindOwned,
) -> EventKindOwned {
    let path = path(&[HUB, API, below]);
    let kind = kind.in_mount(tag_of(&hub_module().0));
    let path_kind = PathKindOwned::Absolute { path };
    device.send_from(host, seq, Priority::NORMAL, path_kind, kind);
    device.run();
    match device.answer(seq) {
        Some(Ok(answer)) => answer,
        other => panic!("{other:?}"),
    }
}

/// Send `kind` to the hub's `ticks` from `host`, answered without an error.
fn ask(device: &mut Device, host: CanNodeId, seq: u32, kind: RequestKindOwned) {
    ask_at(device, host, seq, TICKS, kind);
}

fn open(device: &mut Device, host: CanNodeId, seq: u32) {
    let args = TailBytesOwned(vec![]);
    let kind = RequestKindOwned::StreamOpen {
        resume: None,
        max_age: None,
        raw: false,
        args,
    };
    ask(device, host, seq, kind);
}

fn close(device: &mut Device, host: CanNodeId, seq: u32) {
    let sideband = StreamSideband::Close;
    let kind = RequestKindOwned::StreamSideband { sideband };
    ask(device, host, seq, kind);
}

/// What `host` heard on its own since the last call.
fn heard(device: &Device, host: CanNodeId) -> Vec<EventKindOwned> {
    let events = device.take_events(host).into_iter();
    let events = events.filter(|event: &EventOwned| event.seq.0 == 0);
    events.map(|event| event.result.unwrap()).collect()
}

/// Times `host` heard on its own that the stream ended.
fn closes(device: &Device, host: CanNodeId) -> usize {
    let is_close = |kind: &&EventKindOwned| match kind {
        EventKindOwned::StreamSideband { path, sideband } => {
            *path == super::path(&[HUB, API, TICKS]) && matches!(sideband, StreamSideband::Close)
        }
        _ => false,
    };
    heard(device, host).iter().filter(is_close).count()
}

/// The items of `ticks` that `host` got since the last call.
fn items(device: &Device, host: CanNodeId) -> Vec<Vec<u8>> {
    let item = |kind| match kind {
        EventKindOwned::StreamData { data, .. } => Some(data.0),
        _ => None,
    };
    heard(device, host).into_iter().filter_map(item).collect()
}

/// The module sends the tick `tick`, if its stream is open.
fn tick(device: &mut Device, control: &Mutex<HubControl>, tick: u8) {
    control.lock().unwrap().ticks.push(tick);
    device.turn();
}

/// Observe the hub's lamp from `host`, or stop that: whether the level still observes it.
fn observe(device: &mut Device, host: CanNodeId, seq: u32, is_on: bool) -> bool {
    let mode = ObserveMode::OnChange {
        min: Micros::new(UNib32(0)),
    };
    let index = ResourceIndex::new(UNib32(LAMP_ON));
    let cfg = ObserveRequestOwned {
        entries: is_on
            .then_some(ObserveEntry { index, mode })
            .into_iter()
            .collect(),
        patch: false,
        budget: None,
    };
    let kind = RequestKindOwned::Observe { cfg: Box::new(cfg) };
    let EventKindOwned::Value { data } = ask_at(device, host, seq, LAMP, kind) else {
        panic!("a value");
    };
    let granted = ObserveGrantedOwned::from_ww_bytes_owned(&data.0).unwrap();
    !granted.entries.is_empty()
}

/// Switch the lamp: how many updates of it `host` got.
fn updates(device: &mut Device, control: &Mutex<HubControl>, host: CanNodeId) -> usize {
    heard(device, host);
    let Some(Loaded::Hub(hub)) = device.tv.0.hub.module() else {
        panic!("the hub is loaded");
    };
    // no update waits for the shortest time between two of them
    hub.started = hub.started.checked_sub(Duration::from_secs(1)).unwrap();
    control.lock().unwrap().switch_lamp = true;
    device.turn();
    let is_update = |kind: &&EventKindOwned| matches!(kind, EventKindOwned::PropertyUpdate { .. });
    heard(device, host).iter().filter(is_update).count()
}

/// One of two clients closes the stream both have open, and then the module goes: the other one hears that its stream
/// ended.
#[test]
fn a_close_of_one_client_leaves_the_others_stream_known() {
    let (mut device, _control) = device();
    device.connect(OTHER);
    open(&mut device, HOST, 1);
    open(&mut device, OTHER, 2);
    close(&mut device, HOST, 3);
    assert_eq!(closes(&device, OTHER), 0);
    device.tv.0.hub.unload();
    device.turn();
    assert_eq!(closes(&device, OTHER), 1);
}

/// One of two clients closes the stream both have open: the other one goes on, and the module hears only of the last.
#[test]
fn a_stream_goes_on_until_its_last_client_closes_it() {
    let (mut device, control) = device();
    device.connect(OTHER);
    open(&mut device, HOST, 1);
    open(&mut device, OTHER, 2);
    close(&mut device, HOST, 3);
    tick(&mut device, &control, 7);
    assert_eq!(items(&device, OTHER), [[7]]);
    assert_eq!(control.lock().unwrap().closes, 0);
    close(&mut device, OTHER, 4);
    tick(&mut device, &control, 8);
    assert!(items(&device, OTHER).is_empty());
    assert_eq!(control.lock().unwrap().closes, 1);
}

/// A client crashes: the other one goes on. That one crashes too: the module closes the stream, once, though the
/// firmware never says `link_lost`.
#[test]
fn a_stream_ends_with_its_last_client_that_crashes() {
    let (mut device, control) = device();
    device.connect(OTHER);
    open(&mut device, HOST, 1);
    open(&mut device, OTHER, 2);
    device.lose(HOST, &[OTHER]);
    tick(&mut device, &control, 7);
    assert_eq!(items(&device, OTHER), [[7]]);
    assert_eq!(control.lock().unwrap().closes, 0);
    device.lose(OTHER, &[]);
    device.turn();
    device.turn();
    assert_eq!(control.lock().unwrap().closes, 1);
}

/// A client that connects again is another one: what it had open before ends, and a stream it opens now is its own.
#[test]
fn a_client_that_comes_back_leaves_nothing_open() {
    let (mut device, control) = device();
    open(&mut device, HOST, 1);
    device.connect(HOST);
    device.turn();
    assert_eq!(control.lock().unwrap().closes, 1);
    open(&mut device, HOST, 2);
    device.turn();
    assert_eq!(control.lock().unwrap().closes, 1);
    close(&mut device, HOST, 3);
    assert_eq!(control.lock().unwrap().closes, 2);
}

/// Two clients observe a level: it stays observed until both stopped, and the first one that stops is told so.
#[test]
fn a_level_is_observed_until_its_last_client_stops() {
    let (mut device, control) = device();
    device.connect(OTHER);
    assert!(observe(&mut device, HOST, 1, true));
    assert!(observe(&mut device, OTHER, 2, true));
    device.turn();
    assert!(observe(&mut device, HOST, 3, false), "for the other one");
    assert_eq!(updates(&mut device, &control, OTHER), 1);
    assert!(!observe(&mut device, OTHER, 4, false));
    assert_eq!(updates(&mut device, &control, OTHER), 0);
}
