//! What the Nomicon's protocol chapters show, checked against `docs/generated/protocol/`: the bytes of requests on an
//! absolute path and on the two global paths, the head of a stream event, and the messages of a credit sink.
#![cfg(test)]

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::UVlq32Backfill;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_client_server::{PathKind, Priority, Request, RequestKind, resource_path};

/// The bytes of a request with `seq` 1, as a client sends it.
fn request_bytes(path_kind: PathKind<'_>, kind: RequestKind<'_>) -> Vec<u8> {
    let request = Request {
        seq: UVlq32Backfill(1),
        priority: Priority::NORMAL.to_wire(),
        context: None,
        path_kind,
        kind,
    };
    let mut buf = [0u8; 128];
    let len = request
        .to_ww_bytes(&mut buf)
        .expect("the request fits 128 bytes")
        .len();
    // the client picks `seq` right before it sends, in the bytes already written
    Request::set_seq(&mut buf[..len], 1)
        .expect("a request has a seq")
        .to_vec()
}

/// `xx xx xx`, the way a capture shows bytes.
fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

mod addressing {
    use super::*;
    use ww_client_server::PathKind;

    // --8<-- [start:clock_now]
    /// `PathBenchDevice` has `alpha` at index 0 and `clock` at index 1; `Clock::now` is the clock's first item.
    fn clock_now() -> [Vec<u8>; 3] {
        let in_trait = resource_path([0]);
        let absolute = resource_path([1, 0]);
        let call = || RequestKind::Call {
            args: TailBytes(&[]),
        };
        [
            request_bytes(PathKind::absolute(&absolute), call()),
            request_bytes(
                PathKind::GlobalCompact {
                    gid: ww_timebase::CLOCK_COMPACT_GID.expect("the clock trait has a compact id"),
                    path_from_trait: RefVec::Slice { slice: &in_trait },
                },
                call(),
            ),
            request_bytes(
                PathKind::GlobalFull {
                    gid: ww_timebase::CLOCK_FULL_GID,
                    trait_name: "Clock",
                    path_from_trait: RefVec::Slice { slice: &in_trait },
                },
                call(),
            ),
        ]
    }
    // --8<-- [end:clock_now]

    #[test]
    fn book_output_addressing_requests() {
        let [absolute, compact, full] = clock_now();
        let mut table = String::from("| Path | Bytes | Request |\n|---|---:|---|\n");
        for (name, bytes) in [
            ("absolute `[1, 0]`", &absolute),
            ("`GlobalCompact`", &compact),
            ("`GlobalFull`", &full),
        ] {
            table += &format!("| {name} | {} | `{}` |\n", bytes.len(), hex(bytes));
        }
        book_outputs::check("protocol/clock_now_requests.md", &table);
    }

    #[test]
    fn book_output_addressing_array_path() {
        // `group[2]`, then `item[1]`, then the stream `event`: the array index sits where the array sits in the path
        let path = resource_path([0, 2, 0, 1, 0]);
        let open = request_bytes(
            PathKind::absolute(&path),
            RequestKind::StreamOpen {
                resume: None,
                max_age: None,
                raw: false,
                args: TailBytes(&[]),
            },
        );
        let text = format!(
            "path [0, 2, 0, 1, 0], {} bytes: {}\n",
            open.len(),
            hex(&open)
        );
        book_outputs::check("protocol/array_path_open.txt", &text);
    }
}

mod stream_head {
    use super::*;
    use ww_client_server::stream::StreamHead;
    use ww_client_server::ww_si::ww_numeric::NumericValue;
    use ww_client_server::ww_si::{Prefix, Second};

    // --8<-- [start:head]
    fn head() -> StreamHead {
        StreamHead {
            pos: 1 << 33,
            units: 3,
            lost: Some(7),
            t: Some(Second::from_parts(
                Prefix::Micro,
                NumericValue::U32(0x1234_5678),
            )),
            ext: None,
        }
    }
    // --8<-- [end:head]

