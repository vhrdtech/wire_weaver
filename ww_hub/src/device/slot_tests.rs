//! Requests into a mount slot (SRV-129): what the hub shares between its clients, and what it sends itself.

use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, RefVec, SerializeShrinkWrap, UVlq32};
use wire_weaver_client::internal::ForwardSink;
use ww_client_server::{Error, Event, EventKind, StreamSideband, resource_path};

use super::bounds_tests::two_clients;
use super::*;

/// The `api` of a mount slot.
const API: [u32; 2] = [8, 1];

/// The commands for the event loop since the last call.
fn sent(state: &mut State) -> Vec<Command> {
    std::mem::take(&mut state.out)
}

#[track_caller]
fn forwarded(command: &Command) -> (&[u8], ForwardTag) {
    match command {
        Command::Forward { bytes, tag, .. } => (bytes.as_slice(), *tag),
        _ => panic!("not a forwarded request"),
    }
}

#[track_caller]
fn answered_tag(command: &Command) -> u64 {
    match forwarded(command).1 {
        ForwardTag::Answered(tag) => tag,
        ForwardTag::Unanswered(_) => panic!("asked without an answer"),
    }
}

/// What a client writes: `kind` at `path`.
fn request(seq: u32, path: &[u32], kind: RequestKindOwned) -> Vec<u8> {
    let request = envelope::request(path, Priority::NORMAL, kind).unwrap();
    let (_, rest) = envelope::split_seq(&request).unwrap();
    envelope::with_seq(seq, rest)
}

fn event(seq: u32, result: Result<EventKind<'_>, Error<'_>>) -> Vec<u8> {
    let seq = UVlq32(seq);
    let mut buf = [0; 96];
    let event = Event { seq, result };
    event.to_ww_bytes(&mut buf).unwrap().to_vec()
}

/// Stream data at [API].
fn data(seq: u32, bytes: &[u8]) -> Vec<u8> {
    let path = resource_path(API);
    let path = RefVec::Slice { slice: &path };
    let data = TailBytes(bytes);
    event(seq, Ok(EventKind::StreamData { path, data }))
}

fn close(seq: u32) -> Vec<u8> {
    let path = resource_path(API);
    let path = RefVec::Slice { slice: &path };
    let sideband = StreamSideband::Close;
    event(seq, Ok(EventKind::StreamSideband { path, sideband }))
}

/// The messages in the queue of a client.
fn got(queue: &TunnelQueue) -> Vec<Vec<u8>> {
    let (items, _) = queue.take();
    items.into_iter().map(|(_, bytes, _)| bytes).collect()
}

/// Two clients ask for the API in the slot at once. The hub has the device's own API, which is another one, and each
/// client gets the data it asked for, once.
#[test]
fn the_api_in_a_slot_is_asked_for_each_time() {
    let (mut state, queues) = two_clients();
    state.introspect = Introspect::Cached(vec![]);
    let introspect = || request(0, &API, RequestKindOwned::Introspect);
    state.request(1, introspect()).unwrap();
    state.request(2, introspect()).unwrap();
    let asked = sent(&mut state);
    assert_eq!(asked.len(), 2);
    let rest = |bytes: &[u8]| envelope::split_seq(bytes).unwrap().1.to_vec();
    for command in &asked {
        assert_eq!(rest(forwarded(command).0), rest(&introspect()));
    }
    let (mut router, routes, _sink) = wiring();
    *routes.tunnels.locked() = state.tunnels.clone();
    let mut reply = |command: usize, event: Vec<u8>, last| {
        let tag = answered_tag(&asked[command]);
        let reply = Forwarded::Reply { tag, event, last };
        router.forward(reply).unwrap();
    };
    // with the seqs of the device
    reply(0, data(5, &[1]), false);
    reply(1, data(6, &[2]), false);
    reply(0, close(5), true);
    reply(1, close(6), true);
    assert_eq!(got(&queues[0]), [data(0, &[1]), close(0)]);
    assert_eq!(got(&queues[1]), [data(0, &[2]), close(0)]);

    // an empty slot: without a seq the client is told nothing, as by the device
    reply(0, event(5, Err(Error::not_supported(1))), true);
    assert!(queues[0].is_empty());
}
