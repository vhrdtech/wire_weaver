//! What the Nomicon chapter "Requests and events" shows of the protocol, checked against
//! `docs/generated/protocol/`: every byte comes from a real `to_ww_bytes` of a `ww_client_server` type, and the
//! calls and writes also from the golden corpus the dispatcher is tested with (`corpus.json`, TEST-31).

use dispatch_golden::corpus;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::UVlq32Backfill;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_client_server::stream::StreamHead;
use ww_client_server::{Event, EventKind, PathKind, Priority, Request, RequestKind, resource_path};

/// The body of a `bits` fence: `fields` (kind, bit count, label) cut from the bits of `bytes`, then the bytes.
fn bits_fence(bytes: &[u8], fields: &[(&str, usize, &str)]) -> String {
    let bits: String = bytes.iter().map(|b| format!("{b:08b}")).collect();
    assert_eq!(
        fields.iter().map(|f| f.1).sum::<usize>(),
        bits.len(),
        "the fields cover every bit of the bytes"
    );
    let shown: Vec<String> = {
        let mut at = 0;
        fields
            .iter()
            .map(|(_, len, _)| {
                let field = &bits[at..at + len];
                let text = if at % 8 == 0 && len % 8 == 0 {
                    field
                        .as_bytes()
                        .chunks(8)
                        .map(|c| String::from_utf8_lossy(c).into_owned())
                        .collect::<Vec<_>>()
                        .join(" ")
                } else {
                    field.to_owned()
                };
                at += len;
                text
            })
            .collect()
    };
    let width = shown.iter().map(String::len).max().unwrap_or(0) + 2;
    let mut out = String::new();
    for ((kind, _, label), text) in fields.iter().zip(&shown) {
        out.push_str(&format!("{kind:<6}{text:<width$}{label}\n"));
    }
    let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
    out.push_str(&format!("bytes {}\n", hex.join(" ")));
    out
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A request with `seq` 1 as a client sends it: written with a padded `seq`, then cut to its shortest form.
fn request_bytes(path: &[ww_client_server::ResourceIndex], kind: RequestKind<'_>) -> Vec<u8> {
    let req = Request {
        seq: UVlq32Backfill(0),
        priority: Priority::NORMAL.to_wire(),
        context: None,
        path_kind: PathKind::Absolute {
            path: RefVec::Slice { slice: path },
        },
        kind,
    };
    let mut buf = [0u8; 64];
    let len = req.to_ww_bytes(&mut buf).expect("fits").len();
    Request::set_seq(&mut buf[..len], 1)
        .expect("seq fits")
        .to_vec()
}

fn event_bytes(seq: u32, kind: EventKind<'_>) -> Vec<u8> {
    let event = Event {
        seq: UVlq32(seq),
        result: Ok(kind),
    };
    let mut buf = [0u8; 64];
    event.to_ww_bytes(&mut buf).expect("fits").to_vec()
}

/// The golden request and reply of the first step of `case`, from the dispatcher's corpus.
fn golden(case: &str) -> (String, String) {
    let corpus = corpus::load();
    let step = &corpus
        .cases
        .iter()
        .find(|c| c.name == case)
        .unwrap_or_else(|| panic!("case {case}"))
        .steps[0];
    (step.request.clone(), step.reply.clone())
}

/// The corpus holds a request with its `seq` padded to 5 bytes, as it is serialized before `set_seq`.
fn assert_golden(case: &str, request: &[u8], reply: &[u8]) {
    let (golden_request, golden_reply) = golden(case);
    assert!(
        golden_request.ends_with(&hex_of(request)),
        "{case}: request {} is the corpus's {golden_request} without its padding",
        hex_of(request)
    );
    assert_eq!(hex_of(reply), golden_reply, "{case}: reply");
}

const SEQ: (&str, usize, &str) = ("value", 8, "`seq`: 1");
const PRIORITY: (&str, usize, &str) = ("head", 3, "`priority`: 2, normal");
const NO_CONTEXT: (&str, usize, &str) = ("head", 1, "no `context`");
const ABSOLUTE: (&str, usize, &str) = ("head", 4, "`PathKind::Absolute`");
const PAD: (&str, usize, &str) = ("pad", 4, "padding");

#[test]
fn book_output_call_bits() {
    let path = resource_path([1]);
    let args = [0x05, 0x2c, 0x01];
    let request = request_bytes(
        &path,
        RequestKind::Call {
            args: TailBytes(&args),
        },
    );
    let reply = event_bytes(
        1,
        EventKind::Value {
            data: TailBytes(&300_005u32.to_le_bytes()),
        },
    );
    assert_golden("call.with_args", &request, &reply);
    book_outputs::check(
        "protocol/call_request_bits.txt",
        &bits_fence(
            &request,
            &[
                SEQ,
                PRIORITY,
                NO_CONTEXT,
                ABSOLUTE,
                ("value", 4, "path: resource 1"),
                ("head", 4, "`RequestKind::Call`"),
                ("value", 8, "argument `a`: 5"),
                ("value", 16, "argument `b`: 300, low byte first"),
                PAD,
                ("head", 4, "length of the path: 1"),
            ],
        ),
    );
    book_outputs::check(
        "protocol/call_reply_bits.txt",
        &bits_fence(
            &reply,
            &[
                SEQ,
                ("head", 1, "`Ok`"),
                ("pad", 3, "padding"),
                ("head", 4, "`EventKind::Value`"),
                ("value", 32, "the return value: 300005, low byte first"),
            ],
        ),
    );
}

#[test]
fn book_output_property_bits() {
    let path = resource_path([5]);
    let write = request_bytes(
        &path,
        RequestKind::Write {
            data: TailBytes(&[7]),
        },
    );
    let written = event_bytes(1, EventKind::Written);
    assert_golden("property.write", &write, &written);
    let read = request_bytes(&path, RequestKind::Read);
    let value = event_bytes(
        1,
        EventKind::Value {
            data: TailBytes(&[0]),
        },
    );
    assert_golden("property.read", &read, &value);
    book_outputs::check(
        "protocol/write_request_bits.txt",
        &bits_fence(
            &write,
            &[
                SEQ,
                PRIORITY,
                NO_CONTEXT,
                ABSOLUTE,
                ("value", 4, "path: resource 5"),
                ("head", 4, "`RequestKind::Write`"),
                ("value", 8, "the value: 7"),
                PAD,
                ("head", 4, "length of the path: 1"),
            ],
        ),
    );
    book_outputs::check(
        "protocol/write_reply_bits.txt",
        &bits_fence(
            &written,
            &[
                SEQ,
                ("head", 1, "`Ok`"),
                ("pad", 3, "padding"),
                ("head", 4, "`EventKind::Written`"),
            ],
        ),
    );
    book_outputs::check(
        "protocol/read_request_bits.txt",
        &bits_fence(
            &read,
            &[
                SEQ,
                PRIORITY,
                NO_CONTEXT,
                ABSOLUTE,
                ("value", 4, "path: resource 5"),
                ("head", 4, "`RequestKind::Read`"),
                PAD,
                ("head", 4, "length of the path: 1"),
            ],
        ),
    );
    book_outputs::check(
        "protocol/read_reply_bits.txt",
        &bits_fence(
            &value,
            &[
                SEQ,
                ("head", 1, "`Ok`"),
                ("pad", 3, "padding"),
                ("head", 4, "`EventKind::Value`"),
                ("value", 8, "the value: 0"),
            ],
        ),
    );
}

#[test]
fn book_output_stream_item_bits() {
    let path = resource_path([3]);
    let item = event_bytes(
        0,
        EventKind::StreamItem {
            path: RefVec::Slice { slice: &path },
            head: StreamHead::at(9),
            data: TailBytes(&[0xaa, 0xbb]),
        },
    );
    book_outputs::check(
        "protocol/stream_item_bits.txt",
        &bits_fence(
            &item,
            &[
                ("value", 8, "`seq`: 0, a stream sends no answers"),
                ("head", 1, "`Ok`"),
                ("pad", 3, "padding"),
                ("head", 4, "`EventKind::StreamItem`"),
                ("value", 4, "path: resource 3"),
                ("pad", 4, "the head starts on a byte"),
                ("head", 4, "head flags: no `units`, `lost`, `t`, `ext`"),
                ("head", 3, "bytes of `pos` after this one: 1"),
                ("head", 1, "top bit of `pos`"),
                ("value", 8, "`pos`: 9"),
                ("value", 16, "the item: `aa bb`"),
                PAD,
                ("head", 4, "length of the path: 1"),
            ],
        ),
    );
}