    /// One `bits` line: a field of `bytes`, its bits in groups of its own widths.
    fn line(kind: &str, bytes: &[u8], label: &str) -> String {
        let bits: Vec<String> = bytes.iter().map(|b| format!("{b:08b}")).collect();
        format!("{kind:<6}{}  {label}\n", bits.join(" "))
    }

    #[test]
    fn book_output_stream_head_bits() {
        let mut buf = [0u8; 32];
        let bytes = head().to_ww_bytes(&mut buf).unwrap().to_vec();
        assert_eq!(bytes.len(), 13, "{}", hex(&bytes));
        let first = bytes[0];
        let mut text = String::new();
        text += &format!(
            "head  {:04b}              flags: lost, t, ext, units\n",
            first >> 4
        );
        text += &format!(
            "head  {:03b} {}             `n` = 5 more bytes of pos, then its top bit\n",
            (first >> 1) & 7,
            first & 1
        );
        text += &line("value", &bytes[1..6], "pos 2^33, big endian");
        text += &line("value", &bytes[6..7], "units 3");
        text += &line("value", &bytes[7..8], "lost 7");
        text += &line("value", &bytes[8..13], "t: `Second`, microseconds, `u32`");
        text += &format!("bytes {}\n", hex(&bytes));
        book_outputs::check("protocol/stream_head_bits.txt", &text);
    }
}

mod credit {
    use super::*;
    use ww_client_server::StreamSideband;
    use ww_client_server::stream::StreamCursor;
    use ww_stream::sink::{SinkCredit, SinkVerdict};

    fn sideband(sb: Option<StreamSideband>) -> String {
        match sb {
            Some(StreamSideband::Ack { have, grant, .. }) => {
                format!("Ack {{ have: {}, grant: {} B }}", have.0, grant.get().0)
            }
            Some(StreamSideband::Resend { from, grant }) => {
                format!("Resend {{ from: {}, grant: {} B }}", from.0, grant.get().0)
            }
            Some(other) => format!("{other:?}"),
            None => "no Ack".to_string(),
        }
    }

    // --8<-- [start:exchange]
    /// A device with a 2 KiB buffer takes writes of 1 KiB, loses one on the way, and frees what it consumed.
    fn exchange() -> String {
        let mut out = String::new();
        let mut sink = SinkCredit::new(2048);
        let cursor = StreamCursor {
            session: UVlq32(7),
            pos: UVlq64(0),
        };
        sink.open(cursor);
        out += &format!("open session 7  -> {}\n", sideband(sink.take_ack()));
        let write = |sink: &mut SinkCredit, pos: u32, len: u32| {
            let verdict = sink.on_write(pos, 1, len);
            let answer = match verdict {
                SinkVerdict::Accept => format!("Accept, {}", sideband(sink.take_ack())),
                SinkVerdict::Gap(Some(sb)) => format!("Gap, {}", sideband(Some(sb))),
                SinkVerdict::Gap(None) => "Gap, Resend asked already".to_string(),
                other => format!("{other:?}"),
            };
            format!("write at {pos}, {len} B -> {answer}\n")
        };
        out += &write(&mut sink, 0, 1024);
        out += &write(&mut sink, 1, 1024);
        // the buffer is full: the host waits for credit
        sink.free(1024);
        out += &format!("free 1024 B     -> {}\n", sideband(sink.take_ack()));
        // write 2 is lost on the link, write 3 arrives
        out += &write(&mut sink, 3, 1024);
        out += &write(&mut sink, 4, 1024);
        out += &format!("query, sent 5   -> {}\n", sideband(sink.on_query(5)));
        out += &write(&mut sink, 2, 1024);
        out += &write(&mut sink, 3, 1024);
        out += &write(&mut sink, 4, 1024);
        out
    }
    // --8<-- [end:exchange]

    #[test]
    fn book_output_credit_exchange() {
        book_outputs::check("protocol/credit_exchange.txt", &exchange());
    }
}
