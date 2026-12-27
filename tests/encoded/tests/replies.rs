//! Servers with ready bytes answer every request with the bytes the ordinary servers answer it with (SRV-121).

use encoded::{answers, board, ordinary, ordinary_multi, ready, ready_async, ready_multi, values};
use encoded_api::Capabilities;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_client_server::{
    MultiArgs, MultiIndex, PathKind, Request, RequestKind, ResourceIndex, resource_path,
};

/// No events are sent beside the replies.
struct NoEvents;

impl wire_weaver::BlockingMessageSink for NoEvents {
    fn send(&mut self, event: wire_weaver::SerializedEvent<'_>) -> Result<(), ()> {
        panic!("an event: {:?}", event.bytes());
    }
}

impl wire_weaver::MessageSink for NoEvents {
    async fn send(&mut self, event: wire_weaver::SerializedEvent<'_>) -> Result<(), ()> {
        panic!("an event: {:?}", event.bytes());
    }
}

macro_rules! reply {
    ($server:expr, $request:expr $(, $wait:tt)?) => {{
        let mut scratch = [0u8; 512];
        let mut event_scratch = [0u8; 512];
        let mut out = wire_weaver::EventWriter::new(NoEvents, &mut event_scratch);
        $server
            .process_request_bytes($request, &mut scratch, &mut out, ())
            $(.$wait)?
            .expect("a reply")
            .to_vec()
    }};
}

fn request(path: &[ResourceIndex], kind: RequestKind<'_>) -> Vec<u8> {
    let request = Request {
        seq: UVlq32Backfill(1),
        priority: wire_weaver::Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: PathKind::absolute(path),
        kind,
    };
    let mut buf = [0u8; 128];
    request
        .to_ww_bytes(&mut buf)
        .expect("the request fits")
        .to_vec()
}

fn call(path: &[ResourceIndex], args: &[u8]) -> Vec<u8> {
    let args = TailBytes(args);
    request(path, RequestKind::Call { args })
}

/// Every resource of `Converter`, by its place in the trait.
fn requests() -> Vec<(&'static str, Vec<u8>)> {
    let read = |path: &[ResourceIndex]| request(path, RequestKind::Read);
    vec![
        ("a method", call(&resource_path([0]), &[])),
        ("Ok of a method", call(&resource_path([1]), &[0])),
        ("Err of a method", call(&resource_path([1]), &[1])),
        (
            "the common error of a method",
            call(&resource_path([1]), &[2]),
        ),
        ("a string", call(&resource_path([2]), &[])),
        ("a property", read(&resource_path([3]))),
        ("a string property", read(&resource_path([4]))),
        ("a const item", read(&resource_path([5]))),
        ("a string const item", read(&resource_path([6]))),
        (
            "a method of channel 0",
            call(&resource_path([7, 0, 0]), &[]),
        ),
        (
            "a method of channel 2",
            call(&resource_path([7, 2, 0]), &[]),
        ),
    ]
}

fn contains(reply: &[u8], part: &[u8]) -> bool {
    reply.windows(part.len()).any(|bytes| bytes == part)
}

#[test]
fn ready_bytes_are_the_ordinary_reply() {
    for (name, request) in requests() {
        let ordinary = reply!(ordinary::Server, &request);
        assert_eq!(ordinary, reply!(ready::Server, &request), "{name}");
        assert_eq!(ordinary, reply!(ordinary_multi::Server, &request), "{name}");
        assert_eq!(ordinary, reply!(ready_multi::Server, &request), "{name}");
    }
    let capabilities = reply!(ready::Server, &call(&resource_path([0]), &[]));
    let answer = answers::CAPABILITIES;
    assert!(
        contains(&capabilities, answer.as_bytes()),
        "the build script's bytes"
    );
}

#[test]
fn the_server_in_the_book_replies_the_same() {
    // `Board::capabilities` and `Board::RATING` are the items 0 and 5 of `Converter`
    let call = call(&resource_path([0]), &[]);
    assert_eq!(
        reply!(ordinary::Server, &call),
        reply!(board::Server, &call)
    );
    let read = |item| request(&resource_path([item]), RequestKind::Read);
    assert_eq!(
        reply!(ordinary::Server, &read(5)),
        reply!(board::Server, &read(1))
    );
}

// --8<-- [start:decode]
#[test]
fn the_bytes_decode_to_the_value() {
    let bytes = answers::CAPABILITIES.as_bytes();
    let decoded = Capabilities::from_ww_bytes(bytes).expect("the capabilities decode");
    assert_eq!(decoded, values::CAPABILITIES);
}
// --8<-- [end:decode]

#[tokio::test]
async fn an_async_server_replies_the_same() {
    for (name, request) in requests() {
        let ordinary = reply!(ordinary::Server, &request);
        assert_eq!(
            ordinary,
            reply!(ready_async::Server, &request, await),
            "{name}"
        );
    }
}

#[test]
fn a_multi_request_takes_ready_bytes_too() {
    let path = resource_path([7]);
    let indices = resource_path([0, 1, 2]);
    let calls = request(
        &path,
        RequestKind::MultiCall {
            multi_idx: MultiIndex::List(RefVec::Slice { slice: &indices }),
            in_each_array_id: Some(ResourceIndex::new(UNib32(0))),
            multi_args: MultiArgs::Same(RefVec::Slice { slice: &[] }),
        },
    );
    let reads = request(
        &[],
        RequestKind::MultiRead {
            multi_idx: MultiIndex::List(RefVec::Slice {
                slice: &resource_path([3, 4, 5]),
            }),
            in_each_array_id: None,
        },
    );
    for (name, request) in [("calls", calls), ("reads", reads)] {
        let ordinary = reply!(ordinary_multi::Server, &request);
        assert!(ordinary.len() > 20, "{name}: {ordinary:?}");
        assert_eq!(ordinary, reply!(ready_multi::Server, &request), "{name}");
    }
}
