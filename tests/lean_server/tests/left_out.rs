//! SRV-60: a firmware built without `ww_client_server`'s `multi` and `streams` features reads the requests they
//! hold as `RequestKind::Unknown` / `StreamSideband::Unknown` and answers `OperationNotSupported`, with the bytes of
//! the conformance corpus (`tests/conformance/corpus.json`, `client_server.request.*`), which are a host's.
//!
//! Ignored in a workspace run, where other crates turn the features on: `just test-lean-server` runs it alone
//! (`cargo nextest run -p lean_server --run-ignored only`).

use lean_server::reply;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrap, SerializeShrinkWrap, UVlq32, UVlq32Backfill,
};
use ww_client_server::{
    Error, Event, EventKind, PathKind, Priority, Request, RequestKind, StreamSideband, err_seq,
};

/// The golden bytes of a corpus case.
fn corpus(name: &str) -> Vec<u8> {
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../../conformance/corpus.json")).unwrap();
    let case = corpus["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no corpus case {name}"));
    hex::decode(case["bytes"].as_str().unwrap()).unwrap()
}

/// The bytes of an error answer to seq 1.
fn refused(err_seq: u32) -> Vec<u8> {
    let event = Event {
        seq: UVlq32(1),
        result: Err(Error::not_supported(err_seq)),
    };
    let mut buf = [0u8; 16];
    event.to_ww_bytes(&mut buf).unwrap().to_vec()
}

const LEAN: &str = "needs ww_client_server without multi and streams, which a workspace build turns on: just test-lean-server";

#[test]
#[ignore = "needs ww_client_server without multi and streams, which a workspace build turns on: just test-lean-server"]
fn multi_request_is_refused() {
    let request = corpus("client_server.request.multi_read");
    let kind = Request::from_ww_bytes(&request).unwrap().kind;
    assert!(matches!(kind, RequestKind::Unknown(3)), "{LEAN}: {kind:?}");
    let mut scratch = [0u8; 64];
    let answer = reply(&request, &mut scratch);
    assert_eq!(answer, refused(err_seq::REQUEST_KIND_UNKNOWN));
    // golden: seq 1, an error at request site 61
    assert_eq!(answer, [0x01, 0x0d, 0x70, 0x00, 0x01]);
}

#[test]
#[ignore = "needs ww_client_server without multi and streams, which a workspace build turns on: just test-lean-server"]
fn credit_sink_write_is_refused() {
    let request = corpus("client_server.request.sink_write");
    let kind = Request::from_ww_bytes(&request).unwrap().kind;
    assert!(matches!(kind, RequestKind::Unknown(10)), "{LEAN}: {kind:?}");
    let mut scratch = [0u8; 64];
    assert_eq!(
        reply(&request, &mut scratch),
        refused(err_seq::REQUEST_KIND_UNKNOWN)
    );
}

#[test]
#[ignore = "needs ww_client_server without multi and streams, which a workspace build turns on: just test-lean-server"]
fn stream_ack_is_refused_before_the_handler() {
    // base.s0, a plain stream: its sideband handler panics on an Unknown it is given
    let request = corpus("client_server.request.sideband_ack");
    let kind = Request::from_ww_bytes(&request).unwrap().kind;
    assert!(
        matches!(
            kind,
            RequestKind::StreamSideband {
                sideband: StreamSideband::Unknown(5)
            }
        ),
        "{LEAN}: {kind:?}"
    );
    let mut scratch = [0u8; 64];
    assert_eq!(
        reply(&request, &mut scratch),
        refused(err_seq::KIND_NOT_TAKEN)
    );
}

