//! Two clients of one device share what the module in its slot streams, each on a connection of its own.

use std::sync::{Arc, Mutex};

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use ww_client_server::{EventKindOwned, PathKindOwned, RequestKindOwned, StreamSideband};
use ww_device::ww_link::can::CanNodeId;

use super::queued::{Device, HOST, OTHER};
use super::reload::tag_of;
use super::{API, HUB, hub_module, path};
use crate::modules::HubControl;

/// The hub's stream `ticks`.
const TICKS: u32 = 3;

fn device() -> (Device, Arc<Mutex<HubControl>>) {
    let mut device = Device::connected();
    let (hub, control) = hub_module();
    device.load(hub);
    (device, control)
}

/// Send `kind` to the hub's `ticks` from `host`, answered without an error.
fn ask(device: &mut Device, host: CanNodeId, seq: u32, kind: RequestKindOwned) {
    let path = path(&[HUB, API, TICKS]);
    let kind = kind.in_mount(tag_of(&hub_module().0));
    let path_kind = PathKindOwned::Absolute { path };
    device.send_from(host, seq, Priority::NORMAL, path_kind, kind);
    device.run();
    let answer = device.answer(seq);
    assert!(matches!(answer, Some(Ok(_))), "{answer:?}");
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

/// Times `host` heard on its own that the stream ended.
fn closes(device: &Device, host: CanNodeId) -> usize {
    let events = device.take_events(host);
    let is_close = |kind: &EventKindOwned| match kind {
        EventKindOwned::StreamSideband { path, sideband } => {
            *path == super::path(&[HUB, API, TICKS]) && matches!(sideband, StreamSideband::Close)
        }
        _ => false,
    };
    let events = events.iter().filter(|event| event.seq.0 == 0);
    events
        .filter(|event| event.result.as_ref().is_ok_and(is_close))
        .count()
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
