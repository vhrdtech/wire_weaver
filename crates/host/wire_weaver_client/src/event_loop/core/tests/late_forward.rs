//! What the device still sends for a forwarded request that timed out.

use super::*;
use crate::event_loop::command::{ForwardTag, Forwarded};
use wire_weaver::shrink_wrap::{RefVec, SerializeShrinkWrap, UVlq32, tail_bytes::TailBytes};
use ww_client_server::{Event, EventKind, StreamSideband, resource_path};

/// Introspection data of a mounted API that goes on after the request timed out: the forward sink hears nothing of it,
/// neither as an answer nor as an event of nobody's, which the hub would hand to all programs at that path. The
/// `Close` frees the seq.
#[test]
fn late_introspection_data_is_not_forwarded() {
    let now = Instant::now();
    let mut p = Pair::new();
    connect(&mut p, now);
    let (sink_tx, mut sink) = mpsc::unbounded_channel();
    let sink_tx = Box::new(sink_tx);
    p.cmd(now, Command::ForwardSink { sink: sink_tx });
    p.cmd(
        now,
        Command::Forward {
            bytes: request(&[0xAA]),
            tag: ForwardTag::Answered(7),
            timeout: Duration::from_secs(1),
            check: None,
        },
    );
    assert_eq!(p.take_sent()[0].payload, [1, 0xAA]);
    let now = now + Duration::from_secs(1);
    p.timers(now);
    let failed = sink.try_recv().unwrap();
    assert!(matches!(failed, Forwarded::Failed { tag: 7, .. }));

    let path = resource_path([8, 1]);
    let path = RefVec::Slice { slice: &path };
    let data = EventKind::StreamData {
        path,
        data: TailBytes(&[5]),
    };
    let close = EventKind::StreamSideband {
        path,
        sideband: StreamSideband::Close,
    };
    for (kind, in_flight) in [(data, 1), (close, 0)] {
        let event = Event {
            seq: UVlq32(1),
            result: Ok(kind),
        };
        let mut buf = [0; 32];
        let bytes = event.to_ww_bytes(&mut buf).unwrap();
        p.feed_from_device(now, &Message::Data { channel: 2, bytes });
        assert!(sink.try_recv().is_err());
        assert_eq!(p.tx.in_flight(), in_flight);
    }
}