#[test]
#[ignore = "needs ww_client_server without multi and streams, which a workspace build turns on: just test-lean-server"]
fn the_rest_is_served() {
    // a call of base.c0 on the same server, answered as without the features
    let path = ww_client_server::resource_path([0, 0]);
    let request = Request {
        seq: UVlq32Backfill(1),
        priority: Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: PathKind::absolute(&path),
        kind: RequestKind::Call {
            args: TailBytes(&[]),
        },
    };
    let mut buf = [0u8; 32];
    let request = request.to_ww_bytes(&mut buf).unwrap();
    let ok = Event {
        seq: UVlq32(1),
        result: Ok(EventKind::Value {
            data: TailBytes(&[]),
        }),
    };
    let mut ok_buf = [0u8; 16];
    let mut scratch = [0u8; 64];
    assert_eq!(
        reply(request, &mut scratch),
        ok.to_ww_bytes(&mut ok_buf).unwrap()
    );
}

/// `ww_client_server` is built without `hold-terms` too, and code generated for armed levels refuses to compile then. So
/// this server has none of it, and answers the hold of an older host as any request it doesn't know (SRV-118).
#[test]
#[ignore = "needs ww_client_server without multi and streams, which a workspace build turns on: just test-lean-server"]
fn a_server_without_a_declaration_has_no_holds() {
    assert_eq!(
        size_of::<lean_server::Server>(),
        0,
        "no state is generated for it"
    );
    for name in ["hold_of_an_older_host", "extended_unknown"] {
        let request = corpus(&format!("client_server.request.{name}"));
        let kind = Request::from_ww_bytes(&request).unwrap().kind;
        assert!(matches!(kind, RequestKind::Unknown(15)), "{LEAN}: {kind:?}");
    }
    // the corpus' holds have no seq: with one, the refusal comes back
    let mut request = corpus("client_server.request.hold_of_an_older_host");
    let len = request.len();
    let request = Request::set_seq(&mut request[..len], 1).unwrap().to_vec();
    let mut scratch = [0u8; 64];
    assert_eq!(
        reply(&request, &mut scratch),
        refused(err_seq::REQUEST_KIND_UNKNOWN)
    );
}

/// A path that names a crate and a trait is refused with the same bytes whether the server reads the names or, with
/// `brief-paths`, passes over them; what comes after it is read either way.
#[test]
#[ignore = "needs ww_client_server without multi and streams, which a workspace build turns on: just test-lean-server"]
fn a_path_by_names_is_refused() {
    // seq 1, normal priority, then PathKind::GlobalFull { "some_api" 1.2.3, "Trait", [0] } and a call
    let request = GLOBAL_FULL;
    let read = Request::from_ww_bytes(&request).unwrap();
    assert!(matches!(read.path_kind, PathKind::GlobalFull { .. }));
    assert!(matches!(read.kind, RequestKind::Call { .. }), "{read:?}");
    let mut scratch = [0u8; 64];
    // seq 1, the error of a path that leads nowhere
    assert_eq!(
        reply(&request, &mut scratch),
        [0x01, 0x08, 0x60, 0x0e, 0x01]
    );
}

/// As a host writes it, see `the_golden_path_is_a_host_s`.
const GLOBAL_FULL: [u8; 24] = [
    0x80, 0x80, 0x80, 0x80, 0x01, 0x42, b's', b'o', b'm', b'e', b'_', b'a', b'p', b'i', 0x12, 0x30,
    b'T', b'r', b'a', b'i', b't', 0x00, 0x15, 0x09,
];

#[test]
#[cfg(not(feature = "brief-paths"))]
fn the_golden_path_is_a_host_s() {
    let version = wire_weaver::ww_version::Version::new(1, 2, 3);
    let name = wire_weaver::ww_version::FullVersion::new("some_api", version);
    let path = ww_client_server::resource_path([0]);
    let request = Request {
        seq: UVlq32Backfill(1),
        priority: Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: PathKind::global(name, None, "Trait", &path),
        kind: RequestKind::Call {
            args: TailBytes(&[]),
        },
    };
    let mut buf = [0u8; 64];
    assert_eq!(request.to_ww_bytes(&mut buf).unwrap(), GLOBAL_FULL);
}
